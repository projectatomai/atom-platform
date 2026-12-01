//! Intel gigabit Ethernet: one driver for three closely related families.
//!
//! - **e1000e**: 82571/82572/82573/82574L/82583 (QEMU `e1000e` is an 82574L) and the
//!   chipset-integrated I217/I218/I219 ("PCH": MAC in the chipset, PHY on the board).
//!   Legacy descriptors.
//! - **igb**: 82575/82576 (QEMU `igb`), I350, I210/I211. Advanced descriptors.
//! - **igc**: I225/I226 (2.5 GbE). Derived from igb: no legacy descriptors, queue
//!   registers only at 0xC000/0xE000, internal GPY PHY with a clause-45 register for
//!   the 2.5G advertisement, DEV_RST instead of RST. Written from the Linux igc
//!   register definitions. UNTESTED ON HARDWARE (QEMU has no igc model).
//!
//! Polling only for now. RX/TX are driven by `recv` and `send`/`reclaim_tx`; an MSI-X
//! handler later only needs to read ICR and call the same functions.

use super::{Link, Nic};
use crate::log;
use crate::drivers::hal::{self, Dma, PciDevice};
use alloc::boxed::Box;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// 8257x/82583: discrete e1000e.
    E1000e,
    /// I217/I218/I219: e1000e MAC in the PCH.
    Pch,
    /// 82575/82576/I350/I210/I211.
    Igb,
    /// I225/I226.
    Igc,
}

impl Family {
    fn driver(self) -> &'static str {
        match self {
            Family::E1000e | Family::Pch => "e1000e",
            Family::Igb => "igb",
            Family::Igc => "igc",
        }
    }
    fn advanced(self) -> bool {
        matches!(self, Family::Igb | Family::Igc)
    }
}

