//! Glimmer kernel, stage 0.
//!
//! Boots straight from UEFI firmware (no Linux, no GRUB), takes the
//! framebuffer and memory map, leaves firmware for good, installs its own
//! GDT/IDT/page tables and heap, enumerates PCI Express, makes first contact
//! with an NVIDIA GPU, and draws the Glimmer screen.
//!
//! There is no user database, login or password anywhere in this kernel.

#![no_std]
#![no_main]
#![allow(dead_code)]

extern crate alloc;

#[macro_use]
mod serial;
mod acpi;
mod arch;
mod console;
mod efi;
mod fb;
mod mem;
mod nvidia;
mod pci;
mod ui;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::panic::PanicInfo;

const HEAP_PAGES: usize = 64 * 256; // 64 MiB
const PT_PAGES: usize = 1024; // 4 MiB of page tables
const MAX_DESC: usize = 1024;

struct Boot {
    fb_base: u64,
    fb_size: u64,
    w: usize,
    h: usize,
    stride: usize,
    bgr: bool,
    have_fb: bool,
    rsdp: u64,
    firmware: [u16; 64],
    secure_boot: Option<u8>,
    heap: u64,
    pt: u64,
    map: *const u8,
    map_size: usize,
    desc_size: usize,
}

fn fail(st: *mut efi::SystemTable, what: &str) -> ! {
    efi::print(st, what);
    log!("{}", what);
    arch::halt_forever()
}

#[unsafe(no_mangle)]
pub extern "efiapi" fn efi_main(image: efi::Handle, st: *mut efi::SystemTable) -> efi::Status {
    serial::init();
    log!("glimmer-kernel {}: started by UEFI firmware", env!("CARGO_PKG_VERSION"));
    let bs = unsafe { &*(*st).boot_services };
    (bs.set_watchdog_timer)(0, 0, 0, core::ptr::null());

    let mut b = Boot {
        fb_base: 0, fb_size: 0, w: 0, h: 0, stride: 0, bgr: true, have_fb: false, rsdp: 0,
        firmware: [0; 64], secure_boot: None, heap: 0, pt: 0, map: core::ptr::null(), map_size: 0, desc_size: 0,
    };

    // Firmware vendor and Secure Boot state.
    unsafe {
        let v = (*st).firmware_vendor;
        for i in 0..63 {
            let c = *v.add(i);
            if c == 0 {
                break;
            }
            b.firmware[i] = c;
        }
    }
    b.secure_boot = efi::global_u8(st, "SecureBoot");
    log!("secure boot: {:?}", b.secure_boot);

    // Display: pick the largest mode up to 1920x1200 that we can draw into.
    let mut gop: *mut efi::Gop = core::ptr::null_mut();
    if (bs.locate_protocol)(&efi::GOP_GUID, core::ptr::null_mut(), &mut gop as *mut _ as *mut _) == efi::SUCCESS {
        unsafe {
            let max = (*(*gop).mode).max_mode;
            let (mut best, mut area) = (u32::MAX, 0u32);
            for m in 0..max {
                let mut sz = 0;
                let mut info: *const efi::GopModeInfo = core::ptr::null();
                if ((*gop).query_mode)(gop, m, &mut sz, &mut info) != efi::SUCCESS {
                    continue;
                }
                let i = &*info;
                if i.pixel_format <= 1 && i.hres <= 1920 && i.vres <= 1200 && i.hres * i.vres > area {
                    best = m;
                    area = i.hres * i.vres;
                }
            }
            if best != u32::MAX && best != (*(*gop).mode).mode {
                ((*gop).set_mode)(gop, best);
            }
            let mode = &*(*gop).mode;
            let info = &*mode.info;
            if info.pixel_format <= 1 {
                b.fb_base = mode.frame_buffer_base;
                b.fb_size = mode.frame_buffer_size as u64;
                b.w = info.hres as usize;
                b.h = info.vres as usize;
                b.stride = info.pixels_per_scan_line as usize;
                b.bgr = info.pixel_format == 1;
                b.have_fb = true;
            }
        }
    }
    log!("display: {}x{} stride {} at {:#x} ({})", b.w, b.h, b.stride, b.fb_base, if b.bgr { "BGR" } else { "RGB" });

    unsafe {
        let n = (*st).number_of_table_entries;
        let t = (*st).configuration_table;
        for i in 0..n {
            let e = &*t.add(i);
            if e.guid.eq(&efi::ACPI2_GUID) {
                b.rsdp = e.table as u64;
            }
        }
    }
    log!("acpi: RSDP at {:#x}", b.rsdp);

    // Memory the kernel owns from here on: heap and page-table pool.
    if (bs.allocate_pages)(0, efi::LOADER_DATA, HEAP_PAGES, &mut b.heap) != efi::SUCCESS {
        fail(st, "could not reserve kernel heap\n");
    }
    if (bs.allocate_pages)(0, efi::LOADER_DATA, PT_PAGES, &mut b.pt) != efi::SUCCESS {
        fail(st, "could not reserve page tables\n");
    }
    let mut map_buf: *mut u8 = core::ptr::null_mut();
    if (bs.allocate_pool)(efi::LOADER_DATA, MAX_DESC * 64, &mut map_buf) != efi::SUCCESS {
        fail(st, "could not reserve memory map buffer\n");
    }

    // Leave firmware. Retry once if the map changed underneath us.
    let mut ok = false;
    for _ in 0..3 {
        let mut size = MAX_DESC * 64;
        let mut key = 0usize;
        let mut dsize = 0usize;
        let mut ver = 0u32;
        if (bs.get_memory_map)(&mut size, map_buf, &mut key, &mut dsize, &mut ver) != efi::SUCCESS {
            continue;
        }
        if (bs.exit_boot_services)(image, key) == efi::SUCCESS {
            b.map = map_buf;
            b.map_size = size;
            b.desc_size = dsize;
            ok = true;
            break;
        }
    }
    if !ok {
        fail(st, "exit_boot_services failed\n");
    }
    // Firmware boot services are gone. Everything below is ours.
    kernel(b)
}

