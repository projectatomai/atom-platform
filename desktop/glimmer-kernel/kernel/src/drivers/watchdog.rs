//! Intel TCO hardware watchdog.
//!
//! If the kernel stops petting it, the chipset resets the machine; the A/B
//! chooser then counts that boot as a failed try. Register use follows the
//! public Intel PCH datasheets (and matches Linux's iTCO_wdt):
//!
//! - ICH9 class (QEMU q35, TCO v2): TCO I/O base = ACPI PMBASE + 0x60 from
//!   the LPC bridge; NO_REBOOT is bit 5 of GCS at RCBA + 0x3410.
//! - Cannon Lake and newer PCH (300 through 800 series, incl. Alder/Raptor
//!   Lake, TCO v6): TCO base from the SMBus controller (config 0x50, enabled
//!   by bit 8 of 0x54); NO_REBOOT is bit 0 of TCO1_CNT.
//!
//! Timer ticks are 0.6 s; the reset fires on the second expiry.

use super::hal::{self, PciDevice};
use crate::log;
use super::hal::{inw, outw};

const TCO_RLD: u16 = 0x00;
const TCO1_STS: u16 = 0x04;
const TCO2_STS: u16 = 0x06;
const TCO1_CNT: u16 = 0x08;
const TCO_TMR: u16 = 0x12;
const TMR_HLT: u16 = 1 << 11;
const NMI_NOW: u16 = 1 << 8;

#[derive(Clone, Copy)]
pub struct Tco {
    base: u16,
    version: u8,
    pub timeout_s: u32,
}

static mut WDT: Option<Tco> = None;

/// Intel SMBus controllers of Cannon Lake and newer PCHs (TCO v6).
fn is_cnl_smbus(id: u16) -> bool {
    matches!(
        id,
        0xa323 | 0xa3a3 | 0x02a3 | 0x06a3 | 0x34a3 | 0x38a3 | 0x43a3 | 0x4da3 | 0xa0a3 | 0x51a3 | 0x54a3
            | 0x7a23 | 0x7aa3 | 0x7e22 | 0x7f23 | 0xae22 | 0x7722 | 0x5796 | 0x1bc9 | 0xe322 | 0xe422
            | 0xa823 | 0x18df
    )
}

/// ICH9-family LPC bridges (q35 is 0x2918).
fn is_ich9_lpc(id: u16) -> bool {
    (0x2910..=0x2919).contains(&id)
}

/// Find the TCO block. Returns None when the platform has no usable one.
pub fn probe(devs: &[PciDevice]) -> Option<Tco> {
    for d in devs {
        if d.vendor != 0x8086 {
            continue;
        }
        if d.class == 0x0c && d.subclass == 0x05 && is_cnl_smbus(d.device) {
            let ctl = d.read32(0x54);
            if ctl & 0x100 == 0 {
                log!("watchdog: TCO disabled by firmware (TCOCTL {:#x})", ctl);
                return None;
            }
            let base = (d.read32(0x50) & 0xffe0) as u16;
            return Some(Tco { base, version: 6, timeout_s: 0 });
        }
        if d.class == 0x06 && d.subclass == 0x01 && is_ich9_lpc(d.device) {
            let pmbase = (d.read32(0x40) & 0xff80) as u16;
            // ACPI I/O decode enable.
            let c = d.read32(0x44);
            d.write32(0x44, c | 0x80);
            let rcba = d.read32(0xf0);
            if rcba & 1 == 0 {
                log!("watchdog: RCBA disabled; cannot clear NO_REBOOT");
                return None;
            }
            let gcs = hal::map_mmio((rcba & !0x3fff) as u64 + 0x3410, 4);
            let v = hal::r32(gcs, 0);
            hal::w32(gcs, 0, v & !(1 << 5));
            if hal::r32(gcs, 0) & (1 << 5) != 0 {
                log!("watchdog: NO_REBOOT locked by firmware");
                return None;
            }
            return Some(Tco { base: pmbase + 0x60, version: 2, timeout_s: 0 });
        }
    }
    None
}

impl Tco {
    fn r(&self, off: u16) -> u16 {
        inw(self.base + off)
    }
    fn w(&self, off: u16, v: u16) {
        outw(self.base + off, v)
    }

    /// Arm with a reset after about `secs` seconds without a pet.
    pub fn start(&mut self, secs: u32) -> bool {
        if self.version >= 6 {
            // NO_REBOOT is bit 0 of TCO1_CNT here.
            let v = self.r(TCO1_CNT) & !NMI_NOW & !1;
            self.w(TCO1_CNT, v);
            if self.r(TCO1_CNT) & 1 != 0 {
                log!("watchdog: NO_REBOOT locked by firmware");
                return false;
            }
        }
        // Reset fires on the second expiry, so each period is half the time.
        let ticks = ((secs * 10 / 6) / 2).clamp(4, 0x3ff) as u16;
        let t = self.r(TCO_TMR) & !0x3ff;
        self.w(TCO_TMR, t | ticks);
        // Clear timeout status (write 1 to clear), reload, then un-halt.
        self.w(TCO1_STS, 1 << 3);
        self.w(TCO2_STS, 1 << 1);
        self.w(TCO_RLD, 1);
        let c = self.r(TCO1_CNT) & !NMI_NOW & !TMR_HLT;
        self.w(TCO1_CNT, c);
        self.timeout_s = ticks as u32 * 6 * 2 / 10;
        self.r(TCO1_CNT) & TMR_HLT == 0
    }

    pub fn pet(&self) {
        self.w(TCO_RLD, 1);
    }

    pub fn stop(&self) {
        let c = self.r(TCO1_CNT) & !NMI_NOW;
        self.w(TCO1_CNT, c | TMR_HLT);
    }
}

/// Find and arm the watchdog. Returns a status line.
pub fn init(devs: &[PciDevice], secs: u32) -> alloc::string::String {
    match probe(devs) {
        Some(mut t) => {
            if t.start(secs) {
                log!("watchdog: Intel TCO v{} at io {:#x}, reset after {} s without a pet", t.version, t.base, t.timeout_s);
                let line = alloc::format!("Watchdog: Intel TCO, {} s", t.timeout_s);
                unsafe { WDT = Some(t) };
                line
            } else {
                alloc::string::String::from("Watchdog: present but locked by firmware")
            }
        }
        None => {
            log!("watchdog: no Intel TCO watchdog found");
            alloc::string::String::from("Watchdog: none on this machine")
        }
    }
}

pub fn pet() {
    if let Some(t) = unsafe { (*core::ptr::addr_of!(WDT)).as_ref() } {
        t.pet();
    }
}

pub fn active() -> bool {
    unsafe { (*core::ptr::addr_of!(WDT)).is_some() }
}
