//! Retpoline thunks. NVIDIA builds its cores the way Linux builds modules,
//! with indirect calls through `__x86_indirect_thunk_<reg>` and returns
//! through `__x86_return_thunk`. Ours are plain indirect jumps and returns.
core::arch::global_asm!(
    ".macro nv_thunk reg",
    ".globl __x86_indirect_thunk_\\reg",
    ".type __x86_indirect_thunk_\\reg,@function",
    "__x86_indirect_thunk_\\reg:",
    "jmp \\reg",
    ".endm",
    "nv_thunk rax", "nv_thunk rbx", "nv_thunk rcx", "nv_thunk rdx",
    "nv_thunk rsi", "nv_thunk rdi", "nv_thunk rbp",
    "nv_thunk r8", "nv_thunk r9", "nv_thunk r10", "nv_thunk r11",
    "nv_thunk r12", "nv_thunk r13", "nv_thunk r14", "nv_thunk r15",
    ".globl __x86_return_thunk",
    ".type __x86_return_thunk,@function",
    "__x86_return_thunk:",
    "ret",
);
