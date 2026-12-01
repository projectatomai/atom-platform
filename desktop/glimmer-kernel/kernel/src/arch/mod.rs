//! x86-64 basics: port I/O, CPUID, MSRs, control registers, GDT/TSS, IDT.

pub mod apic;
pub mod user;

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

pub fn cr2() -> u64 {
    let v: u64;
    unsafe { asm!("mov {}, cr2", out(reg) v) };
    v
}
pub fn cr3() -> u64 {
    let v: u64;
    unsafe { asm!("mov {}, cr3", out(reg) v) };
    v
}
pub unsafe fn set_cr3(v: u64) {
    unsafe { asm!("mov cr3, {}", in(reg) v) };
}

pub fn interrupts_on() {
    unsafe { asm!("sti", options(nomem, nostack)) }
}
pub fn interrupts_off() {
    unsafe { asm!("cli", options(nomem, nostack)) }
}
/// Interrupt-enabled flag, for save/restore around critical sections.
pub fn interrupts_enabled() -> bool {
    let f: u64;
    unsafe { asm!("pushfq; pop {}", out(reg) f, options(nomem)) };
    f & 0x200 != 0
}
/// Wait for the next interrupt.
pub fn wait() {
    unsafe { asm!("sti; hlt", options(nomem, nostack)) }
}
/// After a fatal error: keep this CPU still for a few seconds (the other
/// CPUs keep running, so the boot-log writer can save the log to disk),
/// then restart the machine. On Gojira a one-time boot entry then falls
/// back to the previous system. Uses the chipset reset, not firmware.
pub fn fatal_restart() -> ! {
    interrupts_off();
    let hz = crate::kapi::time::tsc_hz().max(1_000_000);
    let end = rdtsc() + 8 * hz;
    while rdtsc() < end {
        core::hint::spin_loop();
    }
    restart()
}

/// Restart now: PCI reset control (0xCF9), then the keyboard controller,
/// then a triple fault.
pub fn restart() -> ! {
    unsafe {
        interrupts_off();
        outb(0xcf9, 0x02);
        outb(0xcf9, 0x06); // full reset
        for _ in 0..1_000_000 {
            core::hint::spin_loop();
        }
        for _ in 0..10_000 {
            if inb(0x64) & 2 == 0 {
                break;
            }
        }
        outb(0x64, 0xfe);
        for _ in 0..1_000_000 {
            core::hint::spin_loop();
        }
        // Empty IDT + exception = triple fault.
        let d = Dtr { limit: 0, base: 0 };
        asm!("lidt [{}]", "int3", in(reg) &d);
    }
    halt_forever()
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
// Every CPU has its own GDT and TSS (the TSS holds that CPU's ring-0 stack
// and fault stack). Same layout everywhere.

pub const KERNEL_CS: u16 = 0x08;
pub const KERNEL_DS: u16 = 0x10;
/// Ring-3 selectors (RPL 3). Order fixed by SYSRET: data at 0x18, code at 0x20.
pub const USER_DS: u16 = 0x18 | 3;
pub const USER_CS: u16 = 0x20 | 3;
const TSS_SEL: u16 = 0x28;

#[repr(C, packed)]
pub struct Tss {
    _r0: u32,
    rsp: [u64; 3],
    _r1: u64,
    ist: [u64; 7],
    _r2: u64,
    _r3: u16,
    iomap: u16,
}

#[repr(C, align(16))]
pub struct CpuTables {
    gdt: [u64; 7],
    tss: Tss,
}

const fn tables() -> CpuTables {
    CpuTables {
        gdt: [0, 0x00af_9a00_0000_ffff, 0x00cf_9200_0000_ffff, 0x00cf_f200_0000_ffff, 0x00af_fa00_0000_ffff, 0, 0],
        tss: Tss { _r0: 0, rsp: [0; 3], _r1: 0, ist: [0; 7], _r2: 0, _r3: 0, iomap: 104 },
    }
}

static mut BOOT_TABLES: CpuTables = tables();
#[repr(C, align(16))]
struct Stack([u8; 16384]);
static mut FAULT_STACK: Stack = Stack([0; 16384]);

#[repr(C, packed)]
struct Dtr {
    limit: u16,
    base: u64,
}

/// Load `t` as this CPU's GDT and TSS. Clears GS base, so per-CPU setup
/// (`user::init`) must follow.
unsafe fn load_tables(t: &'static mut CpuTables, fault_top: u64) -> *mut u64 {
    unsafe {
        t.tss.ist[0] = fault_top;
        let base = addr_of!(t.tss) as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        t.gdt[5] = limit & 0xffff | (base & 0xff_ffff) << 16 | 0x89 << 40 | (limit >> 16 & 0xf) << 48 | (base >> 24 & 0xff) << 56;
        t.gdt[6] = base >> 32;
        let d = Dtr { limit: (7 * 8 - 1) as u16, base: t.gdt.as_ptr() as u64 };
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
            "mov {s:x}, 0x28",
            "ltr {s:x}",
            d = in(reg) &d, t = out(reg) _, s = out(reg) _,
        );
        core::ptr::addr_of_mut!(t.tss.rsp) as *mut u64
    }
}