/// Supported PCI IDs: (device, family, model name).
const IDS: &[(u16, Family, &str)] = &[
    // e1000e discrete
    (0x105e, Family::E1000e, "82571EB"),
    (0x105f, Family::E1000e, "82571EB"),
    (0x10a4, Family::E1000e, "82571EB"),
    (0x107d, Family::E1000e, "82572EI"),
    (0x107e, Family::E1000e, "82572EI"),
    (0x10b9, Family::E1000e, "82572EI"),
    (0x108b, Family::E1000e, "82573V"),
    (0x108c, Family::E1000e, "82573E"),
    (0x109a, Family::E1000e, "82573L"),
    (0x10d3, Family::E1000e, "82574L"),
    (0x10f6, Family::E1000e, "82574LA"),
    (0x150c, Family::E1000e, "82583V"),
    // PCH: I217 / I218 / I219
    (0x153a, Family::Pch, "I217-LM"),
    (0x153b, Family::Pch, "I217-V"),
    (0x155a, Family::Pch, "I218-LM"),
    (0x1559, Family::Pch, "I218-V"),
    (0x15a0, Family::Pch, "I218-LM"),
    (0x15a1, Family::Pch, "I218-V"),
    (0x15a2, Family::Pch, "I218-LM"),
    (0x15a3, Family::Pch, "I218-V"),
    (0x156f, Family::Pch, "I219-LM"),
    (0x1570, Family::Pch, "I219-V"),
    (0x15b7, Family::Pch, "I219-LM"),
    (0x15b8, Family::Pch, "I219-V"),
    (0x15b9, Family::Pch, "I219-LM"),
    (0x15d7, Family::Pch, "I219-LM"),
    (0x15d8, Family::Pch, "I219-V"),
    (0x15e3, Family::Pch, "I219-LM"),
    (0x15d6, Family::Pch, "I219-V"),
    (0x15bb, Family::Pch, "I219-LM"),
    (0x15bc, Family::Pch, "I219-V"),
    (0x15bd, Family::Pch, "I219-LM"),
    (0x15be, Family::Pch, "I219-V"),
    (0x15df, Family::Pch, "I219-LM"),
    (0x15e0, Family::Pch, "I219-V"),
    (0x15e1, Family::Pch, "I219-LM"),
    (0x15e2, Family::Pch, "I219-V"),
    (0x0d4e, Family::Pch, "I219-LM"),
    (0x0d4f, Family::Pch, "I219-V"),
    (0x0d4c, Family::Pch, "I219-LM"),
    (0x0d4d, Family::Pch, "I219-V"),
    (0x0d53, Family::Pch, "I219-LM"),
    (0x0d55, Family::Pch, "I219-V"),
    (0x15fb, Family::Pch, "I219-LM"),
    (0x15fc, Family::Pch, "I219-V"),
    (0x15f9, Family::Pch, "I219-LM"),
    (0x15fa, Family::Pch, "I219-V"),
    (0x15f4, Family::Pch, "I219-LM"),
    (0x15f5, Family::Pch, "I219-V"),
    (0x1a1e, Family::Pch, "I219-LM"),
    (0x1a1f, Family::Pch, "I219-V"),
    (0x1a1c, Family::Pch, "I219-LM"),
    (0x1a1d, Family::Pch, "I219-V"),
    (0x550a, Family::Pch, "I219-LM"),
    (0x550b, Family::Pch, "I219-V"),
    (0x550c, Family::Pch, "I219-LM"),
    (0x550d, Family::Pch, "I219-V"),
    (0x550e, Family::Pch, "I219-LM"),
    (0x550f, Family::Pch, "I219-V"),
    (0x5510, Family::Pch, "I219-LM"),
    (0x5511, Family::Pch, "I219-V"),
    (0x57a0, Family::Pch, "I219-LM"),
    (0x57a1, Family::Pch, "I219-V"),
    // igb
    (0x10a7, Family::Igb, "82575EB"),
    (0x10a9, Family::Igb, "82575EB"),
    (0x10d6, Family::Igb, "82575GB"),
    (0x10c9, Family::Igb, "82576"),
    (0x10e6, Family::Igb, "82576"),
    (0x10e7, Family::Igb, "82576"),
    (0x10e8, Family::Igb, "82576"),
    (0x1526, Family::Igb, "82576"),
    (0x150a, Family::Igb, "82576NS"),
    (0x1518, Family::Igb, "82576NS"),
    (0x150d, Family::Igb, "82576"),
    (0x1521, Family::Igb, "I350"),
    (0x1522, Family::Igb, "I350"),
    (0x1523, Family::Igb, "I350"),
    (0x1524, Family::Igb, "I350"),
    (0x1533, Family::Igb, "I210"),
    (0x1536, Family::Igb, "I210"),
    (0x1537, Family::Igb, "I210"),
    (0x1538, Family::Igb, "I210"),
    (0x157b, Family::Igb, "I210"),
    (0x157c, Family::Igb, "I210"),
    (0x1539, Family::Igb, "I211"),
    // igc
    (0x15f2, Family::Igc, "I225-LM"),
    (0x15f3, Family::Igc, "I225-V"),
    (0x15f8, Family::Igc, "I225-I"),
    (0x15f7, Family::Igc, "I220-V"),
    (0x15fd, Family::Igc, "I225 (blank NVM)"),
    (0x0d9f, Family::Igc, "I225-IT"),
    (0x3100, Family::Igc, "I225-K"),
    (0x3101, Family::Igc, "I225-K"),
    (0x5502, Family::Igc, "I225-LMvP"),
    (0x125b, Family::Igc, "I226-LM"),
    (0x125c, Family::Igc, "I226-V"),
    (0x125d, Family::Igc, "I226-IT"),
    (0x125e, Family::Igc, "I221-V"),
    (0x125f, Family::Igc, "I226 (blank NVM)"),
    (0x3102, Family::Igc, "I226-K"),
    (0x5503, Family::Igc, "I226-LMvP"),
];

// ---------------------------------------------------------------- registers

