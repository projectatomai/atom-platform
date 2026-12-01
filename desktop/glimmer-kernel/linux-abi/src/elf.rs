//! ELF64 x86-64 loading: segment plans for an executable and its PT_INTERP
//! (ld-linux), and the System V initial process stack with the auxiliary
//! vector glibc's dynamic loader expects.

use alloc::string::String;
use alloc::vec::Vec;

use crate::core_api::prot;
use crate::errno::{EINVAL, ENOEXEC, Errno};

pub const PAGE: u64 = 4096;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PT_GNU_STACK: u32 = 0x6474_e551;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;

/// One PT_LOAD segment, page-aligned for mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Page-aligned virtual address (before the load bias).
    pub vaddr: u64,
    /// Page-aligned file offset of the first mapped byte.
    pub offset: u64,
    /// Bytes to copy from the file, counted from `vaddr`.
    pub file_len: u64,
    /// Bytes of address space, counted from `vaddr`, rounded up to pages.
    pub mem_len: u64,
    pub prot: u32,
}

#[derive(Clone, Debug)]
pub struct Image {
    pub is_pie: bool,
    pub entry: u64,
    pub segments: Vec<Segment>,
    pub interp: Option<String>,
    /// Virtual address of the program headers (for AT_PHDR), before bias.
    pub phdr_vaddr: u64,
    pub phnum: u16,
    pub phentsize: u16,
    pub exec_stack: bool,
}

impl Image {
    /// Total span of address space the image needs, from the lowest
    /// segment start to the highest segment end.
    pub fn span(&self) -> (u64, u64) {
        let lo = self.segments.iter().map(|s| s.vaddr).min().unwrap_or(0);
        let hi = self.segments.iter().map(|s| s.vaddr + s.mem_len).max().unwrap_or(0);
        (lo, hi)
    }
}

fn u16_at(b: &[u8], o: usize) -> Result<u16, Errno> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or(ENOEXEC)
}
fn u32_at(b: &[u8], o: usize) -> Result<u32, Errno> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or(ENOEXEC)
}
fn u64_at(b: &[u8], o: usize) -> Result<u64, Errno> {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).ok_or(ENOEXEC)
}

const fn down(x: u64) -> u64 {
    x & !(PAGE - 1)
}
const fn up(x: u64) -> u64 {
    (x + PAGE - 1) & !(PAGE - 1)
}

/// Parse an ELF64 little-endian x86-64 executable or shared object.
pub fn parse(file: &[u8]) -> Result<Image, Errno> {
    if file.len() < 64 || &file[0..4] != b"\x7fELF" || file[4] != 2 || file[5] != 1 {
        return Err(ENOEXEC);
    }
    let e_type = u16_at(file, 16)?;
    if u16_at(file, 18)? != EM_X86_64 || !(e_type == ET_EXEC || e_type == ET_DYN) {
        return Err(ENOEXEC);
    }
    let entry = u64_at(file, 24)?;
    let phoff = u64_at(file, 32)? as usize;
    let phentsize = u16_at(file, 54)?;
    let phnum = u16_at(file, 56)?;
    if phentsize < 56 {
        return Err(ENOEXEC);
    }

    let mut segments = Vec::new();
    let mut interp = None;
    let mut phdr_vaddr = None;
    let mut exec_stack = false;
    let mut first_load: Option<(u64, u64)> = None; // (vaddr, offset)

    for i in 0..phnum as usize {
        let p = phoff + i * phentsize as usize;
        let p_type = u32_at(file, p)?;
        let flags = u32_at(file, p + 4)?;
        let offset = u64_at(file, p + 8)?;
        let vaddr = u64_at(file, p + 16)?;
        let filesz = u64_at(file, p + 32)?;
        let memsz = u64_at(file, p + 40)?;
        match p_type {
            PT_LOAD => {
                if memsz < filesz || (vaddr % PAGE) != (offset % PAGE) {
                    return Err(ENOEXEC);
                }
                if first_load.is_none() {
                    first_load = Some((vaddr, offset));
                }
                let mut pr = 0;
                if flags & 4 != 0 {
                    pr |= prot::READ;
                }
                if flags & 2 != 0 {
                    pr |= prot::WRITE;
                }
                if flags & 1 != 0 {
                    pr |= prot::EXEC;
                }
                let a = down(vaddr);
                segments.push(Segment {
                    vaddr: a,
                    offset: down(offset),
                    file_len: vaddr + filesz - a,
                    mem_len: up(vaddr + memsz) - a,
                    prot: pr,
                });
            }
            PT_INTERP => {
                let s = file.get(offset as usize..(offset + filesz) as usize).ok_or(ENOEXEC)?;
                let s = s.split(|&c| c == 0).next().unwrap_or(&[]);
                interp = Some(String::from(core::str::from_utf8(s).map_err(|_| ENOEXEC)?));
            }
            PT_PHDR => phdr_vaddr = Some(vaddr),
            PT_GNU_STACK => exec_stack = flags & 1 != 0,
            _ => {}
        }
    }
    if segments.is_empty() {
        return Err(ENOEXEC);
    }
    // Without PT_PHDR, the headers sit inside the first PT_LOAD.
    let phdr_vaddr = match phdr_vaddr {
        Some(v) => v,
        None => {
            let (v, o) = first_load.unwrap();
            v - o + phoff as u64
        }
    };
    Ok(Image {
        is_pie: e_type == ET_DYN,
        entry,
        segments,
        interp,
        phdr_vaddr,
        phnum,
        phentsize,
        exec_stack,
    })
}

