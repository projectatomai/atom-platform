//! Glimmer kernel.
//!
//! Entered from the Glimmer loader (see `boot-abi`) in long mode, on the
//! higher-half address space, with interrupts off. There is no user
//! database, login or password anywhere in this kernel.

#![no_std]
#![no_main]

extern crate alloc;

#[macro_use]
pub mod kapi;
pub mod acpi;
pub mod arch;
pub mod drivers;
pub mod pci;
pub mod proc;
pub mod sched;
pub mod ui;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use boot_abi::BootInfo;
use core::panic::PanicInfo;
use kapi::mem;

const HEAP_BYTES: u64 = 64 << 20;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "sysv64" fn _start(info: &'static BootInfo) -> ! {
    kapi::serial::init();
    kapi::time::init(info.tsc_hz);
    if info.magic != boot_abi::MAGIC || info.version != boot_abi::VERSION {
        log!("boot info from an incompatible loader");
        arch::halt_forever();
    }
    log!("glimmer-kernel {}: running at {:#x}", env!("CARGO_PKG_VERSION"), _start as *const () as usize);
    unsafe {
        arch::init_gdt();
        arch::init_idt();
    }

    let ram = mem::init(info);
    mem::drop_identity_map();
    let heap = mem::alloc_frames(HEAP_BYTES / mem::PAGE, 2 << 20).expect("no memory for the kernel heap");
    unsafe { kapi::heap::HEAP.init(mem::phys_to_virt(heap) as *mut u8, HEAP_BYTES as usize) };
    log!("memory: {} MiB RAM, heap {} MiB, {} MiB free", ram >> 8, HEAP_BYTES >> 20, mem::free_pages() >> 8);

    kapi::uefi::init(info.runtime_services);
    let mut sb = [0u8; 1];
    log!(
        "uefi runtime services: {:#x}, SecureBoot read back from the kernel: {:?}",
        info.runtime_services,
        kapi::uefi::get_variable("SecureBoot", &kapi::uefi::GLOBAL_VARIABLE, &mut sb).map(|_| sb[0])
    );
    kapi::modules::init(info);
    kapi::modules::list(|name, len| log!("module: {} ({} bytes)", name, len));

    unsafe { arch::apic::init() };
    let per_10ms = kapi::time::start_tick();
    arch::interrupts_on();
    log!(
        "apic: {} id {}, timer {} ticks/10ms, tsc {} MHz",
        if arch::apic::x2apic() { "x2APIC" } else { "xAPIC" },
        arch::apic::id(),
        per_10ms,
        kapi::time::tsc_hz() / 1_000_000
    );

    let mut cpus = [0u32; 256];
    let ncpu = acpi::cpus(info.rsdp, &mut cpus);
    let mut brand = [0u8; 48];
    let cpu = String::from(arch::brand(&mut brand));
    log!("cpu: {} ({} logical CPUs in MADT)", cpu, ncpu);

    let ecam = acpi::ecam(info.rsdp);
    let devices = pci::scan(&ecam);
    let mut lines = Vec::new();
    for d in &devices {
        let v = pci::vendor_name(d.vendor);
        let l = format!("{:02x}:{:02x}.{}  {:04x}:{:04x}  {} {}", d.bus, d.dev, d.func, d.vendor, d.device, v, d.kind());
        log!("pci: {}", l);
        lines.push(l);
    }

    let mut gpu_lines = Vec::new();
    for d in &devices {
        if let Some(g) = drivers::nvidia::probe(d) {
            let name = drivers::nvidia::product(g.dev.device);
            log!("nvidia: {:04x}:{:04x} {} BAR0 {:#x}", g.dev.vendor, g.dev.device, name, g.bar0);
            log!("nvidia: PMC_BOOT_0 {:#010x} PMC_BOOT_42 {:#010x} chip {}", g.boot0, g.boot42, drivers::nvidia::chip_name(g.chipset));
            log!("nvidia: VRAM {} MiB, PCIe gen {} x{}", g.vram_mib, g.link.0, g.link.1);
            gpu_lines.push(format!("{} ({})", if name.is_empty() { "NVIDIA GPU" } else { name }, drivers::nvidia::chip_name(g.chipset)));
            gpu_lines.push(format!("BOOT_0 {:#010x}   BOOT_42 {:#010x}", g.boot0, g.boot42));
            if g.vram_mib > 0 {
                gpu_lines.push(format!("{} MiB video memory, PCIe gen {} x{}", g.vram_mib, g.link.0, g.link.1));
            }
            gpu_lines.push(String::from("Driver: identified, not yet initialized"));
        }
    }
    if gpu_lines.is_empty() {
        log!("nvidia: no NVIDIA GPU on this machine");
        gpu_lines.push(String::from("No NVIDIA GPU in this machine."));
        gpu_lines.push(String::from("Drawing through the firmware framebuffer."));
    }

    irq_self_test();
    sched::init();
    kapi::work::init();
    kapi::work::after(BOOT_DEADLINE_S * 1_000_000_000, boot_deadline, 0);
    sched_self_test();
    proc::init_clock();
    drivers::init(info, &devices); // also starts the other CPUs
    smp_sched_test();
    run_first_program(&devices, ncpu, ram);

    // Prove the timer interrupt is live before claiming boot is complete.
    let t0 = kapi::time::ticks();
    kapi::time::sleep_us(50_000);
    let ticked = kapi::time::ticks() - t0;
    log!("timer: {} ticks in 50 ms", ticked);

    let firmware: String =
        info.firmware_vendor.iter().take_while(|&&c| c != 0).map(|&c| char::from_u32(c as u32).unwrap_or('?')).collect();
    let fbi = info.framebuffer;
    let facts = ui::Facts {
        cpu,
        memory_mib: ram >> 8,
        display: format!("{} x {}", fbi.width, fbi.height),
        firmware,
        secure_boot: String::from(match info.secure_boot {
            1 => "on",
            0 => "off",
            _ => "not reported",
        }),
        gpu: gpu_lines,
        devices: lines,
    };
    if info.has_framebuffer == 1 {
        let mut fb = ui::fb::Fb::new(mem::phys_to_virt(fbi.base), fbi.width as usize, fbi.height as usize, fbi.stride as usize, fbi.format == 1);
        ui::draw(&mut fb, &facts);
        fb.present();
        log!("screen drawn");
    }
    log!("glimmer-kernel: boot complete");
    BOOTED.store(true, core::sync::atomic::Ordering::Release);
    if kapi::modules::get("test/panic").is_some() {
        panic!("test panic requested by the test/panic module");
    }
    sched::idle(drivers::poll)
}

