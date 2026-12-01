//! ACPI table lookup: MCFG (PCI Express config space), MADT (CPUs), HPET.

use crate::kapi::mem::phys_to_virt;

#[derive(Clone, Copy, Debug)]
pub struct Ecam {
    pub base: u64,
    pub segment: u16,
    pub bus_start: u8,
    pub bus_end: u8,
}

unsafe fn rd<T: Copy>(phys: u64) -> T {
    unsafe { core::ptr::read_unaligned(phys_to_virt(phys) as *const T) }
}

/// Physical address of the first table with this signature.
pub fn find(rsdp: u64, sig: &[u8; 4]) -> Option<u64> {
    if rsdp == 0 {
        return None;
    }
    unsafe {
        if &rd::<[u8; 8]>(rsdp) != b"RSD PTR " {
            return None;
        }
        let rev: u8 = rd(rsdp + 15);
        let (root, wide) = if rev >= 2 { (rd::<u64>(rsdp + 24), true) } else { (rd::<u32>(rsdp + 16) as u64, false) };
        let len: u32 = rd(root + 4);
        let step = if wide { 8 } else { 4 };
        for i in 0..(len as u64 - 36) / step {
            let t = if wide { rd::<u64>(root + 36 + i * 8) } else { rd::<u32>(root + 36 + i * 4) as u64 };
            if &rd::<[u8; 4]>(t) == sig {
                return Some(t);
            }
        }
        None
    }
}

pub fn ecam(rsdp: u64) -> [Option<Ecam>; 8] {
    let mut out = [None; 8];
    if let Some(t) = find(rsdp, b"MCFG") {
        unsafe {
            let tl: u32 = rd(t + 4);
            for e in 0..((tl as u64 - 44) / 16).min(8) {
                let a = t + 44 + e * 16;
                out[e as usize] = Some(Ecam { base: rd(a), segment: rd(a + 8), bus_start: rd(a + 10), bus_end: rd(a + 11) });
            }
        }
    }
    out
}

/// APIC ids of enabled CPUs from the MADT (local APIC and x2APIC entries).
pub fn cpus(rsdp: u64, out: &mut [u32; 256]) -> usize {
    let Some(t) = find(rsdp, b"APIC") else { return 0 };
    let mut n = 0;
    unsafe {
        let len: u32 = rd(t + 4);
        let mut p = t + 44;
        while p + 2 <= t + len as u64 && n < 256 {
            let ty: u8 = rd(p);
            let l: u8 = rd(p + 1);
            if l < 2 {
                break;
            }
            match ty {
                0 if rd::<u32>(p + 4) & 3 != 0 => {
                    out[n] = rd::<u8>(p + 3) as u32;
                    n += 1;
                }
                9 if rd::<u32>(p + 8) & 3 != 0 => {
                    out[n] = rd::<u32>(p + 4);
                    n += 1;
                }
                _ => {}
            }
            p += l as u64;
        }
    }
    n
}
