//! Bring up the other CPUs (application processors).
//!
//! The boot CPU copies a small real-mode trampoline below 1 MiB, gives it
//! temporary page tables (the kernel's upper half plus an identity map of
//! the first 2 MiB), and starts each AP listed in the ACPI MADT with
//! INIT / start-up IPIs. Each AP goes 16-bit -> 32-bit -> 64-bit, jumps into
//! the higher-half kernel, switches to the kernel's own page tables, loads
//! its own GDT and TSS (separate fault stack), the shared IDT, and turns on
//! its local APIC.
//!
//! Until the scheduler grows per-CPU run queues, APs do not take timer
//! interrupts or run scheduler threads. They wait (MONITOR/MWAIT where the
//! CPU has it) for work handed to them with `run_on(cpu, f, arg)`.

use crate::arch::{self, apic};
use crate::kapi::mem;
use crate::log;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub const MAX_CPUS: usize = 256;
const AP_STACK_PAGES: u64 = 16; // 64 KiB

// ------------------------------------------------------------ trampoline
//
// Data block at the end of the trampoline page (offsets from its start):
const D_GDTR: usize = 0xf00; // u16 limit, u32 base (32-bit lgdt)
const D_FAR32: usize = 0xf08; // u32 offset, u16 selector
const D_FAR64: usize = 0xf10; // u32 offset, u16 selector
const D_CR3: usize = 0xf18; // u32 (temporary PML4, below 4 GiB)
const D_EFER: usize = 0xf20; // u64
const D_STACK: usize = 0xf28; // u64 (higher-half stack top)
const D_ENTRY: usize = 0xf30; // u64 (higher-half entry)
const D_ARG: usize = 0xf38; // u64 (cpu index)
const D_GDT: usize = 0xf40; // 4 descriptors

global_asm!(
    ".section .text",
    ".global smp_tramp_start",
    ".global smp_tramp_pm",
    ".global smp_tramp_lm",
    ".global smp_tramp_end",
    ".code16",
    "smp_tramp_start:",
    "cli",
    "cld",
    "mov ax, cs",
    "mov ds, ax",
    "xor ebx, ebx",
    "mov bx, ax",
    "shl ebx, 4",            // ebx = physical base of this page
    ".byte 0x66",
    "lgdt [0xf00]",
    "mov eax, cr0",
    "or eax, 1",
    "mov cr0, eax",
    "jmp fword ptr [0xf08]",
    ".code32",
    "smp_tramp_pm:",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov eax, cr4",
    "or eax, 0x20",          // PAE
    "mov cr4, eax",
    "mov eax, [ebx + 0xf18]",
    "mov cr3, eax",
    "mov ecx, 0xc0000080",   // EFER: copy the boot CPU's (LME, NXE)
    "mov eax, [ebx + 0xf20]",
    "mov edx, [ebx + 0xf24]",
    "wrmsr",
    "mov eax, cr0",
    "or eax, 0x80000001",
    "mov cr0, eax",
    "jmp fword ptr [ebx + 0xf10]",
    ".code64",
    "smp_tramp_lm:",
    "mov rsp, [rbx + 0xf28]",
    "mov rdi, [rbx + 0xf38]",
    "mov rax, [rbx + 0xf30]",
    "xor ebp, ebp",
    "jmp rax",
    "smp_tramp_end:",
);

unsafe extern "C" {
    static smp_tramp_start: u8;
    static smp_tramp_pm: u8;
    static smp_tramp_lm: u8;
    static smp_tramp_end: u8;
}

// ------------------------------------------------------------ per-CPU state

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

#[repr(C, packed)]
struct Dtr {
    limit: u16,
    base: u64,
}

/// Each AP's own GDT (same layout as the boot CPU's) and TSS.
#[repr(C, align(16))]
struct CpuTables {
    gdt: [u64; 5],
    tss: Tss,
}

pub struct Cpu {
    pub apic_id: u32,
    pub online: bool,
}

type Work = (fn(usize), usize);

struct Slot {
    work: AtomicU64, // pointer to a boxed Work, or 0
    done: AtomicU64,
}