const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const EECD: usize = 0x0010;
const EERD: usize = 0x0014;
const IGC_EERD: usize = 0x12014;
const CTRL_EXT: usize = 0x0018;
const MDIC: usize = 0x0020;
const ICR: usize = 0x00c0;
const IMC: usize = 0x00d8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const EXTCNF_CTRL: usize = 0x0f00;
const MTA: usize = 0x5200;
const RAL0: usize = 0x5400;
const RAH0: usize = 0x5404;
const SWSM: usize = 0x5b50;
const SW_FW_SYNC: usize = 0x5b5c;

// Queue 0 register blocks (offsets inside the block are the same everywhere).
const RX_LEGACY: usize = 0x2800; // e1000e, and igb queue 0..3 (Linux E1000_RDBAL(n<4))
const TX_LEGACY: usize = 0x3800;
const RX_ADV: usize = 0xc000; // igc (no legacy alias)
const TX_ADV: usize = 0xe000;
const Q_BAL: usize = 0x00;
const Q_BAH: usize = 0x04;
const Q_LEN: usize = 0x08;
const Q_SRRCTL: usize = 0x0c;
const Q_HEAD: usize = 0x10;
const Q_TAIL: usize = 0x18;
const Q_DCTL: usize = 0x28;

const CTRL_FD: u32 = 1 << 0;
const CTRL_GIO_MASTER_DISABLE: u32 = 1 << 2;
const CTRL_LRST: u32 = 1 << 3;
const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_ILOS: u32 = 1 << 7;
const CTRL_FRCSPD: u32 = 1 << 11;
const CTRL_FRCDPX: u32 = 1 << 12;
const CTRL_RST: u32 = 1 << 26;
const CTRL_DEV_RST: u32 = 1 << 29; // igc
const CTRL_PHY_RST: u32 = 1 << 31;

const STATUS_FD: u32 = 1 << 0;
const STATUS_LU: u32 = 1 << 1;
const STATUS_GIO_MASTER: u32 = 1 << 19;
const STATUS_SPEED_2500: u32 = 1 << 22; // igc

const EECD_AUTO_RD: u32 = 1 << 9;
const CTRL_EXT_DRV_LOAD: u32 = 1 << 28;
const EXTCNF_SWFLAG: u32 = 1 << 5;

const RCTL_EN: u32 = 1 << 1;
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const RCTL_RDMTS_HALF: u32 = 0 << 8;
const RCTL_BSIZE_2048: u32 = 0 << 16;

const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_CT: u32 = 0x0f << 4;
const TCTL_COLD_FD: u32 = 0x3f << 12;
const TCTL_RTLC: u32 = 1 << 24;

const DCTL_ENABLE: u32 = 1 << 25; // RXDCTL/TXDCTL queue enable (igb, igc)
const SRRCTL_BSIZE_2K: u32 = 2; // in 1 KiB units
const SRRCTL_DESC_ADV_ONEBUF: u32 = 1 << 25;
const SRRCTL_DROP_EN: u32 = 1 << 31;

const MDIC_OP_WRITE: u32 = 1 << 26;
const MDIC_OP_READ: u32 = 2 << 26;
const MDIC_READY: u32 = 1 << 28;
const MDIC_ERROR: u32 = 1 << 30;

// PHY (clause 22) registers.
const PHY_BMCR: u32 = 0;
const PHY_BMSR: u32 = 1;
const PHY_ID1: u32 = 2;
const PHY_ID2: u32 = 3;
const PHY_ANAR: u32 = 4;
const PHY_1000T_CTRL: u32 = 9;
const PHY_MMDAC: u32 = 0x0d;
const PHY_MMDAAD: u32 = 0x0e;
const BMCR_ANENABLE: u16 = 1 << 12;
const BMCR_PDOWN: u16 = 1 << 11;
const BMCR_ANRESTART: u16 = 1 << 9;
// igc: MMD 7 register 0x20 (multi-gig AN control), bit 7 = advertise 2.5GBASE-T.
const MMD_AN: u16 = 7;
const MMD_MULTIGBT_AN_CTRL: u16 = 0x20;
const CR_2500T_FD_CAPS: u16 = 0x0080;