static SELF_TEST: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Allocate a driver vector and send this CPU an interrupt on it: proves the
/// IDT, vector table, dispatch and EOI path that MSI/MSI-X interrupts use.
fn irq_self_test() {
    fn handler(ctx: usize) {
        SELF_TEST.fetch_add(ctx, core::sync::atomic::Ordering::SeqCst);
    }
    let Some(v) = kapi::irq::alloc_vector(handler, 7) else {
        log!("irq: no free vector");
        return;
    };
    arch::apic::send_ipi(arch::apic::id(), v, 0);
    kapi::time::sleep_us(1000);
    let got = SELF_TEST.load(core::sync::atomic::Ordering::SeqCst);
    log!("irq: vector {} self-test {}", v, if got == 7 { "delivered" } else { "FAILED" });
    kapi::irq::free_vector(v);
}

/// Run the Linux test programs the boot partition carries (/bin/hello is
/// static glibc, /bin/hello-dyn is dynamic with ld-linux and dlopen): the
/// end-to-end check of user mode, system calls and the Linux personality.
fn run_first_program(devices: &[pci::Device], ncpu: usize, ram_pages: u64) {
    for path in ["/bin/hello", "/bin/hello-dyn"] {
        if kapi::modules::get(&format!("root{}", path)).is_none() {
            continue;
        }
        let gpus = devices
            .iter()
            .filter(|d| d.vendor == 0x10de && d.class == 0x03)
            .map(|d| format!("{:04x}:{:02x}:{:02x}.{}", d.seg, d.bus, d.dev, d.func))
            .collect();
        let sys = linux_abi::vfs::SystemInfo { cpus: ncpu.max(1) as u32, mem_total_kb: ram_pages * 4, gpus };
        match proc::spawn(path, &[path, "from-glimmer"], sys) {
            Ok(pid) => {
                let code = proc::wait(pid);
                log!("proc: {} finished with code {} ({})", path, code, if code == 0 { "OK" } else { "FAILED" });
            }
            Err(e) => log!("proc: could not start {}: {}", path, e),
        }
    }
}