/// The boot CPU's PAT (the loader made entry 1 write-combining); every
/// AP loads the same so `Cache::WriteCombining` means WC everywhere.
static BOOT_PAT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
const IA32_PAT: u32 = 0x277;

/// Drop every TLB entry on this CPU, global ones included.
pub fn flush_tlb_all() {
    unsafe {
        let cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        if cr4 & (1 << 7) != 0 {
            asm!("mov cr4, {}", in(reg) cr4 & !(1 << 7));
            asm!("mov cr4, {}", in(reg) cr4);
        } else {
            set_cr3(cr3());
        }
    }
}

/// Boot CPU: static tables (runs before the heap exists).
pub unsafe fn init_gdt() {
    unsafe {
        BOOT_PAT.store(rdmsr(IA32_PAT), core::sync::atomic::Ordering::Relaxed);
        let rsp0 = load_tables(&mut *core::ptr::addr_of_mut!(BOOT_TABLES), addr_of!(FAULT_STACK) as u64 + 16384);
        user::init(user::boot_cpu(rsp0));
    }
}

/// Application processor `index`: its own GDT, TSS, fault stack and
/// per-CPU block, then the SYSCALL/SSE setup.
pub unsafe fn init_ap(index: u32, apic_id: u32) {
    unsafe {
        wrmsr(IA32_PAT, BOOT_PAT.load(core::sync::atomic::Ordering::Relaxed));
        flush_tlb_all();
        let fault = crate::kapi::mem::alloc_frames(4, 4096).expect("no memory for a fault stack");
        let t = alloc::boxed::Box::leak(alloc::boxed::Box::new(tables()));
        let rsp0 = load_tables(t, crate::kapi::mem::phys_to_virt(fault) + 4 * 4096);
        user::init(user::new_cpu(index, apic_id, rsp0));
    }
}

/// Kernel stack used when an interrupt or exception arrives from ring 3.
pub fn set_kernel_stack(top: u64) {
    unsafe { user::this_cpu().tss_rsp0.write_unaligned(top) };
}

const _: () = assert!(TSS_SEL == 0x28);

// ---------------------------------------------------------------- IDT

global_asm!(include_str!(concat!(env!("OUT_DIR"), "/isr.s")));

global_asm!(
    ".section .text",
    "isr_common:",
    // From ring 3? Switch GS to the per-CPU block (frame CS is at rsp+24).
    "test qword ptr [rsp + 24], 3",
    "jz 1f",
    "swapgs",
    "1:",
    "push rax", "push rbx", "push rcx", "push rdx", "push rsi", "push rdi", "push rbp",
    "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
    "mov rdi, rsp",
    "mov rbp, rsp",
    "and rsp, -16",
    "cld",
    "call {h}",
    "mov rsp, rbp",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
    "pop rbp", "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rbx", "pop rax",
    "add rsp, 16",
    "test qword ptr [rsp + 8], 3",
    "jz 2f",
    "swapgs",
    "2:",
    "iretq",
    h = sym crate::kapi::irq::dispatch,
);

unsafe extern "C" {
    static isr_stubs: u8;
}

/// Saved state at interrupt entry.
#[repr(C)]
pub struct Frame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Gate {
    lo: u64,
    hi: u64,
}
static mut IDT: [Gate; 256] = [Gate { lo: 0, hi: 0 }; 256];

pub unsafe fn init_idt() {
    unsafe {
        let base = addr_of!(isr_stubs) as u64;
        for v in 0..256u64 {
            let h = base + v * 16;
            // Double fault (8), NMI (2) and machine check (18) use the fault stack.
            let ist = if v == 8 || v == 2 || v == 18 { 1 } else { 0 };
            IDT[v as usize] = Gate {
                lo: h & 0xffff | (KERNEL_CS as u64) << 16 | ist << 32 | 0x8e << 40 | (h >> 16 & 0xffff) << 48,
                hi: h >> 32,
            };
        }
        load_idt();
    }
}

/// Load the shared IDT on this CPU (application processors call this too).
pub unsafe fn load_idt() {
    unsafe {
        let d = Dtr { limit: (256 * 16 - 1) as u16, base: addr_of!(IDT) as u64 };
        asm!("lidt [{}]", in(reg) &d);
    }
}
