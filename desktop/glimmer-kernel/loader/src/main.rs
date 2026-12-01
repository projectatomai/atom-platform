//! Glimmer loader: the one file UEFI firmware runs (BOOTX64.EFI).
//!
//! It carries the kernel ELF inside itself, so a single Secure Boot
//! signature covers both. It gathers what the kernel needs from firmware,
//! leaves firmware, builds the kernel's page tables and jumps.

#![no_std]
#![no_main]

mod efi;

use boot_abi::{BootInfo, Framebuffer, MemKind, MemRegion, Module, KERNEL_BASE, PHYS_OFFSET};
use core::arch::asm;
use core::panic::PanicInfo;

static KERNEL: &[u8] = include_bytes!(env!("GLIMMER_KERNEL_ELF"));

const STACK_PAGES: usize = 64; // 256 KiB
const PT_PAGES: usize = 2048; // 8 MiB pool for page tables
const MAX_DESC: usize = 1024;
const MAX_REGIONS: usize = 1024;
const MAX_MODULES: usize = 32;
const MAX_MODULE_BYTES: usize = 256 << 20;

fn outb(port: u16, v: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nostack)) }
}
fn inb(port: u16) -> u8 {
    let v: u8;
    unsafe { asm!("in al, dx", out("al") v, in("dx") port, options(nostack)) }
    v
}
fn serial(s: &str) {
    for b in s.bytes() {
        let mut n = 0;
        while inb(0x3fd) & 0x20 == 0 && n < 100_000 {
            n += 1;
        }
        outb(0x3f8, b);
    }
}
fn hex(mut v: u64) -> [u8; 18] {
    let mut o = *b"0x0000000000000000";
    for i in (2..18).rev() {
        o[i] = b"0123456789abcdef"[(v & 15) as usize];
        v >>= 4;
    }
    o
}
fn log(s: &str, v: Option<u64>) {
    serial("loader: ");
    serial(s);
    if let Some(v) = v {
        serial(" ");
        serial(core::str::from_utf8(&hex(v)).unwrap());
    }
    serial("\r\n");
}

fn halt() -> ! {
    loop {
        unsafe { asm!("cli; hlt") }
    }
}

fn fail(st: *mut efi::SystemTable, what: &str) -> ! {
    efi::print(st, what);
    log(what, None);
    halt()
}

fn rd<T: Copy>(b: &[u8], o: usize) -> T {
    unsafe { core::ptr::read_unaligned(b.as_ptr().add(o) as *const T) }
}

/// Page-table builder over a contiguous pool of zeroed pages (physical =
/// virtual while the loader runs).
struct Tables {
    pool: u64,
    used: usize,
    pml4: *mut u64,
}
const P: u64 = 1;
const W: u64 = 2;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
const PS: u64 = 1 << 7;
const ADDR: u64 = 0x000f_ffff_ffff_f000;

impl Tables {
    fn new_table(&mut self) -> *mut u64 {
        if self.used >= PT_PAGES {
            log("page-table pool exhausted", None);
            halt();
        }
        let t = (self.pool + self.used as u64 * 4096) as *mut u64;
        self.used += 1;
        unsafe { core::ptr::write_bytes(t, 0, 512) };
        t
    }
    fn next(&mut self, t: *mut u64, i: u64) -> *mut u64 {
        unsafe {
            let e = *t.add(i as usize);
            if e & P != 0 {
                return (e & ADDR) as *mut u64;
            }
            let n = self.new_table();
            *t.add(i as usize) = n as u64 | P | W;
            n
        }
    }
    /// Identity 2 MiB pages. `flags` carries the cache bits.
    fn map2m(&mut self, phys: u64, len: u64, flags: u64) {
        let mut a = phys & !0x1f_ffff;
        let end = (phys + len + 0x1f_ffff) & !0x1f_ffff;
        while a < end {
            let pdpt = self.next(self.pml4, a >> 39 & 511);
            let pd = self.next(pdpt, a >> 30 & 511);
            unsafe { *pd.add((a >> 21 & 511) as usize) = a | P | W | PS | flags };
            a += 0x20_0000;
        }
    }
    fn map4k(&mut self, virt: u64, phys: u64) {
        let pdpt = self.next(self.pml4, virt >> 39 & 511);
        let pd = self.next(pdpt, virt >> 30 & 511);
        let pt = self.next(pd, virt >> 21 & 511);
        unsafe { *pt.add((virt >> 12 & 511) as usize) = phys | P | W };
    }
}