// Descriptor bits.
const RXD_DD: u64 = 1 << 32; // legacy: status byte at bits 32..39 of qword 1
const RXD_EOP: u64 = 1 << 33;
const ADV_RXD_DD: u64 = 1 << 0; // advanced write-back: status_error at bits 0..31
const ADV_RXD_EOP: u64 = 1 << 1;
const TXD_DD: u64 = 1 << 32; // both formats: bit 0 of the upper dword
const TXD_CMD_EOP: u64 = 1 << 24;
const TXD_CMD_IFCS: u64 = 1 << 25;
const TXD_CMD_RS: u64 = 1 << 27;
const ADV_TXD_DTYP_DATA: u64 = 3 << 20;
const ADV_TXD_DEXT: u64 = 1 << 29;
const ADV_TXD_PAYLEN_SHIFT: u64 = 14 + 32;

const RX_N: usize = 256;
const TX_N: usize = 256;
const BUF: usize = 2048;

pub struct Intel {
    regs: *mut u8,
    fam: Family,
    model: &'static str,
    name: alloc::string::String,
    mac: [u8; 6],
    phy_addr: u32,
    phy_id: u32,
    rx_ring: Dma,
    rx_bufs: Dma,
    rx_next: usize,
    tx_ring: Dma,
    tx_bufs: Dma,
    tx_tail: usize,
    tx_clean: usize,
    rx_q: usize,
    tx_q: usize,
}
unsafe impl Send for Intel {}

/// Recognise a supported Intel NIC.
pub fn identify(d: &PciDevice) -> Option<(Family, &'static str)> {
    if d.vendor != 0x8086 || d.class != 0x02 {
        return None;
    }
    IDS.iter().find(|e| e.0 == d.device).map(|e| (e.1, e.2))
}

pub fn probe(d: &PciDevice) -> Option<Box<dyn Nic>> {
    let (fam, model) = identify(d)?;
    let bar = d.bar(0);
    if bar == 0 {
        log!("net: {} at {:02x}:{:02x}.{} has no memory BAR0", model, d.bus, d.dev, d.func);
        return None;
    }
    let size = hal::bar_size(d, 0);
    d.enable(); // memory decoding + bus mastering
    let regs = hal::map_mmio(bar, size);
    log!(
        "net: Intel {} ({}) {:04x}:{:04x} at {:02x}:{:02x}.{} BAR0 {:#x} ({} KiB)",
        model, fam.driver(), d.vendor, d.device, d.bus, d.dev, d.func, bar, size >> 10
    );
    let (rx_q, tx_q) = if fam == Family::Igc { (RX_ADV, TX_ADV) } else { (RX_LEGACY, TX_LEGACY) };
    let mut nic = Intel {
        regs,
        fam,
        model,
        name: alloc::format!("Intel {} ({})", model, fam.driver()),
        mac: [0; 6],
        phy_addr: if fam == Family::Pch { 2 } else { 1 },
        phy_id: 0,
        rx_ring: hal::dma_alloc(RX_N * 16, 4096),
        rx_bufs: hal::dma_alloc(RX_N * BUF, 4096),
        rx_next: 0,
        tx_ring: hal::dma_alloc(TX_N * 16, 4096),
        tx_bufs: hal::dma_alloc(TX_N * BUF, 4096),
        tx_tail: 0,
        tx_clean: 0,
        rx_q,
        tx_q,
    };
    if !nic.reset() {
        log!("net: {} reset did not complete", model);
        return None;
    }
    nic.read_mac();
    nic.init_rx();
    nic.init_tx();
    nic.start_link();
    Some(Box::new(nic))
}

impl Intel {
    fn r(&self, off: usize) -> u32 {
        hal::r32(self.regs, off)
    }
    fn w(&self, off: usize, v: u32) {
        hal::w32(self.regs, off, v)
    }
    fn flush(&self) {
        let _ = self.r(STATUS);
    }