/// Auxiliary vector keys used by glibc's loader.
pub mod at {
    pub const NULL: u64 = 0;
    pub const PHDR: u64 = 3;
    pub const PHENT: u64 = 4;
    pub const PHNUM: u64 = 5;
    pub const PAGESZ: u64 = 6;
    pub const BASE: u64 = 7;
    pub const FLAGS: u64 = 8;
    pub const ENTRY: u64 = 9;
    pub const UID: u64 = 11;
    pub const EUID: u64 = 12;
    pub const GID: u64 = 13;
    pub const EGID: u64 = 14;
    pub const PLATFORM: u64 = 15;
    pub const HWCAP: u64 = 16;
    pub const CLKTCK: u64 = 17;
    pub const SECURE: u64 = 23;
    pub const RANDOM: u64 = 25;
    pub const HWCAP2: u64 = 26;
    pub const EXECFN: u64 = 31;
    pub const MINSIGSTKSZ: u64 = 51;
}

/// Where things landed, used to fill the auxiliary vector.
#[derive(Clone, Copy, Debug)]
pub struct Loaded {
    /// Load bias of the main executable (0 for ET_EXEC).
    pub exe_bias: u64,
    /// Load bias of ld-linux (AT_BASE), 0 if statically linked.
    pub interp_bias: u64,
}

pub fn auxv(img: &Image, l: Loaded, hwcap: u64) -> Vec<(u64, u64)> {
    alloc::vec![
        (at::PHDR, img.phdr_vaddr + l.exe_bias),
        (at::PHENT, img.phentsize as u64),
        (at::PHNUM, img.phnum as u64),
        (at::PAGESZ, PAGE),
        (at::BASE, l.interp_bias),
        (at::FLAGS, 0),
        (at::ENTRY, img.entry + l.exe_bias),
        (at::UID, 0),
        (at::EUID, 0),
        (at::GID, 0),
        (at::EGID, 0),
        (at::HWCAP, hwcap),
        (at::CLKTCK, 100),
        (at::SECURE, 0),
        (at::MINSIGSTKSZ, 2048),
    ]
}

/// The initial stack image. `bytes` must be copied so that its last byte
/// is just below `top`; `rsp` is where the program starts.
pub struct InitialStack {
    pub bytes: Vec<u8>,
    pub rsp: u64,
}

