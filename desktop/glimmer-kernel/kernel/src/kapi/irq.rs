//! Interrupt vectors. Exceptions (0..31) are fatal for now; 32 is the
//! timer; 48..=239 are handed out to drivers; 255 is spurious.

use crate::arch::{self, apic, Frame};
use crate::kapi::sync::SpinLock;

pub type Handler = fn(ctx: usize);

const FIRST: usize = 48;
const LAST: usize = 239;

#[derive(Clone, Copy)]
struct Slot {
    handler: Option<Handler>,
    ctx: usize,
}

static TABLE: SpinLock<[Slot; 256]> = SpinLock::new([Slot { handler: None, ctx: 0 }; 256]);

/// Reserve a vector and attach `handler(ctx)` to it. Program the device to
/// raise it with `pci::Device::enable_msi` / `enable_msix`.
pub fn alloc_vector(handler: Handler, ctx: usize) -> Option<u8> {
    let mut t = TABLE.lock();
    for v in FIRST..=LAST {
        if t[v].handler.is_none() {
            t[v] = Slot { handler: Some(handler), ctx };
            return Some(v as u8);
        }
    }
    None
}

pub fn free_vector(v: u8) {
    TABLE.lock()[v as usize] = Slot { handler: None, ctx: 0 };
}

/// The APIC id interrupts are routed to (the boot CPU for now).
pub fn target_cpu() -> u32 {
    apic::id()
}

const NAMES: [&str; 32] = [
    "divide error", "debug", "NMI", "breakpoint", "overflow", "bound range", "invalid opcode", "no FPU",
    "double fault", "coprocessor overrun", "invalid TSS", "segment not present", "stack fault",
    "general protection", "page fault", "reserved", "x87 error", "alignment check", "machine check",
    "SIMD error", "virtualization", "control protection", "reserved", "reserved", "reserved", "reserved",
    "reserved", "reserved", "hypervisor injection", "VMM communication", "security", "reserved",
];

/// Called from the assembly entry stub for every vector.
pub extern "C" fn dispatch(f: &mut Frame) {
    let v = f.vector as usize;
    if v < 32 && f.cs & 3 == 3 {
        crate::proc::user_fault(f, NAMES[v]);
    }
    if v < 32 {
        unsafe { crate::kapi::serial::LOG_LOCK.force_unlock() };
        crate::log!(
            "FATAL {} (vector {}) error {:#x} at rip {:#x} cr2 {:#x} rsp {:#x}",
            NAMES[v], v, f.error, f.rip, arch::cr2(), f.rsp
        );
        crate::log!("restarting in 8 seconds");
        arch::fatal_restart();
    }
    if v == apic::SPURIOUS as usize {
        return;
    }
    let cpu = arch::user::this_cpu();
    cpu.irq_depth += 1;
    handle(v);
    cpu.irq_depth -= 1;
    // Rescheduling last, outside the handler count: the thread may resume
    // on another CPU.
    crate::sched::preempt();
}

/// True while an interrupt handler runs on this CPU.
pub fn in_interrupt() -> bool {
    let on = arch::interrupts_enabled();
    arch::interrupts_off();
    let d = arch::user::this_cpu().irq_depth;
    if on {
        arch::interrupts_on();
    }
    d != 0
}

fn handle(v: usize) {
    if v == apic::TIMER as usize {
        if arch::user::this_cpu().index == 0 {
            crate::kapi::time::tick();
            crate::kapi::work::on_tick();
        } else {
            crate::kapi::time::tick_backup();
        }
        crate::sched::on_tick(crate::kapi::time::ticks());
        apic::eoi();
        return;
    }
    // Copy the slot out so the handler can itself use the irq API.
    let slot = TABLE.lock()[v];
    if let Some(h) = slot.handler {
        h(slot.ctx);
    }
    apic::eoi();
}
