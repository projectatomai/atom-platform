//! The cores sometimes execute kernel-only instructions directly (reading
//! CR0/CR4, MSRs, port I/O). In a Linux program those fault, so this traps
//! the fault, emulates the instruction with a harmless answer and continues.
//! Each emulated instruction is logged once.

use std::collections::BTreeSet;
use std::sync::Mutex;

static SEEN: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

fn note(what: &'static str) {
    if let Ok(mut s) = SEEN.try_lock() {
        if s.insert(what) {
            eprintln!("hosted: emulated privileged instruction: {what}");
        }
    }
}

const CR0: u64 = 0x8005_0033; // PG WP NE ET MP PE
const CR4: u64 = 0x0037_06f0; // typical x86-64 kernel CR4

unsafe fn reg(ctx: &mut libc::ucontext_t, n: u8) -> &mut i64 {
    use libc::*;
    let idx = match n {
        0 => REG_RAX, 1 => REG_RCX, 2 => REG_RDX, 3 => REG_RBX, 4 => REG_RSP, 5 => REG_RBP,
        6 => REG_RSI, 7 => REG_RDI, 8 => REG_R8, 9 => REG_R9, 10 => REG_R10, 11 => REG_R11,
        12 => REG_R12, 13 => REG_R13, 14 => REG_R14, _ => REG_R15,
    };
    &mut ctx.uc_mcontext.gregs[idx as usize]
}

extern "C" fn on_fault(sig: i32, _info: *mut libc::siginfo_t, uctx: *mut libc::c_void) {
    unsafe {
        let ctx = &mut *(uctx as *mut libc::ucontext_t);
        let rip = ctx.uc_mcontext.gregs[libc::REG_RIP as usize] as *const u8;
        let mut p = rip;
        let mut rex = 0u8;
        if (*p & 0xf0) == 0x40 {
            rex = *p;
            p = p.add(1);
        }
        let b0 = *p;
        let len_after = |q: *const u8| q.offset_from(rip) as i64;
        let advance: i64;
        match (b0, *p.add(1)) {
            (0x0f, 0x20) => {
                // mov r64, crN
                let modrm = *p.add(2);
                let cr = ((modrm >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
                let rm = (modrm & 7) | if rex & 1 != 0 { 8 } else { 0 };
                *reg(ctx, rm) = match cr { 0 => CR0, 4 => CR4, _ => 0 } as i64;
                note(match cr { 0 => "mov from cr0", 4 => "mov from cr4", 3 => "mov from cr3", _ => "mov from cr" });
                advance = len_after(p.add(3));
            }
            (0x0f, 0x22) => {
                note("mov to cr");
                advance = len_after(p.add(3));
            }
            (0x0f, 0x32) => {
                note("rdmsr");
                *reg(ctx, 0) = 0;
                *reg(ctx, 2) = 0;
                advance = len_after(p.add(2));
            }
            (0x0f, 0x30) => {
                note("wrmsr");
                advance = len_after(p.add(2));
            }
            (0x0f, 0x09) => {
                note("wbinvd");
                advance = len_after(p.add(2));
            }
            (0xfa, _) | (0xfb, _) | (0xf4, _) => {
                note("cli/sti/hlt");
                advance = len_after(p.add(1));
            }
            (0xec, _) | (0xed, _) => {
                note("in dx");
                *reg(ctx, 0) = !0;
                advance = len_after(p.add(1));
            }
            (0xee, _) | (0xef, _) => {
                note("out dx");
                advance = len_after(p.add(1));
            }
            (0xe4, _) | (0xe5, _) => {
                note("in imm8");
                *reg(ctx, 0) = !0;
                advance = len_after(p.add(2));
            }
            (0xe6, _) | (0xe7, _) => {
                note("out imm8");
                advance = len_after(p.add(2));
            }
            _ => {
                eprintln!("hosted: fatal signal {sig} at {:p}: {:02x?}", rip, std::slice::from_raw_parts(rip, 8));
                libc::_exit(139);
            }
        }
        ctx.uc_mcontext.gregs[libc::REG_RIP as usize] += advance;
    }
}

pub fn install() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_fault as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGILL, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGBUS, &sa, std::ptr::null_mut());
    }
}
