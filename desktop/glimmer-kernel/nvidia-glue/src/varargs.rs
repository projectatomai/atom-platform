//! C variadic functions without nightly Rust.
//!
//! The cores call a few printf-style functions (`nv_printf`, `os_snprintf`,
//! `nvkms_snprintf`, ...). Stable Rust cannot define a C variadic function, so
//! a small assembly trampoline per function spills the six argument
//! registers, builds a System V `va_list` that points at them and at the
//! caller's stack arguments, and calls a normal Rust function with a pointer
//! to it. The cores are built with -mno-sse, so no floating-point arguments
//! ever arrive in vector registers.

/// System V x86-64 `va_list` (`__va_list_tag`).
#[repr(C)]
pub struct VaList {
    gp_offset: u32,
    fp_offset: u32,
    overflow_arg_area: *mut u8,
    reg_save_area: *mut u8,
}

impl VaList {
    /// Next integer or pointer argument.
    pub unsafe fn next_u64(&mut self) -> u64 {
        unsafe {
            if self.gp_offset < 48 {
                let v = *(self.reg_save_area.add(self.gp_offset as usize) as *const u64);
                self.gp_offset += 8;
                v
            } else {
                let v = *(self.overflow_arg_area as *const u64);
                self.overflow_arg_area = self.overflow_arg_area.add(8);
                v
            }
        }
    }
}

/// Defines `extern "C" fn $name(fixed..., ...)` that calls
/// `$imp(fixed..., va: *mut VaList)`. `$nfixed` is the number of fixed
/// arguments and `$vreg` the register for the next argument (where the
/// va_list pointer goes).
macro_rules! vararg_trampoline {
    ($name:literal, $nfixed:literal, $vreg:literal, $imp:path) => {
        core::arch::global_asm!(
            concat!(".globl ", $name),
            concat!(".type ", $name, ",@function"),
            concat!($name, ":"),
            "push rbp",
            "mov rbp, rsp",
            "sub rsp, 80",
            "mov [rsp + 0], rdi",
            "mov [rsp + 8], rsi",
            "mov [rsp + 16], rdx",
            "mov [rsp + 24], rcx",
            "mov [rsp + 32], r8",
            "mov [rsp + 40], r9",
            concat!("mov dword ptr [rsp + 48], ", $nfixed, " * 8"),
            "mov dword ptr [rsp + 52], 176",
            "lea rax, [rbp + 16]",
            "mov [rsp + 56], rax",
            "mov [rsp + 64], rsp",
            concat!("lea ", $vreg, ", [rsp + 48]"),
            "call {imp}",
            "leave",
            "ret",
            concat!(".size ", $name, ", . - ", $name),
            imp = sym $imp,
        );
    };
}
pub(crate) use vararg_trampoline;