static WQ: sched::WaitQueue = sched::WaitQueue::new();
static FLAG: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Two threads, a sleep, a wait queue, deferred work and a timer (one
/// cancelled): the primitives drivers and the NVIDIA port build on.
fn sched_self_test() {
    use core::sync::atomic::Ordering::SeqCst;
    fn spinner(_: usize) {
        // Never yields: only preemption lets others run.
        let end = kapi::time::now_ns() + 30_000_000;
        while kapi::time::now_ns() < end {
            core::hint::spin_loop();
        }
        FLAG.fetch_add(1, SeqCst);
    }
    fn waiter(_: usize) {
        WQ.wait_while(|| FLAG.load(SeqCst) & 0x100 == 0);
        FLAG.fetch_add(0x10, SeqCst);
    }
    fn waker(_: usize) {
        sched::sleep_ms(20);
        FLAG.fetch_add(0x100, SeqCst);
        WQ.wake_all();
    }
    fn work(n: usize) {
        FLAG.fetch_add(n, SeqCst);
    }
    sched::spawn("spinner", spinner, 0);
    sched::spawn("waiter", waiter, 0);
    sched::spawn("waker", waker, 0);
    kapi::work::queue(work, 0x1000);
    kapi::work::after(30_000_000, work, 0x10000);
    let dead = kapi::work::after(40_000_000, work, 0x100000);
    let cancelled = kapi::work::cancel(dead);
    let t0 = kapi::time::now_ns();
    while FLAG.load(SeqCst) != 0x11111 && kapi::time::now_ns() - t0 < 500_000_000 {
        sched::sleep_ms(10);
    }
    let f = FLAG.load(SeqCst);
    log!(
        "sched: threads+preemption+wait queue+work+timers {} (flags {:#x}, cancel {}), {} ms",
        if f == 0x11111 && cancelled { "OK" } else { "FAILED" },
        f,
        cancelled,
        (kapi::time::now_ns() - t0) / 1_000_000
    );
}

static BOOTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
const BOOT_DEADLINE_S: u64 = 180;

/// If start-up stalls (a driver waiting forever, with interrupts still on),
/// restart so the machine falls back to its previous system.
fn boot_deadline(_: usize) {
    if !BOOTED.load(core::sync::atomic::Ordering::Acquire) {
        log!("boot did not complete within {} s; restarting", BOOT_DEADLINE_S);
        sched::sleep_ms(6000); // one more log save
        arch::restart();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    arch::interrupts_off();
    unsafe { kapi::serial::LOG_LOCK.force_unlock() };
    log!("PANIC: {}", info);
    log!("restarting in 8 seconds");
    arch::fatal_restart()
}

/// Every CPU runs scheduler threads: 2 spinning threads per CPU, each
/// records which CPUs it ran on and bumps a shared counter under a Mutex.
fn smp_sched_test() {
    use core::sync::atomic::{AtomicU64, Ordering::SeqCst};
    static SEEN: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);
    static COUNT: kapi::sync::Mutex<u64> = kapi::sync::Mutex::new(0);
    fn worker(_: usize) {
        let end = kapi::time::now_ns() + 60_000_000;
        while kapi::time::now_ns() < end {
            let i = arch::interrupts_enabled().then(|| {
                arch::interrupts_off();
                let i = arch::user::this_cpu().index;
                arch::interrupts_on();
                i
            });
            SEEN.fetch_or(1 << (i.unwrap_or(0) & 63), SeqCst);
            *COUNT.lock() += 1;
        }
        DONE.fetch_add(1, SeqCst);
    }
    let n = sched::cpu_count() as u64;
    let t0 = kapi::time::now_ns();
    for _ in 0..2 * n {
        sched::spawn("smp-test", worker, 0);
    }
    while DONE.load(SeqCst) < 2 * n && kapi::time::now_ns() - t0 < 2_000_000_000 {
        sched::sleep_ms(10);
    }
    let seen = SEEN.load(SeqCst).count_ones() as u64;
    log!(
        "sched: SMP {} ({} threads finished, ran on {} of {} CPUs, {} locked increments), {} ms",
        if DONE.load(SeqCst) == 2 * n && seen == n { "OK" } else { "FAILED" },
        DONE.load(SeqCst),
        seen,
        n,
        *COUNT.lock(),
        (kapi::time::now_ns() - t0) / 1_000_000
    );
}
