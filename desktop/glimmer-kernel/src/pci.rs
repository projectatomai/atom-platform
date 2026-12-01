//! PCI / PCI Express enumeration through ECAM, with legacy port I/O fallback.

use crate::acpi::Ecam;
use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub struct Device {
    pub seg: u16,
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    cfg: u64, // ECAM address of this function, or 0 for port I/O
}

impl Device {
    pub fn read32(&self, off: u16) -> u32 {
        if self.cfg != 0 {
            unsafe { core::ptr::read_volatile((self.cfg + off as u64) as *const u32) }
        } else {
            port_read(self.bus, self.dev, self.func, off)
        }
    }
    pub fn write32(&self, off: u16, v: u32) {
        if self.cfg != 0 {
            unsafe { core::ptr::write_volatile((self.cfg + off as u64) as *mut u32, v) }
        } else {
            port_write(self.bus, self.dev, self.func, off, v)
        }
    }
    pub fn read16(&self, off: u16) -> u16 {
        (self.read32(off & !3) >> ((off & 2) * 8)) as u16
    }

    /// Physical address of a memory BAR (handles 64-bit BARs).
    pub fn bar(&self, i: u16) -> u64 {
        let lo = self.read32(0x10 + i * 4);
        if lo & 1 != 0 {
            return 0; // I/O BAR
        }
        let mut a = (lo & !0xf) as u64;
        if lo >> 1 & 3 == 2 {
            a |= (self.read32(0x14 + i * 4) as u64) << 32;
        }
        a
    }

    /// Turn on memory decoding and bus mastering.
    pub fn enable(&self) {
        let cmd = self.read32(0x04);
        self.write32(0x04, (cmd & 0xffff) | 0x6);
    }

    pub fn kind(&self) -> &'static str {
        match (self.class, self.subclass) {
            (0x01, 0x08) => "NVMe storage",
            (0x01, 0x06) => "SATA storage",
            (0x01, _) => "storage",
            (0x02, _) => "network",
            (0x03, _) => "display",
            (0x04, 0x03) => "audio",
            (0x04, _) => "multimedia",
            (0x06, 0x00) => "host bridge",
            (0x06, 0x01) => "ISA bridge",
            (0x06, 0x04) => "PCI bridge",
            (0x06, _) => "bridge",
            (0x0c, 0x03) => "USB",
            (0x0c, 0x05) => "SMBus",
            (0x08, _) => "system",
            (0x10, _) => "crypto",
            (0x11, _) => "signal processing",
            _ => "other",
        }
    }
}

fn port_addr(bus: u8, dev: u8, func: u8, off: u16) -> u32 {
    0x8000_0000 | (bus as u32) << 16 | (dev as u32) << 11 | (func as u32) << 8 | (off as u32 & 0xfc)
}
fn port_read(bus: u8, dev: u8, func: u8, off: u16) -> u32 {
    unsafe {
        crate::arch::outl(0xcf8, port_addr(bus, dev, func, off));
        crate::arch::inl(0xcfc)
    }
}
fn port_write(bus: u8, dev: u8, func: u8, off: u16, v: u32) {
    unsafe {
        crate::arch::outl(0xcf8, port_addr(bus, dev, func, off));
        crate::arch::outl(0xcfc, v)
    }
}

fn probe(seg: u16, bus: u8, dev: u8, func: u8, cfg: u64) -> Option<Device> {
    let mut d = Device { seg, bus, dev, func, vendor: 0, device: 0, class: 0, subclass: 0, prog_if: 0, cfg };
    let id = d.read32(0);
    if id & 0xffff == 0xffff || id == 0 {
        return None;
    }
    d.vendor = id as u16;
    d.device = (id >> 16) as u16;
    let c = d.read32(8);
    d.class = (c >> 24) as u8;
    d.subclass = (c >> 16) as u8;
    d.prog_if = (c >> 8) as u8;
    Some(d)
}

pub fn scan(ecam: &[Option<Ecam>]) -> Vec<Device> {
    let mut out = Vec::new();
    let regions: Vec<Ecam> = ecam.iter().flatten().copied().collect();
    if regions.is_empty() {
        for bus in 0..=255u8 {
            scan_bus(&mut out, 0, bus, |_, _, _| 0);
        }
    } else {
        for e in regions {
            for bus in e.bus_start..=e.bus_end {
                scan_bus(&mut out, e.segment, bus, |b, d, f| {
                    e.base + (((b - e.bus_start) as u64) << 20 | (d as u64) << 15 | (f as u64) << 12)
                });
            }
        }
    }
    out
}

fn scan_bus(out: &mut Vec<Device>, seg: u16, bus: u8, addr: impl Fn(u8, u8, u8) -> u64) {
    for dev in 0..32u8 {
        let Some(d0) = probe(seg, bus, dev, 0, addr(bus, dev, 0)) else { continue };
        let multi = d0.read32(0x0c) >> 16 & 0x80 != 0;
        out.push(d0);
        if multi {
            for func in 1..8u8 {
                if let Some(d) = probe(seg, bus, dev, func, addr(bus, dev, func)) {
                    out.push(d);
                }
            }
        }
    }
}

pub fn vendor_name(v: u16) -> &'static str {
    match v {
        0x10de => "NVIDIA",
        0x1022 => "AMD",
        0x1002 => "AMD/ATI",
        0x8086 => "Intel",
        0x1b36 | 0x1af4 => "QEMU/virtio",
        0x1234 => "QEMU",
        0x144d => "Samsung",
        0x15b7 => "WD/SanDisk",
        0x10ec => "Realtek",
        0x14e4 => "Broadcom",
        0x1987 => "Phison",
        0x2646 => "Kingston",
        0x1c5c => "SK hynix",
        _ => "",
    }
}