static ONLINE: AtomicUsize = AtomicUsize::new(1);
static STARTED: AtomicU32 = AtomicU32::new(0);
static KERNEL_CR3: AtomicU64 = AtomicU64::new(0);
static KERNEL_CR0: AtomicU64 = AtomicU64::new(0);
static KERNEL_CR4: AtomicU64 = AtomicU64::new(0);
static MWAIT: AtomicU32 = AtomicU32::new(0);
static mut APIC_IDS: [u32; MAX_CPUS] = [0; MAX_CPUS];
static mut NCPU: usize = 1;
static mut SLOTS: Option<Vec<Slot>> = None;

fn slots() -> &'static [Slot] {
    unsafe { (*core::ptr::addr_of!(SLOTS)).as_deref().unwrap_or(&[]) }
}

fn cr0() -> u64 {
    let v;
    unsafe { asm!("mov {}, cr0", out(reg) v) };
    v
}
fn cr4() -> u64 {
    let v;
    unsafe { asm!("mov {}, cr4", out(reg) v) };
    v
}

/// Number of CPUs running kernel code (boot CPU included).
pub fn online() -> usize {
    ONLINE.load(Ordering::Acquire)
}

/// Number of CPUs the firmware listed.
pub fn count() -> usize {
    unsafe { NCPU }
}

// ------------------------------------------------------------ AP side

extern "C" fn ap_entry(index: usize) -> ! {
    unsafe {
        // Leave the temporary tables for the kernel's own.
        arch::set_cr3(KERNEL_CR3.load(Ordering::Relaxed));
        asm!("mov cr4, {}", in(reg) KERNEL_CR4.load(Ordering::Relaxed));
        asm!("mov cr0, {}", in(reg) KERNEL_CR0.load(Ordering::Relaxed));
        load_tables(index);
        arch::load_idt();
        apic::init();
    }
    STARTED.fetch_add(1, Ordering::AcqRel);
    ONLINE.fetch_add(1, Ordering::AcqRel);
    ap_loop(index)
}

