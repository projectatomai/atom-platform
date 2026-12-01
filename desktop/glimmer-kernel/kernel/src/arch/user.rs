//! Ring 3 support: SSE state, SYSCALL/SYSRET entry, entering user mode.

use super::{cpuid, rdmsr, wrmsr, KERNEL_CS, USER_CS, USER_DS};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

const EFER: u32 = 0xc000_0080;
const STAR: u32 = 0xc000_0081;
const LSTAR: u32 = 0xc000_0082;
const FMASK: u32 = 0xc000_0084;
pub const FS_BASE: u32 = 0xc000_0100;
const GS_BASE: u32 = 0xc000_0101;
const KERNEL_GS_BASE: u32 = 0xc000_0102;

/// Per-CPU block reached through GS while in the kernel. The first two
/// fields are used by the SYSCALL stub at fixed offsets.
#[repr(C)]
pub struct PerCpu {
    /// Top of the current thread's kernel stack (SYSCALL switches to it).
    pub kstack_top: u64,
    /// Scratch for the user rsp during SYSCALL entry.
    pub user_rsp: u64,
    /// This block's own address (gs:[16]).
    this: *mut PerCpu,
    /// Thread running on this CPU (gs:[24]); owned by the scheduler.
    pub current: u64,
    /// This CPU's idle thread.
    pub idle: u64,
    /// Thread switched away from, until the switch completes.
    pub prev: u64,
    /// The scheduler should run at the next opportunity.
    pub need_resched: AtomicBool,
    /// 0 for the boot CPU, then in start order.
    pub index: u32,
    pub apic_id: u32,
    /// This CPU's TSS rsp0 slot.
    pub tss_rsp0: *mut u64,
    /// Interrupt handlers running on this CPU (nesting depth).
    pub irq_depth: u32,
}

pub const MAX_CPUS: usize = 256;
static mut BOOT_CPU: PerCpu = PerCpu {
    kstack_top: 0,
    user_rsp: 0,
    this: core::ptr::null_mut(),
    current: 0,
    idle: 0,
    prev: 0,
    need_resched: AtomicBool::new(false),
    index: 0,
    apic_id: 0,
    tss_rsp0: core::ptr::null_mut(),
    irq_depth: 0,
};
static CPUS: [AtomicPtr<PerCpu>; MAX_CPUS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
static NCPUS: AtomicUsize = AtomicUsize::new(0);

pub(super) unsafe fn boot_cpu(rsp0: *mut u64) -> &'static mut PerCpu {
    unsafe {
        let c = &mut *core::ptr::addr_of_mut!(BOOT_CPU);
        c.tss_rsp0 = rsp0;
        c
    }
}

pub(super) fn new_cpu(index: u32, apic_id: u32, rsp0: *mut u64) -> &'static mut PerCpu {
    alloc::boxed::Box::leak(alloc::boxed::Box::new(PerCpu {
        kstack_top: 0,
        user_rsp: 0,
        this: core::ptr::null_mut(),
        current: 0,
        idle: 0,
        prev: 0,
        need_resched: AtomicBool::new(false),
        index,
        apic_id,
        tss_rsp0: rsp0,
        irq_depth: 0,
    }))
}

/// The calling CPU's block. Interrupts should be off (or the caller must
/// not care which CPU it reads) since a thread can move between CPUs.
#[inline(always)]
pub fn this_cpu() -> &'static mut PerCpu {
    let p: *mut PerCpu;
    unsafe { asm!("mov {}, gs:[16]", out(reg) p, options(nostack, readonly, preserves_flags)) };
    unsafe { &mut *p }
}

/// Thread id running on this CPU (one instruction, so safe with
/// interrupts on).
#[inline(always)]
pub fn current_thread() -> u64 {
    let v: u64;
    unsafe { asm!("mov {}, gs:[24]", out(reg) v, options(nostack, readonly, preserves_flags)) };
    v
}

/// Per-CPU block of CPU `index`, once that CPU has started.
pub fn cpu(index: usize) -> Option<&'static PerCpu> {
    let p = CPUS.get(index)?.load(Ordering::Acquire);
    if p.is_null() { None } else { Some(unsafe { &*p }) }
}

/// CPUs that have set up their per-CPU block.
pub fn cpu_count() -> usize {
    NCPUS.load(Ordering::Acquire)
}

/// Saved user registers at SYSCALL entry (pushed by the entry stub).
#[repr(C)]
pub struct SyscallFrame {
    pub r9: u64,
    pub r8: u64,
    pub r10: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rax: u64,
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub r11: u64, // user rflags
    pub rcx: u64, // user rip
    pub rsp: u64, // user rsp
}

global_asm!(
    ".section .text",
    ".global syscall_entry",
    "syscall_entry:",
    "swapgs",
    "mov gs:[8], rsp",
    "mov rsp, gs:[0]",
    "push qword ptr gs:[8]",
    "push rcx", "push r11",
    "push rbx", "push rbp", "push r12", "push r13", "push r14", "push r15",
    "push rax", "push rdi", "push rsi", "push rdx", "push r10", "push r8", "push r9",
    "mov rdi, rsp",
    "sti",
    "call {h}",
    "cli",
    "pop r9", "pop r8", "pop r10", "pop rdx", "pop rsi", "pop rdi", "pop rax",
    "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
    "pop r11", "pop rcx",
    "pop rsp",
    "swapgs",
    "sysretq",
    h = sym crate::proc::syscall,
);