fn kind(ty: u32) -> MemKind {
    match ty {
        1 | 2 => MemKind::Kernel,
        3 | 4 => MemKind::BootReclaimable,
        7 => MemKind::Usable,
        9 => MemKind::AcpiReclaim,
        10 => MemKind::AcpiNvs,
        11 | 12 => MemKind::Mmio,
        _ => MemKind::Reserved,
    }
}

#[unsafe(no_mangle)]
pub extern "efiapi" fn efi_main(image: efi::Handle, st: *mut efi::SystemTable) -> efi::Status {
    // COM1 115200 8N1
    for (p, v) in [(1, 0), (3, 0x80), (0, 1), (1, 0), (3, 3), (2, 0xc7), (4, 0x0b)] {
        outb(0x3f8 + p, v);
    }
    log("glimmer loader started", None);
    let bs = unsafe { &*(*st).boot_services };
    (bs.set_watchdog_timer)(0, 0, 0, core::ptr::null());

    let info_pages = (core::mem::size_of::<BootInfo>()
        + MAX_REGIONS * core::mem::size_of::<MemRegion>()
        + MAX_MODULES * core::mem::size_of::<Module>())
        / 4096
        + 2;
    let mut info_phys = 0u64;
    if (bs.allocate_pages)(0, efi::LOADER_DATA, info_pages, &mut info_phys) != efi::SUCCESS {
        fail(st, "no memory for boot info\n");
    }
    unsafe { core::ptr::write_bytes(info_phys as *mut u8, 0, info_pages * 4096) };
    let info = unsafe { &mut *(info_phys as *mut BootInfo) };
    let regions = (info_phys + core::mem::size_of::<BootInfo>() as u64 + 15) & !15;
    let modules = regions + (MAX_REGIONS * core::mem::size_of::<MemRegion>()) as u64;
    info.magic = boot_abi::MAGIC;
    info.version = boot_abi::VERSION;

    unsafe {
        let v = (*st).firmware_vendor;
        for i in 0..63 {
            let c = *v.add(i);
            if c == 0 {
                break;
            }
            info.firmware_vendor[i] = c;
        }
    }
    info.secure_boot = match efi::global_u8(st, "SecureBoot") {
        Some(1) => 1,
        Some(0) => 0,
        _ => 2,
    };
    log("secure boot", Some(info.secure_boot as u64));

    // Display: the largest mode up to 1920x1200 with a linear RGB/BGR layout.
    let mut gop: *mut efi::Gop = core::ptr::null_mut();
    if (bs.locate_protocol)(&efi::GOP_GUID, core::ptr::null_mut(), &mut gop as *mut _ as *mut _) == efi::SUCCESS {
        unsafe {
            let max = (*(*gop).mode).max_mode;
            let (mut best, mut area) = (u32::MAX, 0u32);
            for m in 0..max {
                let mut sz = 0;
                let mut mi: *const efi::GopModeInfo = core::ptr::null();
                if ((*gop).query_mode)(gop, m, &mut sz, &mut mi) != efi::SUCCESS {
                    continue;
                }
                let i = &*mi;
                if i.pixel_format <= 1 && i.hres <= 1920 && i.vres <= 1200 && i.hres * i.vres > area {
                    best = m;
                    area = i.hres * i.vres;
                }
            }
            if best != u32::MAX && best != (*(*gop).mode).mode {
                ((*gop).set_mode)(gop, best);
            }
            let mode = &*(*gop).mode;
            let mi = &*mode.info;
            if mi.pixel_format <= 1 {
                info.framebuffer = Framebuffer {
                    base: mode.frame_buffer_base,
                    size: mode.frame_buffer_size as u64,
                    width: mi.hres,
                    height: mi.vres,
                    stride: mi.pixels_per_scan_line,
                    format: mi.pixel_format,
                };
                info.has_framebuffer = 1;
            }
        }
    }
    log("framebuffer", Some(info.framebuffer.base));

    unsafe {
        let t = (*st).configuration_table;
        for i in 0..(*st).number_of_table_entries {
            let e = &*t.add(i);
            if e.guid.eq(&efi::ACPI2_GUID) {
                info.rsdp = e.table as u64;
            }
        }
    }

    let nmod = load_modules(image, bs, modules as *mut Module);
    if nmod > 0 {
        info.modules = (modules + PHYS_OFFSET) as *const Module;
        info.modules_len = nmod as u64;
    }
    log("modules loaded", Some(nmod as u64));

    // TSC rate, measured against the firmware's 50 ms stall.
    let t0 = unsafe { core::arch::x86_64::_rdtsc() };
    (bs.stall)(50_000);
    info.tsc_hz = (unsafe { core::arch::x86_64::_rdtsc() } - t0) * 20;
    log("tsc hz", Some(info.tsc_hz));

    // Kernel ELF: one contiguous physical block for the whole image span.
    let k = KERNEL;
    if k.len() < 64 || &k[..4] != b"\x7fELF" {
        fail(st, "embedded kernel is not ELF\n");
    }
    let entry: u64 = rd(k, 0x18);
    let phoff: u64 = rd(k, 0x20);
    let phsz: u16 = rd(k, 0x36);
    let phn: u16 = rd(k, 0x38);
    let (mut lo, mut hi) = (u64::MAX, 0u64);
    for i in 0..phn as usize {
        let p = phoff as usize + i * phsz as usize;
        if rd::<u32>(k, p) == 1 {
            let va: u64 = rd(k, p + 16);
            let msz: u64 = rd(k, p + 40);
            lo = lo.min(va & !0xfff);
            hi = hi.max((va + msz + 0xfff) & !0xfff);
        }
    }
    if lo < KERNEL_BASE || hi <= lo {
        fail(st, "kernel not linked in the top 2 GiB\n");
    }
    let kpages = ((hi - lo) / 4096) as usize;
    let mut kphys = 0u64;
    if (bs.allocate_pages)(0, efi::LOADER_DATA, kpages, &mut kphys) != efi::SUCCESS {
        fail(st, "no memory for kernel image\n");
    }
    unsafe { core::ptr::write_bytes(kphys as *mut u8, 0, kpages * 4096) };
    for i in 0..phn as usize {
        let p = phoff as usize + i * phsz as usize;
        if rd::<u32>(k, p) == 1 {
            let off: u64 = rd(k, p + 8);
            let va: u64 = rd(k, p + 16);
            let fsz: u64 = rd(k, p + 32);
            unsafe {
                core::ptr::copy_nonoverlapping(k.as_ptr().add(off as usize), (kphys + va - lo) as *mut u8, fsz as usize);
            }
        }
    }
    info.kernel_phys = kphys;
    info.kernel_pages = kpages as u64;
    log("kernel image at", Some(kphys));

    let mut stack = 0u64;
    let mut pool = 0u64;
    let mut map_buf: *mut u8 = core::ptr::null_mut();
    if (bs.allocate_pages)(0, efi::LOADER_DATA, STACK_PAGES, &mut stack) != efi::SUCCESS
        || (bs.allocate_pages)(0, efi::LOADER_DATA, PT_PAGES, &mut pool) != efi::SUCCESS
        || (bs.allocate_pool)(efi::LOADER_DATA, MAX_DESC * 64, &mut map_buf) != efi::SUCCESS
    {
        fail(st, "no memory for stack or page tables\n");
    }

    // Leave firmware.
    let (mut size, mut dsize) = (0usize, 0usize);
    let mut ok = false;
    for _ in 0..3 {
        size = MAX_DESC * 64;
        let mut key = 0usize;
        let mut ver = 0u32;
        if (bs.get_memory_map)(&mut size, map_buf, &mut key, &mut dsize, &mut ver) != efi::SUCCESS {
            continue;
        }
        if (bs.exit_boot_services)(image, key) == efi::SUCCESS {
            ok = true;
            break;
        }
    }
    if !ok {
        fail(st, "exit_boot_services failed\n");
    }
    unsafe { asm!("cli") };

    // Our memory map: merged, in our own terms.
    let out = regions as *mut MemRegion;
    let mut n = 0usize;
    for i in 0..size / dsize {
        let d = unsafe { *(map_buf.add(i * dsize) as *const efi::MemoryDescriptor) };
        let kd = kind(d.ty);
        unsafe {
            if n > 0 {
                let last = &mut *out.add(n - 1);
                if last.kind == kd && last.base + last.pages * 4096 == d.phys {
                    last.pages += d.pages;
                    continue;
                }
            }
            if n < MAX_REGIONS {
                *out.add(n) = MemRegion { base: d.phys, pages: d.pages, kind: kd, _pad: 0 };
                n += 1;
            }
        }
    }
    info.memory = (regions + PHYS_OFFSET) as *const MemRegion;
    info.memory_len = n as u64;

    // Page tables: identity + PHYS_OFFSET direct map, kernel at its link address.
    let mut t = Tables { pool, used: 0, pml4: core::ptr::null_mut() };
    t.pml4 = t.new_table();
    t.map2m(0, 4 << 30, PWT | PCD);
    for i in 0..n {
        let r = unsafe { *out.add(i) };
        match r.kind {
            MemKind::Mmio => t.map2m(r.base, r.pages * 4096, PWT | PCD),
            MemKind::Reserved => {}
            _ => t.map2m(r.base, r.pages * 4096, 0),
        }
    }
    // Firmware runtime code and data (left out of the merged map as Reserved).
    for i in 0..size / dsize {
        let d = unsafe { *(map_buf.add(i * dsize) as *const efi::MemoryDescriptor) };
        if d.attr & efi::MEMORY_RUNTIME != 0 {
            let cache = if d.ty == 11 || d.ty == 12 { PWT | PCD } else { 0 };
            t.map2m(d.phys, d.pages * 4096, cache);
        }
    }
    if info.has_framebuffer == 1 {
        t.map2m(info.framebuffer.base, info.framebuffer.size, PWT); // PAT 1 = WC
    }
    for i in 0..kpages as u64 {
        t.map4k(lo + i * 4096, kphys + i * 4096);
    }
    unsafe {
        // Slot 511 (256 + 255) holds the kernel, so the copy stops at 255.
        for i in 0..255 {
            *t.pml4.add(256 + i) = *t.pml4.add(i);
        }
    }
    // Move firmware runtime services to the direct map. Must happen after
    // ExitBootServices and before we switch page tables (firmware still
    // runs identity-mapped during this call).
    for i in 0..size / dsize {
        let d = unsafe { &mut *(map_buf.add(i * dsize) as *mut efi::MemoryDescriptor) };
        if d.attr & efi::MEMORY_RUNTIME != 0 {
            d.virt = d.phys + PHYS_OFFSET;
        }
    }
    let rt_phys = unsafe { (*st).runtime_services } as *const efi::RuntimeServices;
    let svam = unsafe { (*rt_phys).set_virtual_address_map };
    if svam(size, dsize, 1, map_buf) == efi::SUCCESS {
        info.runtime_services = unsafe { (*st).runtime_services } as u64;
        log("runtime services at", Some(info.runtime_services));
    } else {
        log("SetVirtualAddressMap failed; no runtime services", None);
    }
    info.pml4 = t.pml4 as u64;
    info.stack_top = stack + (STACK_PAGES * 4096) as u64 + PHYS_OFFSET;
    log("page tables used", Some(t.used as u64));
    log("jumping to kernel", Some(entry));

    unsafe {
        // PAT entry 1 becomes write-combining.
        let (lo32, hi32): (u32, u32);
        asm!("rdmsr", in("ecx") 0x277u32, out("eax") lo32, out("edx") hi32);
        let pat = ((hi32 as u64) << 32 | lo32 as u64) & !(0xff << 8) | (0x01 << 8);
        asm!("wrmsr", in("ecx") 0x277u32, in("eax") pat as u32, in("edx") (pat >> 32) as u32);
        asm!(
            "mov cr3, {pml4}",
            "mov rsp, {stack}",
            "xor ebp, ebp",
            "jmp {entry}",
            pml4 = in(reg) t.pml4 as u64,
            stack = in(reg) info.stack_top,
            entry = in(reg) entry,
            in("rdi") info_phys + PHYS_OFFSET,
            options(noreturn)
        );
    }
}

