//! x86-64 basics: port I/O, CPUID, MSRs, our own GDT/TSS/IDT and page tables.

use core::arch::{asm, global_asm};
use core::ptr::addr_of;

pub unsafe fn outb(port: u16, v: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nostack, preserves_flags)) }
}
pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    unsafe { asm!("in al, dx", out("al") v, in("dx") port, options(nostack, preserves_flags)) }
    v
}
pub unsafe fn outl(port: u16, v: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") v, options(nostack, preserves_flags)) }
}
pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    unsafe { asm!("in eax, dx", out("eax") v, in("dx") port, options(nostack, preserves_flags)) }
    v
}

pub fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    let r = core::arch::x86_64::__cpuid_count(leaf, sub);
    [r.eax, r.ebx, r.ecx, r.edx]
}

pub unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nostack)) }
    (hi as u64) << 32 | lo as u64
}
pub unsafe fn wrmsr(msr: u32, v: u64) {
    unsafe { asm!("wrmsr", in("ecx") msr, in("eax") v as u32, in("edx") (v >> 32) as u32, options(nostack)) }
}

pub fn rdtsc() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn halt_forever() -> ! {
    loop {
        unsafe { asm!("cli; hlt", options(nomem, nostack)) }
    }
}

/// CPU brand string, e.g. "AMD Ryzen 9 7950X".
pub fn brand(buf: &mut [u8; 48]) -> &str {
    if cpuid(0x8000_0000, 0)[0] < 0x8000_0004 {
        return "x86-64";
    }
    for i in 0..3 {
        let r = cpuid(0x8000_0002 + i, 0);
        for (j, w) in r.iter().enumerate() {
            buf[(i as usize) * 16 + j * 4..][..4].copy_from_slice(&w.to_le_bytes());
        }
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(48);
    core::str::from_utf8(&buf[..end]).unwrap_or("x86-64").trim()
}

// ---------------------------------------------------------------- GDT + TSS

#[repr(C, packed)]
struct Tss {
    _r0: u32,
    rsp: [u64; 3],
    _r1: u64,
    ist: [u64; 7],
    _r2: u64,
    _r3: u16,
    iomap: u16,
}

static mut TSS: Tss = Tss { _r0: 0, rsp: [0; 3], _r1: 0, ist: [0; 7], _r2: 0, _r3: 0, iomap: 104 };
static mut GDT: [u64; 5] = [0, 0x00af_9a00_0000_ffff, 0x00cf_9200_0000_ffff, 0, 0];
#[repr(C, align(16))]
struct Stack([u8; 16384]);
static mut FAULT_STACK: Stack = Stack([0; 16384]);

#[repr(C, packed)]
struct Dtr {
    limit: u16,
    base: u64,
}

pub unsafe fn init_gdt() {
    unsafe {
        let ist0 = addr_of!(FAULT_STACK) as u64 + 16384;
        TSS.ist[0] = ist0;
        let base = addr_of!(TSS) as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        GDT[3] = limit & 0xffff
            | (base & 0xff_ffff) << 16
            | 0x89 << 40
            | (limit >> 16 & 0xf) << 48
            | (base >> 24 & 0xff) << 56;
        GDT[4] = base >> 32;
        let d = Dtr { limit: (5 * 8 - 1) as u16, base: addr_of!(GDT) as u64 };
        asm!(
            "lgdt [{d}]",
            "push 0x08",
            "lea {t}, [rip + 2f]",
            "push {t}",
            "retfq",
            "2:",
            "mov {s:x}, 0x10",
            "mov ds, {s:x}", "mov es, {s:x}", "mov ss, {s:x}",
            "xor {s:e}, {s:e}",
            "mov fs, {s:x}", "mov gs, {s:x}",
            "mov {s:x}, 0x18",
            "ltr {s:x}",
            d = in(reg) &d, t = out(reg) _, s = out(reg) _,
        );
    }
}

// ---------------------------------------------------------------- IDT

#[repr(C)]
#[derive(Clone, Copy)]
struct Gate {
    lo: u64,
    hi: u64,
}
static mut IDT: [Gate; 256] = [Gate { lo: 0, hi: 0 }; 256];

#[repr(C)]
pub struct Frame {
    pub regs: [u64; 15], // r15..rax as pushed
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

global_asm!(
    "isr_common:",
    "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
    "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
    "mov rdi, rsp",
    "cld",
    "call {h}",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "iretq",
    h = sym crate::trap,
);

// Exceptions 0..31; those with an error code are marked 1.
global_asm!(
    ".macro ISR n, err",
    ".global isr\\n",
    "isr\\n:",
    ".if \\err == 0",
    "push 0",
    ".endif",
    "push \\n",
    "jmp isr_common",
    ".endm",
    "ISR 0,0", "ISR 1,0", "ISR 2,0", "ISR 3,0", "ISR 4,0", "ISR 5,0", "ISR 6,0", "ISR 7,0",
    "ISR 8,1", "ISR 9,0", "ISR 10,1", "ISR 11,1", "ISR 12,1", "ISR 13,1", "ISR 14,1", "ISR 15,0",
    "ISR 16,0", "ISR 17,1", "ISR 18,0", "ISR 19,0", "ISR 20,0", "ISR 21,1", "ISR 22,0", "ISR 23,0",
    "ISR 24,0", "ISR 25,0", "ISR 26,0", "ISR 27,0", "ISR 28,0", "ISR 29,1", "ISR 30,1", "ISR 31,0",
    "ISR 32,0", "ISR 255,0",
    ".section .rdata",
    ".balign 8",
    ".global isr_table",
    "isr_table:",
    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32",
    ".quad isr\\n",
    ".endr",
    ".quad isr255",
    ".text",
);

unsafe extern "C" {
    static isr_table: [u64; 34];
}

fn set_gate(v: usize, handler: u64, ist: u64) {
    unsafe {
        IDT[v] = Gate {
            lo: handler & 0xffff | 0x08 << 16 | ist << 32 | 0x8e << 40 | (handler >> 16 & 0xffff) << 48,
            hi: handler >> 32,
        };
    }
}

pub unsafe fn init_idt() {
    unsafe {
        for v in 0..33 {
            // Double fault (8) and machine check (18) run on their own stack.
            let ist = if v == 8 || v == 18 { 1 } else { 0 };
            set_gate(v, isr_table[v], ist);
        }
        set_gate(255, isr_table[33], 0);
        let d = Dtr { limit: (256 * 16 - 1) as u16, base: addr_of!(IDT) as u64 };
        asm!("lidt [{}]", in(reg) &d);
    }
}

// ---------------------------------------------------------------- paging

const P: u64 = 1;
const W: u64 = 2;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
const PS: u64 = 1 << 7;

#[derive(Clone, Copy, PartialEq)]
pub enum Cache {
    WriteBack,
    WriteCombining,
    Uncached,
}

impl Cache {
    fn bits(self) -> u64 {
        match self {
            Cache::WriteBack => 0,
            Cache::WriteCombining => PWT, // PAT entry 1, reprogrammed to WC below
            Cache::Uncached => PWT | PCD,
        }
    }
}

/// Identity-mapped page tables built from a pool of pages the loader set aside.
pub struct Paging {
    pml4: *mut u64,
    pool: *mut u8,
    pool_pages: usize,
    used: usize,
}

impl Paging {
    pub unsafe fn new(pool: *mut u8, pool_pages: usize) -> Paging {
        let mut p = Paging { pml4: core::ptr::null_mut(), pool, pool_pages, used: 0 };
        p.pml4 = p.table();
        p
    }

    fn table(&mut self) -> *mut u64 {
        assert!(self.used < self.pool_pages, "page-table pool exhausted");
        let t = unsafe { self.pool.add(self.used * 4096) } as *mut u64;
        self.used += 1;
        unsafe { core::ptr::write_bytes(t, 0, 512) };
        t
    }

    fn next(&mut self, t: *mut u64, i: usize) -> *mut u64 {
        unsafe {
            let e = *t.add(i);
            if e & P != 0 {
                assert!(e & PS == 0, "huge page in the way");
                return (e & 0x000f_ffff_ffff_f000) as *mut u64;
            }
            let n = self.table();
            *t.add(i) = n as u64 | P | W;
            n
        }
    }

    /// Map [phys, phys+len) to itself with 2 MiB pages. Later calls override.
    pub fn map(&mut self, phys: u64, len: u64, cache: Cache) {
        let start = phys & !0x1f_ffff;
        let end = (phys + len + 0x1f_ffff) & !0x1f_ffff;
        let mut a = start;
        while a < end {
            let pdpt = self.next(self.pml4, (a >> 39 & 511) as usize);
            let pd = self.next(pdpt, (a >> 30 & 511) as usize);
            unsafe { *pd.add((a >> 21 & 511) as usize) = a | P | W | PS | cache.bits() };
            a += 0x20_0000;
        }
    }

    pub fn tables_used(&self) -> usize {
        self.used
    }

    pub unsafe fn activate(&self) {
        unsafe {
            // PAT: entry 1 becomes write-combining (for the framebuffer).
            let pat = rdmsr(0x277);
            wrmsr(0x277, (pat & !(0xff << 8)) | (0x01 << 8));
            asm!("mov cr3, {}", in(reg) self.pml4 as u64);
        }
    }
}

/// After activation, extra MMIO (e.g. a GPU BAR) is mapped by editing the live
/// tables and flushing the TLB.
pub unsafe fn flush_tlb() {
    unsafe {
        asm!("mov {t}, cr3", "mov cr3, {t}", t = out(reg) _);
    }
}