unsafe extern "C" {
    fn syscall_entry();
}

/// Turn on SSE for user code (the kernel itself never uses it), NX pages,
/// and the SYSCALL instruction, and point GS at this CPU's block. Per CPU.
pub(super) unsafe fn init(cpu: &'static mut PerCpu) {
    unsafe {
        // CR0: MP on, EM off, TS off. CR4: OSFXSR, OSXMMEXCPT; no OSXSAVE,
        // so user code sees no AVX and FXSAVE covers its whole state.
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0);
        cr0 = (cr0 | 2) & !(1 << 2) & !(1 << 3);
        asm!("mov cr0, {}", in(reg) cr0);
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4);
        cr4 = (cr4 | (1 << 9) | (1 << 10)) & !(1 << 18);
        asm!("mov cr4, {}", in(reg) cr4);
        asm!("fninit");

        let nx = cpuid(0x8000_0001, 0)[3] & (1 << 20) != 0;
        wrmsr(EFER, rdmsr(EFER) | 1 | if nx { 1 << 11 } else { 0 });
        // SYSRET loads CS = base+16, SS = base+8 from STAR[63:48].
        wrmsr(STAR, ((USER_DS as u64 - 3 - 8) << 48) | ((KERNEL_CS as u64) << 32));
        wrmsr(LSTAR, syscall_entry as *const () as u64);
        wrmsr(FMASK, 0x200 | 0x400 | 0x100); // IF, DF, TF cleared on entry
        // In the kernel GS points at the per-CPU block; user GS starts at 0.
        // Every entry from ring 3 and every return to it does SWAPGS.
        cpu.this = cpu as *mut PerCpu;
        wrmsr(GS_BASE, cpu as *mut PerCpu as u64);
        wrmsr(KERNEL_GS_BASE, 0);
        let i = cpu.index as usize;
        CPUS[i].store(cpu as *mut PerCpu, Ordering::Release);
        NCPUS.fetch_max(i + 1, Ordering::AcqRel);
    }
}

pub fn nx_enabled() -> bool {
    unsafe { rdmsr(EFER) & (1 << 11) != 0 }
}

/// Called on every context switch to a thread.
pub fn switch_to(kstack_top: u64, fs_base: u64) {
    unsafe {
        this_cpu().kstack_top = kstack_top;
        super::set_kernel_stack(kstack_top);
        wrmsr(FS_BASE, fs_base);
    }
}

/// 512-byte FXSAVE area.
#[repr(C, align(16))]
pub struct FpuState(pub [u8; 512]);

impl FpuState {
    pub fn new() -> FpuState {
        let mut f = FpuState([0; 512]);
        f.0[0..2].copy_from_slice(&0x037fu16.to_le_bytes()); // FCW
        f.0[24..28].copy_from_slice(&0x1f80u32.to_le_bytes()); // MXCSR
        f
    }
    pub fn save(&mut self) {
        unsafe { asm!("fxsave64 [{}]", in(reg) self.0.as_mut_ptr()) };
    }
    pub fn restore(&self) {
        unsafe { asm!("fxrstor64 [{}]", in(reg) self.0.as_ptr()) };
    }
}

/// Drop to ring 3 at `rip` with stack `rsp`. Never returns; the thread comes
/// back into the kernel only through SYSCALL or interrupts.
pub unsafe fn enter(rip: u64, rsp: u64) -> ! {
    unsafe {
        asm!(
            "cli",
            "swapgs",
            "push {ss}", "push {rsp}", "push 0x202", "push {cs}", "push {rip}",
            "xor eax, eax", "xor ebx, ebx", "xor ecx, ecx", "xor edx, edx",
            "xor esi, esi", "xor edi, edi", "xor ebp, ebp",
            "xor r8d, r8d", "xor r9d, r9d", "xor r10d, r10d", "xor r11d, r11d",
            "xor r12d, r12d", "xor r13d, r13d", "xor r14d, r14d", "xor r15d, r15d",
            "iretq",
            ss = in(reg) USER_DS as u64, rsp = in(reg) rsp, cs = in(reg) USER_CS as u64, rip = in(reg) rip,
            options(noreturn)
        )
    }
}

/// Return to ring 3 with a full register set (a new thread from clone).
pub unsafe fn enter_with(r: &SyscallFrame) -> ! {
    unsafe {
        asm!(
            "cli",
            "swapgs",
            "push {ss}", "push qword ptr [rdi + 120]", "push 0x202", "push {cs}", "push qword ptr [rdi + 112]",
            "mov r9, [rdi + 0]", "mov r8, [rdi + 8]", "mov r10, [rdi + 16]", "mov rdx, [rdi + 24]",
            "mov rsi, [rdi + 32]", "mov rax, [rdi + 48]", "mov r15, [rdi + 56]", "mov r14, [rdi + 64]",
            "mov r13, [rdi + 72]", "mov r12, [rdi + 80]", "mov rbp, [rdi + 88]", "mov rbx, [rdi + 96]",
            "mov r11, [rdi + 104]", "mov rcx, [rdi + 112]",
            "mov rdi, [rdi + 40]",
            "iretq",
            ss = const USER_DS as u64, cs = const USER_CS as u64,
            in("rdi") r as *const SyscallFrame,
            options(noreturn)
        )
    }
}