/// Build and load this AP's GDT and TSS (with its own fault stack).
unsafe fn load_tables(index: usize) {
    let fault = mem::alloc_frames(4, 4096).expect("smp: no memory for fault stack");
    let t = Box::leak(Box::new(CpuTables {
        gdt: [0, 0x00af_9a00_0000_ffff, 0x00cf_9200_0000_ffff, 0, 0],
        tss: Tss { _r0: 0, rsp: [0; 3], _r1: 0, ist: [0; 7], _r2: 0, _r3: 0, iomap: 104 },
    }));
    t.tss.ist[0] = mem::phys_to_virt(fault) + 4 * 4096;
    let base = core::ptr::addr_of!(t.tss) as u64;
    let limit = (core::mem::size_of::<Tss>() - 1) as u64;
    t.gdt[3] = limit & 0xffff | (base & 0xff_ffff) << 16 | 0x89 << 40 | (limit >> 16 & 0xf) << 48 | (base >> 24 & 0xff) << 56;
    t.gdt[4] = base >> 32;
    let d = Dtr { limit: (5 * 8 - 1) as u16, base: t.gdt.as_ptr() as u64 };
    unsafe {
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
    let _ = index;
}

fn ap_loop(index: usize) -> ! {
    let slot = &slots()[index];
    let mwait = MWAIT.load(Ordering::Relaxed) != 0;
    loop {
        let w = slot.work.swap(0, Ordering::AcqRel);
        if w != 0 {
            let job = unsafe { Box::from_raw(w as *mut Work) };
            (job.0)(job.1);
            slot.done.fetch_add(1, Ordering::AcqRel);
            continue;
        }
        if mwait {
            unsafe {
                asm!("monitor", in("rax") &slot.work as *const _ as u64, in("ecx") 0, in("edx") 0);
                if slot.work.load(Ordering::Acquire) == 0 {
                    asm!("mwait", in("eax") 0, in("ecx") 0);
                }
            }
        } else {
            core::hint::spin_loop();
        }
    }
}

/// Run `f(arg)` on CPU `index` (1..count()). Returns false if that CPU is
/// not online or still busy with earlier work.
pub fn run_on(index: usize, f: fn(usize), arg: usize) -> bool {
    let Some(slot) = slots().get(index) else { return false };
    if index == 0 || index >= online() {
        return false;
    }
    let p = Box::into_raw(Box::new((f, arg))) as u64;
    if slot.work.compare_exchange(0, p, Ordering::AcqRel, Ordering::Acquire).is_err() {
        drop(unsafe { Box::from_raw(p as *mut Work) });
        return false;
    }
    true
}

/// Jobs completed so far on CPU `index`.
pub fn completed(index: usize) -> u64 {
    slots().get(index).map(|s| s.done.load(Ordering::Acquire)).unwrap_or(0)
}

// ------------------------------------------------------------ boot CPU side

/// Start every AP. Returns a status line.
pub fn init(rsdp: u64) -> String {
    let mut ids = [0u32; 256];
    let n = crate::acpi::cpus(rsdp, &mut ids);
    let me = apic::id();
    unsafe {
        NCPU = n.max(1);
        let mut order = Vec::new();
        order.push(me);
        order.extend(ids[..n].iter().copied().filter(|&i| i != me));
        for (i, id) in order.iter().enumerate().take(MAX_CPUS) {
            APIC_IDS[i] = *id;
        }
        NCPU = order.len();
        SLOTS = Some((0..NCPU).map(|_| Slot { work: AtomicU64::new(0), done: AtomicU64::new(0) }).collect());
    }
    if count() <= 1 {
        return String::from("CPUs: 1");
    }
    MWAIT.store((arch::cpuid(1, 0)[2] >> 3 & 1) as u32, Ordering::Relaxed);
    KERNEL_CR3.store(arch::cr3(), Ordering::Relaxed);
    KERNEL_CR0.store(cr0(), Ordering::Relaxed);
    KERNEL_CR4.store(cr4(), Ordering::Relaxed);

    // Trampoline page and its temporary page tables, all below 1 MiB.
    let (Some(tp), Some(pml4), Some(pdpt), Some(pd)) =
        (mem::alloc_low_page(), mem::alloc_low_page(), mem::alloc_low_page(), mem::alloc_low_page())
    else {
        log!("smp: no memory below 1 MiB for the start-up trampoline");
        return format!("CPUs: 1 of {} (no low memory)", count());
    };
    let v = |p: u64| mem::phys_to_virt(p) as *mut u8;
    unsafe {
        let start = core::ptr::addr_of!(smp_tramp_start) as u64;
        let len = core::ptr::addr_of!(smp_tramp_end) as u64 - start;
        assert!(len < D_GDTR as u64, "smp trampoline too large");
        let t = v(tp);
        core::ptr::write_bytes(t, 0, 4096);
        core::ptr::copy_nonoverlapping(start as *const u8, t, len as usize);
        let put = |off: usize, val: u64, bytes: usize| {
            core::ptr::copy_nonoverlapping(val.to_le_bytes().as_ptr(), t.add(off), bytes)
        };
        // Temporary GDT: null, 32-bit code, data, 64-bit code.
        let gdt = [0u64, 0x00cf_9a00_0000_ffff, 0x00cf_9200_0000_ffff, 0x00af_9a00_0000_ffff];
        for (i, g) in gdt.iter().enumerate() {
            put(D_GDT + i * 8, *g, 8);
        }
        put(D_GDTR, 4 * 8 - 1, 2);
        put(D_GDTR + 2, tp + D_GDT as u64, 4);
        put(D_FAR32, tp + (core::ptr::addr_of!(smp_tramp_pm) as u64 - start), 4);
        put(D_FAR32 + 4, 0x08, 2);
        put(D_FAR64, tp + (core::ptr::addr_of!(smp_tramp_lm) as u64 - start), 4);
        put(D_FAR64 + 4, 0x18, 2);
        put(D_CR3, pml4, 4);
        put(D_EFER, arch::rdmsr(0xc000_0080), 8);
        put(D_ENTRY, ap_entry as *const () as u64, 8);

        // PML4: the kernel's upper half, plus identity for the first 2 MiB.
        for p in [pml4, pdpt, pd] {
            core::ptr::write_bytes(v(p), 0, 4096);
        }
        let kernel_pml4 = mem::phys_to_virt(arch::cr3() & 0x000f_ffff_ffff_f000) as *const u64;
        let new = v(pml4) as *mut u64;
        for i in 256..512 {
            *new.add(i) = *kernel_pml4.add(i);
        }
        *new = pdpt | 3;
        *(v(pdpt) as *mut u64) = pd | 3;
        *(v(pd) as *mut u64) = 0x83; // 2 MiB page at 0, present + writable
    }

    let t = v(tp);
    for i in 1..count() {
        let id = unsafe { APIC_IDS[i] };
        let stack = mem::alloc_frames(AP_STACK_PAGES, 4096).expect("smp: no memory for AP stack");
        unsafe {
            core::ptr::copy_nonoverlapping((mem::phys_to_virt(stack) + AP_STACK_PAGES * 4096).to_le_bytes().as_ptr(), t.add(D_STACK), 8);
            core::ptr::copy_nonoverlapping((i as u64).to_le_bytes().as_ptr(), t.add(D_ARG), 8);
        }
        let before = STARTED.load(Ordering::Acquire);
        // INIT, then start-up IPI twice (Intel's MP start-up sequence).
        apic::send_ipi(id, 0, 5);
        crate::kapi::time::sleep_us(10_000);
        let page = (tp >> 12) as u8;
        apic::send_ipi(id, page, 6);
        let mut up = wait_started(before, 1);
        if !up {
            apic::send_ipi(id, page, 6);
            up = wait_started(before, 100);
        }
        if up {
            log!("smp: CPU {} (APIC id {}) online", i, id);
        } else {
            log!("smp: CPU {} (APIC id {}) did not start", i, id);
            mem::free_frames(stack, AP_STACK_PAGES);
        }
    }
    log!("smp: {} of {} CPUs online", online(), count());
    format!("CPUs: {} online", online())
}

fn wait_started(before: u32, ms: u64) -> bool {
    let end = crate::kapi::time::now_ns() + ms * 1_000_000;
    while crate::kapi::time::now_ns() < end {
        if STARTED.load(Ordering::Acquire) > before {
            return true;
        }
        core::hint::spin_loop();
    }
    STARTED.load(Ordering::Acquire) > before
}

/// Prove the APs run kernel code in parallel: each one sums a range and
/// bumps a shared counter.
pub fn self_test() -> bool {
    static HITS: AtomicU64 = AtomicU64::new(0);
    static SUM: AtomicU64 = AtomicU64::new(0);
    fn job(arg: usize) {
        let mut s = 0u64;
        for k in 0..100_000u64 {
            s = s.wrapping_add(k ^ arg as u64);
        }
        SUM.fetch_add(s, Ordering::AcqRel);
        HITS.fetch_add(1, Ordering::AcqRel);
    }
    let n = online();
    let mut sent = 0;
    for i in 1..n {
        if run_on(i, job, i) {
            sent += 1;
        }
    }
    let ok = crate::drivers::hal::wait_until(2000, || HITS.load(Ordering::Acquire) >= sent);
    let mut expect = 0u64;
    for i in 1..n {
        let mut s = 0u64;
        for k in 0..100_000u64 {
            s = s.wrapping_add(k ^ i as u64);
        }
        expect = expect.wrapping_add(s);
    }
    let good = ok && SUM.load(Ordering::Acquire) == expect;
    log!("smp: self-test: {} of {} CPUs ran work, checksum {}", HITS.load(Ordering::Acquire), sent, if good { "ok" } else { "WRONG" });
    good
}

pub fn cpu_list() -> Vec<Cpu> {
    (0..count()).map(|i| Cpu { apic_id: unsafe { APIC_IDS[i] }, online: i < online() }).collect()
}
