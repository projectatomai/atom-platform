//! Just enough ACPI to find PCI Express configuration space (the MCFG table).

#[derive(Clone, Copy, Debug)]
pub struct Ecam {
    pub base: u64,
    pub segment: u16,
    pub bus_start: u8,
    pub bus_end: u8,
}

unsafe fn rd<T: Copy>(a: u64) -> T {
    unsafe { core::ptr::read_unaligned(a as *const T) }
}

/// Walk RSDP -> XSDT and return MCFG entries plus the number of tables seen.
pub fn find_ecam(rsdp: u64, out: &mut [Option<Ecam>; 8]) -> usize {
    if rsdp == 0 {
        return 0;
    }
    unsafe {
        if &rd::<[u8; 8]>(rsdp) != b"RSD PTR " {
            return 0;
        }
        let rev: u8 = rd(rsdp + 15);
        let (root, wide) = if rev >= 2 { (rd::<u64>(rsdp + 24), true) } else { (rd::<u32>(rsdp + 16) as u64, false) };
        let len: u32 = rd(root + 4);
        let step = if wide { 8 } else { 4 };
        let n = (len as u64 - 36) / step;
        let mut found = 0;
        for i in 0..n {
            let t = if wide { rd::<u64>(root + 36 + i * 8) } else { rd::<u32>(root + 36 + i * 4) as u64 };
            if &rd::<[u8; 4]>(t) == b"MCFG" {
                let tl: u32 = rd(t + 4);
                let entries = (tl as u64 - 44) / 16;
                for e in 0..entries.min(8) {
                    let a = t + 44 + e * 16;
                    out[found] = Some(Ecam { base: rd(a), segment: rd(a + 8), bus_start: rd(a + 10), bus_end: rd(a + 11) });
                    found += 1;
                }
            }
        }
        found
    }
}