    // ------------------------------------------------------------ reset

    fn reset(&mut self) -> bool {
        // Stop DMA: disable bus mastering inside the MAC and wait for it to drain.
        self.w(CTRL, self.r(CTRL) | CTRL_GIO_MASTER_DISABLE);
        hal::wait_until(100, || self.r(STATUS) & STATUS_GIO_MASTER == 0);
        self.w(IMC, 0xffff_ffff);
        self.w(RCTL, 0);
        self.w(TCTL, TCTL_PSP);
        self.flush();
        hal::sleep_us(10_000);

        let rst = match self.fam {
            Family::Igc => CTRL_DEV_RST,
            Family::Pch => {
                // The PHY is shared with the management engine: take the software flag
                // so the reset of the PHY/MAC is not raced. Released by the reset itself.
                self.w(EXTCNF_CTRL, self.r(EXTCNF_CTRL) | EXTCNF_SWFLAG);
                if !hal::wait_until(100, || self.r(EXTCNF_CTRL) & EXTCNF_SWFLAG != 0) {
                    log!("net: PCH software flag not granted (ME busy?), resetting anyway");
                }
                CTRL_RST | CTRL_PHY_RST
            }
            _ => CTRL_RST,
        };
        self.w(CTRL, self.r(CTRL) | rst);
        hal::sleep_us(20_000);
        let ok = hal::wait_until(500, || self.r(CTRL) & (CTRL_RST | CTRL_DEV_RST) == 0);
        // NVM auto-read (MAC address, PHY config) completes after reset.
        if self.fam != Family::Pch && !hal::wait_until(100, || self.r(EECD) & EECD_AUTO_RD != 0) {
            log!("net: NVM auto-read not reported (no EEPROM?)");
        }
        self.w(IMC, 0xffff_ffff);
        let _ = self.r(ICR);
        // Tell firmware a driver owns the device now.
        self.w(CTRL_EXT, self.r(CTRL_EXT) | CTRL_EXT_DRV_LOAD);
        ok
    }

    // ------------------------------------------------------------ MAC address

    fn read_mac(&mut self) {
        let lo = self.r(RAL0);
        let hi = self.r(RAH0);
        let mut mac = [lo as u8, (lo >> 8) as u8, (lo >> 16) as u8, (lo >> 24) as u8, hi as u8, (hi >> 8) as u8];
        let valid = |m: &[u8; 6]| m != &[0; 6] && m != &[0xff; 6] && m[0] & 1 == 0;
        let mut src = "RAL/RAH";
        if !valid(&mac) && self.fam != Family::Pch {
            // Fall back to the NVM words 0..2 through EERD.
            src = "NVM";
            let reg = if self.fam == Family::Igc { IGC_EERD } else { EERD };
            for i in 0..3 {
                if let Some(w) = self.eerd(reg, i) {
                    mac[i * 2] = w as u8;
                    mac[i * 2 + 1] = (w >> 8) as u8;
                }
            }
        }
        if !valid(&mac) {
            // Last resort: a locally administered address from the TSC.
            src = "generated";
            let t = crate::arch::rdtsc();
            mac = [0x02, 0x47, (t >> 24) as u8, (t >> 16) as u8, (t >> 8) as u8, t as u8];
        }
        self.mac = mac;
        // Program receive address 0 and mark it valid.
        self.w(RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.w(RAH0, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | 1 << 31);
        log!(
            "net: MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} (from {})",
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], src
        );
    }

    fn eerd(&self, reg: usize, word: usize) -> Option<u16> {
        self.w(reg, (word as u32) << 2 | 1);
        let mut v = 0;
        if hal::wait_until(10, || {
            v = self.r(reg);
            v & 2 != 0
        }) {
            Some((v >> 16) as u16)
        } else {
            None
        }
    }

    // ------------------------------------------------------------ rings

    fn desc(ring: &Dma, i: usize) -> *mut u64 {
        unsafe { ring.as_ptr::<u64>().add(i * 2) }
    }

