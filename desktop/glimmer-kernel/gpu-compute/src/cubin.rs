//! sm_89 cubin (NVIDIA CUDA ELF) parsing: everything a launch needs.
//!
//! Per kernel `<name>` a cubin from ptxas has:
//! - `.text.<name>`: SASS. `sh_info >> 24` is the register count, `(sh_flags >> 20) & 0x7f` the barrier count.
//! - `.nv.info.<name>`: EIATTR records (param layout, constant bank param base, thread limits, ...).
//! - `.nv.info`: module-wide EIATTRs (EIATTR_REGCOUNT / FRAME_SIZE / MIN_STACK_SIZE per function symbol).
//! - `.nv.constant0.<name>`: size of constant bank 0 (driver params + kernel params).
//! - `.nv.shared.<name>` (NOBITS): static shared memory size.
//!
//! EIATTR record: `u8 format, u8 attribute`, then for format 4 (SVAL) a `u16 size` and
//! `size` bytes, for format 3 (HVAL) a `u16` value, for formats 1/2 a `u16` filler.

use crate::error::{Error, Result};
use alloc::string::String;
use alloc::vec::Vec;

pub const EM_CUDA: u16 = 190;

// EIATTR attribute ids (subset, from NVIDIA's cubin format as dumped by cuobjdump/nvdisasm).
pub const EIATTR_CTAIDZ_USED: u8 = 0x04;
pub const EIATTR_MAX_THREADS: u8 = 0x05;
pub const EIATTR_PARAM_CBANK: u8 = 0x0a;
pub const EIATTR_REQNTID: u8 = 0x10;
pub const EIATTR_FRAME_SIZE: u8 = 0x11;
pub const EIATTR_MIN_STACK_SIZE: u8 = 0x12;
pub const EIATTR_KPARAM_INFO: u8 = 0x17;
pub const EIATTR_CBANK_PARAM_SIZE: u8 = 0x19;
pub const EIATTR_MAXREG_COUNT: u8 = 0x1b;
pub const EIATTR_EXIT_INSTR_OFFSETS: u8 = 0x1c;
pub const EIATTR_REGCOUNT: u8 = 0x2f;
pub const EIATTR_CUDA_API_VERSION: u8 = 0x37;

pub const EIFMT_NVAL: u8 = 1;
pub const EIFMT_BVAL: u8 = 2;
pub const EIFMT_HVAL: u8 = 3;
pub const EIFMT_SVAL: u8 = 4;

/// One kernel parameter (EIATTR_KPARAM_INFO).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Param {
    pub ordinal: u16,
    /// Byte offset relative to the param base in constant bank 0.
    pub offset: u16,
    pub size: u16,
}

/// Launch-relevant facts about one kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelInfo {
    pub name: String,
    pub sm: u32,
    /// Offset and size of `.text.<name>` in the file.
    pub text_offset: usize,
    pub text_size: usize,
    pub registers: u32,
    pub barriers: u32,
    pub shared_size: u32,
    /// Size of `.nv.constant0.<name>` (driver area + params).
    pub const0_size: u32,
    /// Where the params start in constant bank 0 (EIATTR_PARAM_CBANK), 0x160 on sm_89.
    pub param_base: u32,
    pub param_size: u32,
    /// Params sorted by ordinal.
    pub params: Vec<Param>,
    pub max_threads: Option<[u32; 3]>,
    pub req_threads: Option<[u32; 3]>,
    pub max_regs: Option<u32>,
    pub min_stack: u32,
    pub frame_size: u32,
}

impl KernelInfo {
    pub fn threads_limit(&self) -> u32 {
        if let Some(r) = self.req_threads {
            return r[0] * r[1] * r[2];
        }
        if let Some(m) = self.max_threads {
            return m[0] * m[1] * m[2];
        }
        1024
    }
}

#[derive(Clone, Copy, Debug)]
struct Section {
    name: u32,
    sh_type: u32,
    flags: u64,
    offset: u64,
    size: u64,
    info: u32,
}

/// A parsed cubin borrowing its bytes.
pub struct Cubin<'a> {
    data: &'a [u8],
    sections: Vec<Section>,
    shstr: Section,
    symtab: Option<Section>,
    strtab: Option<Section>,
    pub sm: u32,
}

fn rd<const N: usize>(d: &[u8], off: usize) -> Result<[u8; N]> {
    d.get(off..off + N).and_then(|s| s.try_into().ok()).ok_or(Error::Cubin("truncated"))
}
fn u16_at(d: &[u8], off: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(rd(d, off)?))
}
fn u32_at(d: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(rd(d, off)?))
}
fn u64_at(d: &[u8], off: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(rd(d, off)?))
}

