//! What the loader hands the kernel. Plain `repr(C)` data, versioned.
//!
//! Virtual memory at hand-off:
//! - `PHYS_OFFSET + p` maps physical address `p` for all RAM, the low 4 GiB
//!   and every MMIO range in the firmware memory map (2 MiB pages; RAM
//!   write-back, framebuffer write-combining, the rest uncached).
//! - The same mapping also exists at identity (lower half). The kernel
//!   removes it once it runs; nothing may rely on it.
//! - The kernel ELF is mapped at its link address (`KERNEL_BASE` and up).
//! - Interrupts are disabled. The stack is `stack_top`, 16-byte aligned.

#![no_std]

pub const MAGIC: u64 = u64::from_le_bytes(*b"GLIMMER1");
pub const VERSION: u32 = 2;
pub const PHYS_OFFSET: u64 = 0xffff_8000_0000_0000;
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Framebuffer {
    /// Physical address.
    pub base: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels per line.
    pub stride: u32,
    /// 0 = R,G,B,x bytes; 1 = B,G,R,x bytes (0x00RRGGBB as u32).
    pub format: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemKind {
    /// Free RAM.
    Usable = 1,
    /// Firmware boot-time memory, including the loader's own stack. Free
    /// once the kernel is on its own stack and has copied what it needs.
    BootReclaimable = 2,
    /// Kernel image, kernel stack, BootInfo, memory map, modules, page tables.
    Kernel = 3,
    AcpiReclaim = 4,
    AcpiNvs = 5,
    Mmio = 6,
    /// Firmware runtime services and anything else to leave alone.
    Reserved = 7,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MemRegion {
    pub base: u64,
    pub pages: u64,
    pub kind: MemKind,
    pub _pad: u32,
}

/// A file the loader read from the boot partition before leaving firmware
/// (for example NVIDIA GSP firmware). Not signature-checked by the loader.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Module {
    pub name: [u8; 64],
    /// Physical address.
    pub base: u64,
    pub len: u64,
}

#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    /// 0 off, 1 on, 2 not reported.
    pub secure_boot: u32,
    pub framebuffer: Framebuffer,
    pub has_framebuffer: u32,
    pub _pad: u32,
    /// Physical address of the ACPI 2.0 RSDP, or 0.
    pub rsdp: u64,
    /// Virtual (PHYS_OFFSET) pointers.
    pub memory: *const MemRegion,
    pub memory_len: u64,
    pub modules: *const Module,
    pub modules_len: u64,
    pub kernel_phys: u64,
    pub kernel_pages: u64,
    pub stack_top: u64,
    /// Physical address of the live PML4.
    pub pml4: u64,
    /// UTF-16 firmware vendor, zero-terminated.
    pub firmware_vendor: [u16; 64],
    /// TSC ticks per second if the loader measured it (0 = unknown).
    pub tsc_hz: u64,
    /// Virtual address of the UEFI Runtime Services table (GetVariable,
    /// SetVariable, ResetSystem, ...), or 0. The loader has called
    /// SetVirtualAddressMap so every runtime region sits at PHYS_OFFSET + phys.
    /// Calls use the `efiapi` ABI; take a lock, firmware is not reentrant.
    pub runtime_services: u64,
}

impl BootInfo {
    pub fn memory(&self) -> &[MemRegion] {
        unsafe { core::slice::from_raw_parts(self.memory, self.memory_len as usize) }
    }
    pub fn modules(&self) -> &[Module] {
        if self.modules.is_null() {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.modules, self.modules_len as usize) }
    }
}