    fn arm_rx(&self, i: usize) {
        let d = Self::desc(&self.rx_ring, i);
        unsafe {
            core::ptr::write_volatile(d, self.rx_bufs.phys + (i * BUF) as u64);
            core::ptr::write_volatile(d.add(1), 0);
        }
    }

    fn init_rx(&mut self) {
        let q = self.rx_q;
        // Multicast table: clear; we accept all multicast with MPE instead.
        for i in 0..128 {
            self.w(MTA + i * 4, 0);
        }
        if self.fam.advanced() {
            self.w(q + Q_DCTL, self.r(q + Q_DCTL) & !DCTL_ENABLE);
            hal::wait_until(10, || self.r(q + Q_DCTL) & DCTL_ENABLE == 0);
        }
        for i in 0..RX_N {
            self.arm_rx(i);
        }
        self.w(q + Q_BAL, self.rx_ring.phys as u32);
        self.w(q + Q_BAH, (self.rx_ring.phys >> 32) as u32);
        self.w(q + Q_LEN, (RX_N * 16) as u32);
        self.w(q + Q_HEAD, 0);
        self.w(q + Q_TAIL, 0);
        if self.fam.advanced() {
            self.w(q + Q_SRRCTL, SRRCTL_BSIZE_2K | SRRCTL_DESC_ADV_ONEBUF | SRRCTL_DROP_EN);
            // Prefetch/host/write-back thresholds 8/8/4, as Linux igb uses.
            self.w(q + Q_DCTL, DCTL_ENABLE | 8 | 8 << 8 | 4 << 16);
            if !hal::wait_until(10, || self.r(q + Q_DCTL) & DCTL_ENABLE != 0) {
                log!("net: RX queue did not enable");
            }
        }
        self.w(RCTL, RCTL_EN | RCTL_BAM | RCTL_MPE | RCTL_SECRC | RCTL_RDMTS_HALF | RCTL_BSIZE_2048);
        hal::fence();
        self.w(q + Q_TAIL, (RX_N - 1) as u32);
        self.rx_next = 0;
    }

    fn init_tx(&mut self) {
        let q = self.tx_q;
        self.w(q + Q_BAL, self.tx_ring.phys as u32);
        self.w(q + Q_BAH, (self.tx_ring.phys >> 32) as u32);
        self.w(q + Q_LEN, (TX_N * 16) as u32);
        self.w(q + Q_HEAD, 0);
        self.w(q + Q_TAIL, 0);
        if self.fam.advanced() {
            self.w(q + Q_DCTL, DCTL_ENABLE | 8 | 1 << 8 | 1 << 16);
            if !hal::wait_until(10, || self.r(q + Q_DCTL) & DCTL_ENABLE != 0) {
                log!("net: TX queue did not enable");
            }
        } else {
            // Inter-packet gap for copper (Linux e1000e defaults: 8, 8, 6).
            self.w(TIPG, 8 | 8 << 10 | 6 << 20);
        }
        self.w(TCTL, TCTL_EN | TCTL_PSP | TCTL_CT | TCTL_COLD_FD | TCTL_RTLC);
        self.tx_tail = 0;
        self.tx_clean = 0;
    }

    // ------------------------------------------------------------ PHY and link

    fn phy_lock(&self) -> bool {
        if !matches!(self.fam, Family::Igb | Family::Igc) {
            return true;
        }
        // SWSM.SMBI then SWSM.SWESMBI, then the PHY0 bit in SW_FW_SYNC.
        let got = hal::wait_until(20, || self.r(SWSM) & 1 == 0)
            && {
                self.w(SWSM, self.r(SWSM) | 2);
                hal::wait_until(20, || self.r(SWSM) & 2 != 0)
            };
        if !got {
            return false;
        }
        let sync = self.r(SW_FW_SYNC);
        if sync & (2 << 16) != 0 {
            // Firmware holds the PHY.
            self.w(SWSM, self.r(SWSM) & !3);
            return false;
        }
        self.w(SW_FW_SYNC, sync | 2);
        self.w(SWSM, self.r(SWSM) & !3);
        true
    }
    fn phy_unlock(&self) {
        if matches!(self.fam, Family::Igb | Family::Igc) {
            self.w(SW_FW_SYNC, self.r(SW_FW_SYNC) & !2);
        }
    }

