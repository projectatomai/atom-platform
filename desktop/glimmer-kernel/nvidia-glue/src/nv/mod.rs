//! `nv_*`: per-GPU services the resource manager calls (device state,
//! memory, DMA, mappings, firmware, ACPI, events).
pub mod acpi;
pub mod firmware;
pub mod gpu;
pub mod memory;
pub mod platform;
pub mod print;