fn utf16(s: &str, out: &mut [u16]) {
    let mut i = 0;
    for c in s.chars() {
        if i + 1 >= out.len() {
            break;
        }
        out[i] = c as u16;
        i += 1;
    }
    out[i] = 0;
}

/// Read every file under \\glimmer\\modules on the boot partition (sub-folders
/// included, up to 4 deep) into memory the kernel keeps, for example NVIDIA's
/// GSP firmware. Names are relative with '/', e.g. "nvidia/620.70.06/gsp_ga10x.bin".
fn load_modules(image: efi::Handle, bs: &efi::BootServices, out: *mut Module) -> usize {
    unsafe {
        let mut li: *mut core::ffi::c_void = core::ptr::null_mut();
        if (bs.handle_protocol)(image, &efi::LOADED_IMAGE_GUID, &mut li) != efi::SUCCESS {
            return 0;
        }
        let dev = (*(li as *mut efi::LoadedImage)).device;
        let mut fs: *mut core::ffi::c_void = core::ptr::null_mut();
        if (bs.handle_protocol)(dev, &efi::SIMPLE_FS_GUID, &mut fs) != efi::SUCCESS {
            return 0;
        }
        let fs = fs as *mut efi::SimpleFs;
        let mut root: *mut efi::File = core::ptr::null_mut();
        if ((*fs).open_volume)(fs, &mut root) != efi::SUCCESS {
            return 0;
        }
        let mut path = [0u16; 32];
        utf16("\\glimmer\\modules", &mut path);
        let mut dir: *mut efi::File = core::ptr::null_mut();
        let mut n = 0;
        if ((*root).open)(root, &mut dir, path.as_ptr(), 1, 0) == efi::SUCCESS {
            load_dir(bs, dir, &[], 0, out, &mut n);
            ((*dir).close)(dir);
        }
        ((*root).close)(root);
        n
    }
}