    fn mdic(&self, v: u32) -> Option<u16> {
        self.w(MDIC, v);
        let mut r = 0;
        if !hal::wait_until(20, || {
            r = self.r(MDIC);
            r & MDIC_READY != 0
        }) || r & MDIC_ERROR != 0
        {
            return None;
        }
        Some(r as u16)
    }
    fn phy_read(&self, reg: u32) -> Option<u16> {
        self.mdic(reg << 16 | self.phy_addr << 21 | MDIC_OP_READ)
    }
    fn phy_write(&self, reg: u32, v: u16) -> bool {
        self.mdic(v as u32 | reg << 16 | self.phy_addr << 21 | MDIC_OP_WRITE).is_some()
    }
    /// Clause-45 register through the clause-22 MMD access registers (igc GPY PHY).
    fn mmd_write(&self, dev: u16, reg: u16, v: u16) -> bool {
        self.phy_write(PHY_MMDAC, dev)
            && self.phy_write(PHY_MMDAAD, reg)
            && self.phy_write(PHY_MMDAC, 0x4000 | dev)
            && self.phy_write(PHY_MMDAAD, v)
    }
    fn mmd_read(&self, dev: u16, reg: u16) -> Option<u16> {
        if self.phy_write(PHY_MMDAC, dev) && self.phy_write(PHY_MMDAAD, reg) && self.phy_write(PHY_MMDAC, 0x4000 | dev) {
            self.phy_read(PHY_MMDAAD)
        } else {
            None
        }
    }

    /// Force the MAC to follow the PHY and (re)start autonegotiation. Does not wait.
    fn start_link(&mut self) {
        let mut ctrl = self.r(CTRL);
        ctrl |= CTRL_SLU;
        ctrl &= !(CTRL_LRST | CTRL_ILOS | CTRL_FRCSPD | CTRL_FRCDPX | CTRL_PHY_RST);
        if self.fam == Family::E1000e {
            ctrl |= CTRL_ASDE;
        }
        self.w(CTRL, ctrl);
        self.flush();

        if self.fam == Family::Pch {
            // The PCH PHY autonegotiates by itself after reset; touching it safely needs
            // the ULP-exit and LANPHYPC sequences (see the module notes). Leave it alone.
            return;
        }
        if !self.phy_lock() {
            log!("net: PHY semaphore busy; relying on the PHY's own autonegotiation");
            return;
        }
        let id = (self.phy_read(PHY_ID1).unwrap_or(0) as u32) << 16 | self.phy_read(PHY_ID2).unwrap_or(0) as u32;
        self.phy_id = id;
        if let Some(bmcr) = self.phy_read(PHY_BMCR) {
            if bmcr & BMCR_PDOWN != 0 {
                self.phy_write(PHY_BMCR, bmcr & !BMCR_PDOWN);
            }
        }
        // Advertise 10/100 half+full, pause, and 1000 full+half.
        self.phy_write(PHY_ANAR, 0x01e1 | 0x0400);
        self.phy_write(PHY_1000T_CTRL, 0x0300);
        if self.fam == Family::Igc {
            let v = self.mmd_read(MMD_AN, MMD_MULTIGBT_AN_CTRL).unwrap_or(0);
            if !self.mmd_write(MMD_AN, MMD_MULTIGBT_AN_CTRL, v | CR_2500T_FD_CAPS) {
                log!("net: igc: could not set the 2.5G advertisement");
            }
        }
        let ok = self.phy_write(PHY_BMCR, BMCR_ANENABLE | BMCR_ANRESTART);
        self.phy_unlock();
        log!("net: PHY id {:#010x} at addr {}, autonegotiation {}", id, self.phy_addr, if ok { "restarted" } else { "write failed" });
    }
}