impl<'a> Cubin<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() < 64 || &data[..4] != b"\x7fELF" {
            return Err(Error::Cubin("not an ELF file"));
        }
        if data[4] != 2 || data[5] != 1 {
            return Err(Error::Cubin("not a little-endian ELF64"));
        }
        if u16_at(data, 0x12)? != EM_CUDA {
            return Err(Error::Cubin("not a CUDA ELF (e_machine != EM_CUDA)"));
        }
        let flags = u32_at(data, 0x30)?;
        let shoff = u64_at(data, 0x28)? as usize;
        let shentsize = u16_at(data, 0x3a)? as usize;
        let shnum = u16_at(data, 0x3c)? as usize;
        let shstrndx = u16_at(data, 0x3e)? as usize;
        if shentsize != 64 || shstrndx >= shnum {
            return Err(Error::Cubin("bad section header table"));
        }
        let mut sections = Vec::with_capacity(shnum);
        for i in 0..shnum {
            let b = shoff + i * 64;
            let s = Section {
                name: u32_at(data, b)?,
                sh_type: u32_at(data, b + 4)?,
                flags: u64_at(data, b + 8)?,
                offset: u64_at(data, b + 0x18)?,
                size: u64_at(data, b + 0x20)?,
                info: u32_at(data, b + 0x2c)?,
            };
            if s.sh_type != 8 /* NOBITS */ && (s.offset + s.size) as usize > data.len() {
                return Err(Error::Cubin("section out of bounds"));
            }
            sections.push(s);
        }
        let shstr = sections[shstrndx];
        let mut c = Cubin { data, sections, shstr, symtab: None, strtab: None, sm: flags & 0xff };
        c.symtab = c.find(".symtab");
        c.strtab = c.find(".strtab");
        Ok(c)
    }

    fn str_at(&self, tab: Section, off: u32) -> Result<&'a str> {
        let start = tab.offset as usize + off as usize;
        let rest = self.data.get(start..(tab.offset + tab.size) as usize).ok_or(Error::Cubin("bad string offset"))?;
        let end = rest.iter().position(|&b| b == 0).ok_or(Error::Cubin("unterminated string"))?;
        core::str::from_utf8(&rest[..end]).map_err(|_| Error::Cubin("non-UTF-8 name"))
    }

    fn name(&self, s: &Section) -> &'a str {
        self.str_at(self.shstr, s.name).unwrap_or("")
    }

    fn find(&self, name: &str) -> Option<Section> {
        self.sections.iter().copied().find(|s| self.name(s) == name)
    }

    fn bytes(&self, s: Section) -> &'a [u8] {
        if s.sh_type == 8 { &[] } else { &self.data[s.offset as usize..(s.offset + s.size) as usize] }
    }

    /// Names of all kernels (`.text.<name>` sections).
    pub fn kernel_names(&self) -> Vec<&'a str> {
        self.sections.iter().filter_map(|s| self.name(s).strip_prefix(".text.")).collect()
    }

    /// Symbol index of `name` in `.symtab`.
    fn symbol_index(&self, name: &str) -> Option<u32> {
        let (sym, str_) = (self.symtab?, self.strtab?);
        let n = (sym.size / 24) as usize;
        (0..n).find_map(|i| {
            let b = sym.offset as usize + i * 24;
            let nm = u32_at(self.data, b).ok()?;
            (self.str_at(str_, nm).ok()? == name).then_some(i as u32)
        })
    }

    /// Contents of a section by name (`None` if absent; empty for NOBITS).
    pub fn section_bytes(&self, name: &str) -> Option<&'a [u8]> {
        self.find(name).map(|s| self.bytes(s))
    }

    /// Contents of `.nv.constant0.<name>`.
    pub fn kernel_const0(&self, name: &str) -> Option<&'a [u8]> {
        self.section_bytes(&alloc::format!(".nv.constant0.{name}"))
    }

    /// The machine code of a kernel.
    pub fn text(&self, k: &KernelInfo) -> &'a [u8] {
        &self.data[k.text_offset..k.text_offset + k.text_size]
    }

    pub fn kernel(&self, name: &str) -> Result<KernelInfo> {
        let text = self.find(&alloc::format!(".text.{name}")).ok_or(Error::Cubin("no .text.<name> for kernel"))?;
        for rel in [".rel.text.", ".rela.text."] {
            if let Some(r) = self.find(&alloc::format!("{rel}{name}"))
                && r.size != 0
            {
                return Err(Error::Cubin("kernel has relocations (not supported yet)"));
            }
        }
        let mut k = KernelInfo {
            name: String::from(name),
            sm: self.sm,
            text_offset: text.offset as usize,
            text_size: text.size as usize,
            registers: text.info >> 24,
            barriers: ((text.flags >> 20) & 0x7f) as u32,
            shared_size: self.find(&alloc::format!(".nv.shared.{name}")).map(|s| s.size as u32).unwrap_or(0),
            const0_size: self.find(&alloc::format!(".nv.constant0.{name}")).map(|s| s.size as u32).unwrap_or(0),
            param_base: 0,
            param_size: 0,
            params: Vec::new(),
            max_threads: None,
            req_threads: None,
            max_regs: None,
            min_stack: 0,
            frame_size: 0,
        };

        if let Some(info) = self.find(&alloc::format!(".nv.info.{name}")) {
            for (fmt, attr, val) in eiattrs(self.bytes(info))? {
                match (fmt, attr) {
                    (EIFMT_SVAL, EIATTR_PARAM_CBANK) if val.len() >= 8 => {
                        k.param_base = u16_at(val, 4)? as u32;
                        k.param_size = u16_at(val, 6)? as u32;
                    }
                    (EIFMT_HVAL, EIATTR_CBANK_PARAM_SIZE) => k.param_size = u16_at(val, 0)? as u32,
                    (EIFMT_SVAL, EIATTR_KPARAM_INFO) if val.len() >= 12 => {
                        let flags = u32_at(val, 8)?;
                        k.params.push(Param {
                            ordinal: u16_at(val, 4)?,
                            offset: u16_at(val, 6)?,
                            size: ((flags >> 18) & 0x3fff) as u16,
                        });
                    }
                    (EIFMT_SVAL, EIATTR_MAX_THREADS) if val.len() >= 12 => {
                        k.max_threads = Some([u32_at(val, 0)?, u32_at(val, 4)?, u32_at(val, 8)?])
                    }
                    (EIFMT_SVAL, EIATTR_REQNTID) if val.len() >= 12 => {
                        k.req_threads = Some([u32_at(val, 0)?, u32_at(val, 4)?, u32_at(val, 8)?])
                    }
                    (EIFMT_HVAL, EIATTR_MAXREG_COUNT) => k.max_regs = Some(u16_at(val, 0)? as u32),
                    _ => {}
                }
            }
        }
        k.params.sort_by_key(|p| p.ordinal);

        // Module-wide attributes keyed by function symbol index.
        if let (Some(info), Some(sym)) = (self.find(".nv.info"), self.symbol_index(name)) {
            for (fmt, attr, val) in eiattrs(self.bytes(info))? {
                if fmt != EIFMT_SVAL || val.len() < 8 || u32_at(val, 0)? != sym {
                    continue;
                }
                let v = u32_at(val, 4)?;
                match attr {
                    EIATTR_REGCOUNT => k.registers = v,
                    EIATTR_MIN_STACK_SIZE => k.min_stack = v,
                    EIATTR_FRAME_SIZE => k.frame_size = v,
                    _ => {}
                }
            }
        }
        if k.param_base == 0 && !k.params.is_empty() {
            return Err(Error::Cubin("kernel has params but no EIATTR_PARAM_CBANK"));
        }
        Ok(k)
    }
}

