//! What the glue needs from the kernel underneath it.
//!
//! The Glimmer kernel implements [`Host`] with its own `kapi` (memory, PCI,
//! interrupts, time); `hosted/` implements it with Linux system calls so the
//! same glue and the same NVIDIA cores can be tested as an ordinary program.
//! Everything NVIDIA's cores ask of the OS goes through this one trait.

use core::ffi::c_void;

/// Caching for a mapping of physical memory or device registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    /// Strongly ordered, uncached: device registers.
    Uncached,
    /// Write-combined: framebuffers and GPU memory windows (BAR1).
    WriteCombined,
    /// Normal write-back memory.
    WriteBack,
}

/// A PCI function: segment (domain), bus, device, function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PciAddr {
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// A block of physically contiguous, zeroed, kernel-mapped memory.
#[derive(Clone, Copy, Debug)]
pub struct PhysBlock {
    pub virt: *mut u8,
    pub phys: u64,
}

/// The firmware's framebuffer as handed over at boot (for the console the
/// GPU driver takes over).
#[derive(Clone, Copy, Debug, Default)]
pub struct BootFramebuffer {
    pub phys: u64,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub pitch: u32,
    pub size: u64,
}

/// Interrupt handler: returns true when the interrupt was ours.
pub type IrqHandler = unsafe extern "C" fn(arg: *mut c_void) -> bool;

pub trait Host: Sync {
    // ---- log ----
    fn log(&self, line: &str);

    // ---- memory ----
    /// `pages` 4 KiB pages, physically contiguous and zeroed. `below_4g`
    /// for devices limited to 32-bit DMA.
    fn alloc_contig(&self, pages: usize, below_4g: bool) -> Option<PhysBlock>;
    fn free_contig(&self, block: PhysBlock, pages: usize);
    /// Physical address behind a kernel virtual address (heap or contig).
    fn virt_to_phys(&self, virt: *const u8) -> u64;
    /// Map physical memory or MMIO into kernel space.
    fn map_phys(&self, phys: u64, size: u64, cache: Cache) -> *mut u8;
    fn unmap_phys(&self, virt: *mut u8, size: u64);

    /// Copy `len` bytes from the calling process's address `src` (RM escape
    /// parameters point into the process). Default: same address space.
    fn copy_from_user(&self, dst: *mut u8, src: u64, len: usize) -> bool {
        unsafe { core::ptr::copy(src as *const u8, dst, len) };
        true
    }
    /// Copy `len` bytes to the calling process's address `dst`.
    fn copy_to_user(&self, dst: u64, src: *const u8, len: usize) -> bool {
        unsafe { core::ptr::copy(src, dst as *mut u8, len) };
        true
    }

    // ---- PCI and port I/O ----
    fn pci_present(&self, addr: PciAddr) -> bool;
    fn pci_read(&self, addr: PciAddr, offset: u16, width: u8) -> u32;
    fn pci_write(&self, addr: PciAddr, offset: u16, width: u8, value: u32);
    fn port_read(&self, port: u16, width: u8) -> u32;
    fn port_write(&self, port: u16, width: u8, value: u32);

    // ---- time ----
    /// Monotonic nanoseconds since boot.
    fn now_ns(&self) -> u64;
    /// Wall-clock nanoseconds since 1970 (0 if unknown).
    fn wall_ns(&self) -> u64 {
        0
    }
    /// Busy-wait.
    fn delay_us(&self, us: u64);
    /// Give the CPU to someone else while waiting (may be a no-op).
    fn relax(&self);
    /// Sleep at least `us` microseconds; may schedule.
    fn sleep_us(&self, us: u64) {
        let end = self.now_ns() + us * 1000;
        while self.now_ns() < end {
            self.relax();
        }
    }

    // ---- CPU ----
    fn cpu_count(&self) -> u32 {
        1
    }
    fn cpu_id(&self) -> u32 {
        0
    }
    /// Disable interrupts on this CPU, returning the previous state.
    fn irq_save(&self) -> usize;
    fn irq_restore(&self, saved: usize);
    /// True while running an interrupt handler.
    fn in_interrupt(&self) -> bool {
        false
    }
    fn random(&self, buf: &mut [u8]);

    /// Write back and invalidate CPU caches (`wbinvd`).
    fn flush_caches(&self) {
        unsafe { core::arch::asm!("wbinvd", options(nostack)) };
    }

    // ---- interrupts ----
    // Deferred work and timers are run by the glue itself from
    // `nvidia_glue::poll()`, which the kernel calls from a thread that may
    // sleep. The glue asks for that with `wake_poll`.

    /// Arrange for `nvidia_glue::poll()` to run on a sleepable thread in
    /// about `in_ns` nanoseconds (0 = as soon as possible). Must be safe to
    /// call with interrupts off.
    fn wake_poll(&self, in_ns: u64);
    /// Route the device's interrupt (MSI if possible) to `handler(arg)`.
    /// Returns the interrupt number, or None.
    fn request_irq(&self, dev: PciAddr, handler: IrqHandler, arg: *mut c_void) -> Option<u32>;
    fn free_irq(&self, irq: u32);

    // ---- platform ----
    /// Firmware file (for example "nvidia/620.70.06/gsp_ga10x.bin").
    fn firmware(&self, name: &str) -> Option<&'static [u8]>;
    fn acpi_rsdp(&self) -> u64 {
        0
    }
    /// SMBIOS entry point: (physical address, length).
    fn smbios(&self) -> Option<(u64, u64)> {
        None
    }
    fn boot_framebuffer(&self) -> Option<BootFramebuffer> {
        None
    }
}

static mut HOST: Option<&'static dyn Host> = None;

/// Install the kernel's services. Call once, before any other glue function.
pub fn install(host: &'static dyn Host) {
    unsafe { HOST = Some(host) };
}

/// The installed host. Panics if `install` was never called.
#[inline]
pub fn host() -> &'static dyn Host {
    #[allow(static_mut_refs)]
    unsafe {
        HOST.expect("nvidia-glue: host not installed")
    }
}