unsafe fn load_dir(bs: &efi::BootServices, dir: *mut efi::File, prefix: &[u8], depth: u32, out: *mut Module, n: &mut usize) {
    unsafe {
        let mut buf = [0u8; 1024];
        loop {
            let mut size = buf.len();
            if ((*dir).read)(dir, &mut size, buf.as_mut_ptr()) != efi::SUCCESS || size == 0 || *n >= MAX_MODULES {
                return;
            }
            let fsize = rd::<u64>(&buf, efi::FILE_INFO_SIZE) as usize;
            let is_dir = rd::<u64>(&buf, efi::FILE_INFO_ATTR) & efi::FILE_DIRECTORY != 0;
            let wname = buf.as_ptr().add(efi::FILE_INFO_NAME) as *const u16;
            // Full relative name: prefix + name (ASCII only).
            let mut name = [0u8; 64];
            let mut k = prefix.len().min(63);
            name[..k].copy_from_slice(&prefix[..k]);
            let mut j = 0;
            while *wname.add(j) != 0 && k < 63 {
                let c = *wname.add(j);
                name[k] = if c < 0x80 { c as u8 } else { b'?' };
                k += 1;
                j += 1;
            }
            let base = &name[prefix.len().min(63)..k];
            if base == b"." || base == b".." {
                continue;
            }
            let mut f: *mut efi::File = core::ptr::null_mut();
            if ((*dir).open)(dir, &mut f, wname, 1, 0) != efi::SUCCESS {
                continue;
            }
            if is_dir {
                if depth < 4 && k < 62 {
                    name[k] = b'/';
                    load_dir(bs, f, &name[..k + 1], depth + 1, out, n);
                }
            } else if fsize > 0 && fsize <= MAX_MODULE_BYTES {
                let mut m = Module { name, base: 0, len: fsize as u64 };
                if (bs.allocate_pages)(0, efi::LOADER_DATA, fsize.div_ceil(4096), &mut m.base) == efi::SUCCESS {
                    let mut got = fsize;
                    if ((*f).read)(f, &mut got, m.base as *mut u8) == efi::SUCCESS && got == fsize {
                        *out.add(*n) = m;
                        *n += 1;
                        serial("loader: module ");
                        serial(core::str::from_utf8(&name[..k]).unwrap_or("?"));
                        serial("\r\n");
                    }
                }
            }
            ((*f).close)(f);
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    log("loader panic", None);
    halt()
}