/// Build the System V x86-64 initial stack at `top` (16-byte aligned):
/// argc, argv[], NULL, envp[], NULL, auxv pairs, AT_NULL, then the strings,
/// 16 random bytes (AT_RANDOM), and the platform string.
pub fn initial_stack(
    top: u64,
    argv: &[&str],
    envp: &[&str],
    aux: &[(u64, u64)],
    random: [u8; 16],
) -> Result<InitialStack, Errno> {
    if top % 16 != 0 {
        return Err(EINVAL);
    }
    // String area, growing down from `top`.
    let mut strings: Vec<u8> = Vec::new();
    let mut place = |s: &[u8]| -> u64 {
        strings.splice(0..0, s.iter().copied());
        strings.len() as u64 // offset from the top, resolved below
    };
    let platform_off = place(b"x86_64\0");
    let random_off = place(&random);
    let mut env_offs = Vec::new();
    for e in envp.iter().rev() {
        let mut v = Vec::from(e.as_bytes());
        v.push(0);
        env_offs.push(place(&v));
    }
    env_offs.reverse();
    let mut arg_offs = Vec::new();
    for a in argv.iter().rev() {
        let mut v = Vec::from(a.as_bytes());
        v.push(0);
        arg_offs.push(place(&v));
    }
    arg_offs.reverse();
    let addr = |off: u64| top - off;
    let execfn = arg_offs.first().map(|&o| addr(o)).unwrap_or(0);

    let strings_start = top - strings.len() as u64;
    // Word area.
    let mut words: Vec<u64> = Vec::new();
    words.push(argv.len() as u64);
    words.extend(arg_offs.iter().map(|&o| addr(o)));
    words.push(0);
    words.extend(env_offs.iter().map(|&o| addr(o)));
    words.push(0);
    for &(k, v) in aux {
        words.push(k);
        words.push(v);
    }
    words.extend([at::RANDOM, addr(random_off), at::PLATFORM, addr(platform_off)]);
    words.extend([at::EXECFN, execfn, at::NULL, 0]);

    let words_len = words.len() as u64 * 8;
    let rsp = (strings_start - words_len) & !15;
    let total = (top - rsp) as usize;
    let mut bytes = alloc::vec![0u8; total];
    for (i, w) in words.iter().enumerate() {
        bytes[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let s = (strings_start - rsp) as usize;
    bytes[s..].copy_from_slice(&strings);
    Ok(InitialStack { bytes, rsp })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    #[test]
    fn parses_host_true_and_its_loader() {
        let Some(exe) = read("/bin/true").or_else(|| read("/usr/bin/true")) else { return };
        let img = parse(&exe).expect("parse /bin/true");
        assert!(!img.segments.is_empty());
        let interp = img.interp.clone().expect("dynamically linked");
        assert!(interp.contains("ld-linux-x86-64"), "{interp}");
        assert!(img.segments.iter().any(|s| s.prot & prot::EXEC != 0));
        for s in &img.segments {
            assert_eq!(s.vaddr % PAGE, 0);
            assert_eq!(s.offset % PAGE, 0);
            assert!(s.file_len <= s.mem_len);
        }
        let ld = read(&interp).expect("read interp");
        let ldi = parse(&ld).expect("parse ld-linux");
        assert!(ldi.is_pie && ldi.interp.is_none());
        let (lo, _) = ldi.span();
        assert_eq!(lo, 0);
    }

    #[test]
    fn rejects_non_elf() {
        assert_eq!(parse(b"#!/bin/sh\n").unwrap_err(), ENOEXEC);
        assert_eq!(parse(&[0u8; 128]).unwrap_err(), ENOEXEC);
    }

    #[test]
    fn stack_layout_matches_sysv() {
        let top = 0x7fff_0000_0000u64;
        let img = Image {
            is_pie: true,
            entry: 0x1000,
            segments: alloc::vec![],
            interp: None,
            phdr_vaddr: 0x40,
            phnum: 11,
            phentsize: 56,
            exec_stack: false,
        };
        let aux = auxv(&img, Loaded { exe_bias: 0x5555_0000_0000, interp_bias: 0x7f00_0000_0000 }, 0);
        let st = initial_stack(top, &["prog", "-x"], &["A=1"], &aux, [7; 16]).unwrap();
        assert_eq!(st.rsp % 16, 0);
        assert_eq!(st.rsp + st.bytes.len() as u64, top);
        let w = |i: usize| u64::from_le_bytes(st.bytes[i * 8..i * 8 + 8].try_into().unwrap());
        let s = |a: u64| {
            let o = (a - st.rsp) as usize;
            let end = st.bytes[o..].iter().position(|&c| c == 0).unwrap();
            String::from_utf8(st.bytes[o..o + end].to_vec()).unwrap()
        };
        assert_eq!(w(0), 2);
        assert_eq!(s(w(1)), "prog");
        assert_eq!(s(w(2)), "-x");
        assert_eq!(w(3), 0);
        assert_eq!(s(w(4)), "A=1");
        assert_eq!(w(5), 0);
        // auxv
        let mut i = 6;
        let mut found = std::collections::HashMap::new();
        loop {
            let (k, v) = (w(i), w(i + 1));
            i += 2;
            if k == at::NULL {
                break;
            }
            found.insert(k, v);
        }
        assert_eq!(found[&at::ENTRY], 0x5555_0000_1000);
        assert_eq!(found[&at::BASE], 0x7f00_0000_0000);
        assert_eq!(found[&at::PHDR], 0x5555_0000_0040);
        assert_eq!(s(found[&at::PLATFORM]), "x86_64");
        assert_eq!(s(found[&at::EXECFN]), "prog");
        let r = (found[&at::RANDOM] - st.rsp) as usize;
        assert_eq!(&st.bytes[r..r + 16], &[7; 16]);
    }
}