impl Nic for Intel {
    fn name(&self) -> &str {
        &self.name
    }
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link(&self) -> Link {
        let s = self.r(STATUS);
        if s & STATUS_LU == 0 {
            return Link { up: false, mbps: 0, full_duplex: false };
        }
        let mut mbps = match (s >> 6) & 3 {
            0 => 10,
            1 => 100,
            _ => 1000,
        };
        if self.fam == Family::Igc && mbps == 1000 && s & STATUS_SPEED_2500 != 0 {
            mbps = 2500;
        }
        Link { up: true, mbps, full_duplex: s & STATUS_FD != 0 }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUF {
            return false;
        }
        self.reclaim_tx();
        let next = (self.tx_tail + 1) % TX_N;
        if next == self.tx_clean {
            return false; // ring full
        }
        let i = self.tx_tail;
        let len = frame.len().max(60);
        unsafe {
            let buf = self.tx_bufs.virt.add(i * BUF);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buf, frame.len());
            if frame.len() < 60 {
                core::ptr::write_bytes(buf.add(frame.len()), 0, 60 - frame.len());
            }
            let d = Self::desc(&self.tx_ring, i);
            let addr = self.tx_bufs.phys + (i * BUF) as u64;
            let q1 = if self.fam.advanced() {
                len as u64
                    | ADV_TXD_DTYP_DATA
                    | ADV_TXD_DEXT
                    | TXD_CMD_EOP
                    | TXD_CMD_IFCS
                    | TXD_CMD_RS
                    | (len as u64) << ADV_TXD_PAYLEN_SHIFT
            } else {
                len as u64 | TXD_CMD_EOP | TXD_CMD_IFCS | TXD_CMD_RS
            };
            core::ptr::write_volatile(d, addr);
            core::ptr::write_volatile(d.add(1), q1);
        }
        self.tx_tail = next;
        hal::fence();
        self.w(self.tx_q + Q_TAIL, next as u32);
        true
    }

    fn recv(&mut self, out: &mut [u8]) -> Option<usize> {
        loop {
            let i = self.rx_next;
            let d = Self::desc(&self.rx_ring, i);
            let q1 = unsafe { core::ptr::read_volatile(d.add(1)) };
            let (dd, eop, len) = if self.fam.advanced() {
                (q1 & ADV_RXD_DD != 0, q1 & ADV_RXD_EOP != 0, ((q1 >> 32) & 0xffff) as usize)
            } else {
                (q1 & RXD_DD != 0, q1 & RXD_EOP != 0, (q1 & 0xffff) as usize)
            };
            if !dd {
                return None;
            }
            hal::fence();
            let mut got = None;
            if eop && len <= out.len() && len <= BUF {
                unsafe { core::ptr::copy_nonoverlapping(self.rx_bufs.virt.add(i * BUF), out.as_mut_ptr(), len) };
                got = Some(len);
            }
            // Give the descriptor back: the tail points at the last descriptor we own.
            self.arm_rx(i);
            hal::fence();
            self.w(self.rx_q + Q_TAIL, i as u32);
            self.rx_next = (i + 1) % RX_N;
            if got.is_some() {
                return got;
            }
            // Multi-descriptor (oversized) frame or error: dropped, keep going.
        }
    }

    fn reclaim_tx(&mut self) {
        while self.tx_clean != self.tx_tail {
            let d = Self::desc(&self.tx_ring, self.tx_clean);
            if unsafe { core::ptr::read_volatile(d.add(1)) } & TXD_DD == 0 {
                break;
            }
            self.tx_clean = (self.tx_clean + 1) % TX_N;
        }
    }

    fn handle_irq(&mut self) -> u32 {
        // Reading ICR acknowledges the causes. With MSI-X the caller then polls rx/tx.
        self.r(ICR)
    }
}
