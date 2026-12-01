//! Local APIC (xAPIC or x2APIC): interrupt acknowledge, timer, IPIs.

use super::{cpuid, rdmsr, wrmsr};
use crate::kapi::mem::phys_to_virt;

const BASE_MSR: u32 = 0x1b;
static mut X2: bool = false;
static mut MMIO: u64 = 0;

pub const SPURIOUS: u8 = 0xff;
pub const TIMER: u8 = 0x20;

const ID: u32 = 0x20;
const EOI: u32 = 0xb0;
const SVR: u32 = 0xf0;
const ICR_LO: u32 = 0x300;
const ICR_HI: u32 = 0x310;
const LVT_TIMER: u32 = 0x320;
const LVT_LINT0: u32 = 0x350;
const LVT_LINT1: u32 = 0x360;
const LVT_ERROR: u32 = 0x370;
const TIMER_INIT: u32 = 0x380;
const TIMER_CUR: u32 = 0x390;
const TIMER_DIV: u32 = 0x3e0;

fn read(reg: u32) -> u32 {
    unsafe {
        if X2 {
            rdmsr(0x800 + (reg >> 4)) as u32
        } else {
            core::ptr::read_volatile((MMIO + reg as u64) as *const u32)
        }
    }
}
fn write(reg: u32, v: u32) {
    unsafe {
        if X2 {
            wrmsr(0x800 + (reg >> 4), v as u64)
        } else {
            core::ptr::write_volatile((MMIO + reg as u64) as *mut u32, v)
        }
    }
}

/// Mask the legacy 8259 PICs and enable this CPU's local APIC.
pub unsafe fn init() {
    unsafe {
        super::outb(0x21, 0xff);
        super::outb(0xa1, 0xff);
        let base = rdmsr(BASE_MSR);
        // Use x2APIC when the firmware already turned it on or the CPU has it.
        let has_x2 = cpuid(1, 0)[2] & (1 << 21) != 0;
        if has_x2 {
            wrmsr(BASE_MSR, base | (1 << 11) | (1 << 10));
            X2 = true;
        } else {
            wrmsr(BASE_MSR, base | (1 << 11));
            MMIO = phys_to_virt(base & 0xf_ffff_f000);
        }
        write(SVR, 0x100 | SPURIOUS as u32);
        write(LVT_LINT0, 1 << 16);
        write(LVT_LINT1, 1 << 16);
        write(LVT_ERROR, 0xfe);
        write(EOI, 0);
    }
}

pub fn x2apic() -> bool {
    unsafe { X2 }
}

pub fn id() -> u32 {
    let v = read(ID);
    if x2apic() { v } else { v >> 24 }
}

pub fn eoi() {
    write(EOI, 0);
}

/// Periodic timer on `TIMER`, `count` bus ticks (divide by 16) apart.
pub fn start_timer(count: u32) {
    write(TIMER_DIV, 0x3);
    write(LVT_TIMER, TIMER as u32 | (1 << 17));
    write(TIMER_INIT, count);
}

/// Measure how many timer ticks (divide by 16) pass in `tsc_ticks` of TSC.
pub fn calibrate(tsc_ticks: u64) -> u32 {
    write(TIMER_DIV, 0x3);
    write(LVT_TIMER, 1 << 16);
    write(TIMER_INIT, u32::MAX);
    let t0 = super::rdtsc();
    while super::rdtsc() - t0 < tsc_ticks {
        core::hint::spin_loop();
    }
    let left = read(TIMER_CUR);
    write(TIMER_INIT, 0);
    u32::MAX - left
}

/// Send an interrupt to another CPU (fixed delivery), or INIT/SIPI for AP
/// start-up when `mode` is 5 (INIT) or 6 (start-up).
pub fn send_ipi(apic_id: u32, vector: u8, mode: u32) {
    let lo = vector as u32 | mode << 8 | 1 << 14;
    if x2apic() {
        unsafe { wrmsr(0x830, (apic_id as u64) << 32 | lo as u64) };
    } else {
        write(ICR_HI, apic_id << 24);
        write(ICR_LO, lo);
        while read(ICR_LO) & (1 << 12) != 0 {
            core::hint::spin_loop();
        }
    }
}

/// Address and data for a PCI MSI/MSI-X message to `vector` on `apic_id`.
pub fn msi_message(apic_id: u32, vector: u8) -> (u64, u32) {
    (0xfee0_0000 | ((apic_id as u64 & 0xff) << 12), vector as u32)
}