/// Splits an `.nv.info*` section into `(format, attribute, value bytes)` records.
pub fn eiattrs(sec: &[u8]) -> Result<Vec<(u8, u8, &[u8])>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 4 <= sec.len() {
        let (fmt, attr) = (sec[off], sec[off + 1]);
        match fmt {
            EIFMT_SVAL => {
                let sz = u16_at(sec, off + 2)? as usize;
                let val = sec.get(off + 4..off + 4 + sz).ok_or(Error::Cubin("truncated EIATTR"))?;
                out.push((fmt, attr, val));
                off += 4 + sz;
            }
            EIFMT_NVAL | EIFMT_BVAL | EIFMT_HVAL => {
                out.push((fmt, attr, &sec[off + 2..off + 4]));
                off += 4;
            }
            _ => return Err(Error::Cubin("unknown EIATTR format")),
        }
    }
    Ok(out)
}

/// A kernel argument for [`crate::gpu::Gpu::launch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arg {
    /// A GPU virtual address (pointer param).
    Ptr(u64),
    U32(u32),
    I32(i32),
    F32(f32),
    U64(u64),
}

impl Arg {
    fn bytes(&self) -> ([u8; 8], usize) {
        let mut b = [0u8; 8];
        match *self {
            Arg::Ptr(v) | Arg::U64(v) => {
                b.copy_from_slice(&v.to_le_bytes());
                (b, 8)
            }
            Arg::U32(v) => {
                b[..4].copy_from_slice(&v.to_le_bytes());
                (b, 4)
            }
            Arg::I32(v) => {
                b[..4].copy_from_slice(&v.to_le_bytes());
                (b, 4)
            }
            Arg::F32(v) => {
                b[..4].copy_from_slice(&v.to_le_bytes());
                (b, 4)
            }
        }
    }
}

/// Writes `args` into a constant-bank-0 image at the kernel's param offsets,
/// checking count and sizes against the cubin.
pub fn pack_params(k: &KernelInfo, args: &[Arg], cbuf0: &mut [u8]) -> Result<()> {
    if args.len() != k.params.len() {
        return Err(Error::Launch("argument count does not match the kernel"));
    }
    for (p, a) in k.params.iter().zip(args) {
        let (b, n) = a.bytes();
        if n != p.size as usize {
            return Err(Error::Launch("argument size does not match the kernel parameter"));
        }
        let at = k.param_base as usize + p.offset as usize;
        let dst = cbuf0.get_mut(at..at + n).ok_or(Error::Launch("constant buffer too small for params"))?;
        dst.copy_from_slice(&b[..n]);
    }
    Ok(())
}
