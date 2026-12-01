//! First contact with an NVIDIA GPU from our own kernel: find it on PCI,
//! map BAR0 and read identification registers. Read-only; nothing here
//! changes GPU state except enabling PCI memory decoding.

use crate::kapi::mem::Cache;
use crate::pci::Device;
use alloc::format;
use alloc::string::String;

// NVIDIA's resource manager, linked in only when the kernel is built with
// NVIDIA_CORE_DIR (kernel/build.rs then sets cfg(nvidia_core)).
#[cfg(nvidia_core)]
pub mod host;
#[cfg(nvidia_core)]
mod rm;
#[cfg(nvidia_core)]
pub use host::set_boot_info;
/// The NVIDIA release the glue (and, when linked, the cores) come from.
pub const NVIDIA_VERSION: &str = nvidia_glue::VERSION;

pub struct Gpu {
    pub dev: Device,
    pub bar0: u64,     // physical
    pub regs: u64,     // mapped BAR0
    pub boot0: u32,
    pub boot42: u32,
    pub chipset: u16,
    pub vram_mib: u32,
    pub link: (u8, u8), // PCIe generation, lanes
}

fn rd(regs: u64, off: u64) -> u32 {
    unsafe { core::ptr::read_volatile((regs + off) as *const u32) }
}

pub fn chip_name(chipset: u16) -> String {
    let fam = match chipset & 0x1f0 {
        0x140 => "Volta GV1",
        0x160 => "Turing TU1",
        0x170 => "Ampere GA1",
        0x180 => "Hopper GH1",
        0x190 => "Ada AD1",
        0x1a0 => "Blackwell GB1",
        0x1b0 => "Blackwell GB2",
        _ => return format!("unknown chipset {:#x}", chipset),
    };
    format!("{}{:02x}", fam, chipset & 0xf)
}

pub fn product(device: u16) -> &'static str {
    match device {
        0x2684 => "GeForce RTX 4090",
        0x2685 => "GeForce RTX 4090 D",
        0x2704 => "GeForce RTX 4080",
        0x2782 => "GeForce RTX 4070 Ti",
        0x2b85 => "GeForce RTX 5090",
        0x2204 => "GeForce RTX 3090",
        _ => "",
    }
}

fn pcie_link(d: &Device) -> (u8, u8) {
    match d.capability(0x10) {
        Some(p) => {
            let st = d.read16(p + 0x12);
            ((st & 0xf) as u8, (st >> 4 & 0x3f) as u8)
        }
        None => (0, 0),
    }
}

/// Boot hook from `drivers::init`: give the host the loader's hand-off
/// (ACPI RSDP, boot framebuffer) and every PCI function, then start the
/// resource manager when it is linked in. Returns a status line.
pub fn init(info: &'static boot_abi::BootInfo, devices: &[Device]) -> String {
    let gpus = devices.iter().filter(|d| d.vendor == 0x10de && d.class == 0x03).count();
    #[cfg(nvidia_core)]
    {
        host::set_boot_info(info);
        for d in devices {
            host::add_device(d);
        }
        rm::start_later();
        format!("NVIDIA: {} GPU(s), resource manager starting", gpus)
    }
    #[cfg(not(nvidia_core))]
    {
        let _ = info;
        format!("NVIDIA: {} GPU(s), resource manager not built in", gpus)
    }
}

pub fn probe(dev: &Device) -> Option<Gpu> {
    #[cfg(nvidia_core)]
    rm::saw_device(dev);
    if dev.vendor != 0x10de || dev.class != 0x03 {
        return None;
    }
    let bar0 = dev.bar(0);
    if bar0 == 0 {
        return None;
    }
    dev.enable();
    let regs = dev.map_bar(0, 16 << 20, Cache::Uncached)?;
    let boot0 = rd(regs, 0x0);
    let boot42 = rd(regs, 0xa00);
    // Turing and later report the chipset in BOOT_42; older chips in BOOT_0.
    let chipset = if boot42 != 0 && boot42 != 0xffff_ffff { (boot42 >> 20 & 0x1ff) as u16 } else { (boot0 >> 20 & 0x1ff) as u16 };
    // NV_USABLE_FB_SIZE_IN_MB, valid from GA102 on (what nouveau reads too).
    let vram_mib = if chipset >= 0x172 { rd(regs, 0x1183a4) } else { 0 };
    Some(Gpu { dev: *dev, bar0, regs, boot0, boot42, chipset, vram_mib, link: pcie_link(dev) })
}