fn descriptors(b: &Boot) -> impl Iterator<Item = efi::MemoryDescriptor> + '_ {
    (0..b.map_size / b.desc_size).map(move |i| unsafe { *(b.map.add(i * b.desc_size) as *const efi::MemoryDescriptor) })
}

fn kernel(b: Boot) -> ! {
    log!("firmware exited; kernel owns the machine");
    unsafe {
        arch::init_gdt();
        arch::init_idt();
        mem::HEAP.init(b.heap as *mut u8, HEAP_PAGES * 4096);
    }
    log!("gdt, idt, heap ({} MiB) ready", mem::HEAP.total() >> 20);

    // Page tables: everything below 4 GiB uncached, then RAM write-back,
    // the framebuffer write-combining, and PCIe config space uncached.
    let mut paging = unsafe { arch::Paging::new(b.pt as *mut u8, PT_PAGES) };
    paging.map(0, 4 << 30, arch::Cache::Uncached);
    let mut ram_pages = 0u64;
    let mut usable = 0u64;
    for d in descriptors(&b) {
        if efi::is_ram(d.ty) {
            paging.map(d.phys, d.pages * 4096, arch::Cache::WriteBack);
            ram_pages += d.pages;
            if matches!(d.ty, 1..=4 | 7) {
                usable += d.pages;
            }
        } else if d.ty == 11 || d.ty == 12 {
            paging.map(d.phys, d.pages * 4096, arch::Cache::Uncached);
        }
    }
    if b.have_fb {
        paging.map(b.fb_base, b.fb_size, arch::Cache::WriteCombining);
    }
    let mut ecam = [None; 8];
    let n_ecam = acpi::find_ecam(b.rsdp, &mut ecam);
    for e in ecam.iter().flatten() {
        let len = ((e.bus_end as u64 - e.bus_start as u64) + 1) << 20;
        paging.map(e.base, len, arch::Cache::Uncached);
    }
    unsafe { paging.activate() };
    log!("paging on: {} tables, {} MiB RAM ({} MiB usable)", paging.tables_used(), ram_pages >> 8, usable >> 8);

    let mut cpu = [0u8; 48];
    let cpu = String::from(arch::brand(&mut cpu));
    log!("cpu: {}", cpu);

    // PCI Express.
    log!("pci: {} ECAM region(s)", n_ecam);
    let devs = pci::scan(&ecam);
    let mut lines = Vec::new();
    for d in &devs {
        let v = pci::vendor_name(d.vendor);
        let l = format!(
            "{:02x}:{:02x}.{}  {:04x}:{:04x}  {} {}",
            d.bus, d.dev, d.func, d.vendor, d.device, if v.is_empty() { "" } else { v }, d.kind()
        );
        log!("pci: {}", l);
        lines.push(l);
    }

    let mut gpu_lines = Vec::new();
    for d in &devs {
        if let Some(g) = nvidia::probe(d, &mut paging) {
            let name = nvidia::product(g.dev.device);
            log!(
                "nvidia: {:04x}:{:04x} {} at {:02x}:{:02x}.{} BAR0 {:#x}",
                g.dev.vendor, g.dev.device, name, g.dev.bus, g.dev.dev, g.dev.func, g.bar0
            );
            log!("nvidia: PMC_BOOT_0 {:#010x} PMC_BOOT_42 {:#010x} chip {}", g.boot0, g.boot42, nvidia::chip_name(g.chipset));
            log!("nvidia: VRAM {} MiB, PCIe gen {} x{}", g.vram_mib, g.link.0, g.link.1);
            gpu_lines.push(format!("{} ({})", if name.is_empty() { "NVIDIA GPU" } else { name }, nvidia::chip_name(g.chipset)));
            gpu_lines.push(format!("BOOT_0 {:#010x}   BOOT_42 {:#010x}", g.boot0, g.boot42));
            if g.vram_mib > 0 {
                gpu_lines.push(format!("{} MiB video memory, PCIe gen {} x{}", g.vram_mib, g.link.0, g.link.1));
            }
            gpu_lines.push(String::from("Driver: identified, not yet initialized (GSP next)"));
        }
    }
    if gpu_lines.is_empty() {
        log!("nvidia: no NVIDIA GPU on this machine");
        gpu_lines.push(String::from("No NVIDIA GPU in this machine."));
        gpu_lines.push(String::from("Drawing through the firmware framebuffer."));
    }

    let firmware: String = b.firmware.iter().take_while(|&&c| c != 0).map(|&c| char::from_u32(c as u32).unwrap_or('?')).collect();
    let facts = ui::Facts {
        cpu,
        memory_mib: ram_pages >> 8,
        display: format!("{} x {}", b.w, b.h),
        firmware,
        secure_boot: String::from(match b.secure_boot {
            Some(1) => "on",
            Some(0) => "off",
            _ => "not reported",
        }),
        gpu: gpu_lines,
        devices: lines,
    };

    if b.have_fb {
        let mut fb = fb::Fb::new(b.fb_base, b.w, b.h, b.stride, b.bgr);
        ui::draw(&mut fb, &facts);
        fb.present();
        log!("screen drawn");
    }
    log!("glimmer-kernel: boot complete");
    arch::halt_forever()
}

#[unsafe(no_mangle)]
pub extern "C" fn trap(f: &mut arch::Frame) {
    let cr2: u64;
    unsafe { core::arch::asm!("mov {}, cr2", out(reg) cr2) };
    log!("TRAP vector {} error {:#x} rip {:#x} cr2 {:#x} rsp {:#x}", f.vector, f.error, f.rip, cr2, f.rsp);
    arch::halt_forever()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    log!("PANIC: {}", info);
    arch::halt_forever()
}
