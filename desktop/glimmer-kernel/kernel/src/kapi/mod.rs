//! The kernel's internal API. Drivers and subsystems use only this module
//! (plus `pci` and `boot_abi`), never `arch` internals directly.
//!
//! - `mem`: physical frames, DMA buffers, MMIO mapping, phys/virt conversion
//! - `heap`: the global allocator (`alloc::` types work everywhere)
//! - `irq`: interrupt vectors and handlers, MSI/MSI-X wiring
//! - `modules`: firmware files from the boot partition (`modules::get(name)`)
//! - `time`: monotonic clock, busy-wait sleeps, periodic tick
//! - `sync`: `SpinLock` (interrupt-safe)
//! - `uefi`: firmware variables and reset (runtime services)
//! - `work`: deferred work and one-shot timers (sleepable callbacks)
//! - `log!` / `console`: serial log, kept in memory for the interface

pub mod console;
pub mod heap;
pub mod irq;
pub mod mem;
pub mod modules;
pub mod serial;
pub mod sync;
pub mod time;
pub mod uefi;
pub mod work;
