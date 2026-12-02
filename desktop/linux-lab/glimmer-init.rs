// Glimmer kiosk lab: PID 1 plus the fixed services it starts.
//
// One static binary, dispatched by its first argument:
//   (PID 1)    mounts, loads signed modules, configures the lab network and starts:
//   bootd      root, narrow: arms the watchdog, checks health, blesses a trial boot
//   sshd       dropbear, public-key only, restricted maintenance shell
//   session    unprivileged uid 1000: Xorg + the Glimmer app, no OS login
//   maint      the maintenance account's shell over SSH (status only, no system shell)
use std::ffi::CString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

extern "C" {
    fn mount(src: *const i8, target: *const i8, fstype: *const i8, flags: u64, data: *const i8) -> i32;
    fn umount2(target: *const i8, flags: i32) -> i32;
    fn syscall(number: i64, ...) -> i64;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn close(fd: i32) -> i32;
    fn chown(path: *const i8, uid: u32, gid: u32) -> i32;
    fn setsid() -> i32;
    fn sethostname(name: *const i8, len: usize) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn sync();
    fn mknod(path: *const i8, mode: u32, dev: u64) -> i32;
    fn reboot(cmd: i32) -> i32;
}

const SESSION_UID: u32 = 1000;
const MAINT_UID: u32 = 1001;
const UPDATER_UID: u32 = 1002;
const RELEASES: &str = "/data/releases";
const UPDATES: &str = "/run/glimmer/updates"; // session <-> updater handshake
const KERNEL: &str = "6.8.0-142-generic";
const GPU_GID: u32 = 1004;
const GPU_PROBE_UID: u32 = 1005;
const BOOT_LOG: &str = "/run/glimmer/boot.log";
const ESP_LOG_COPY: &str = "/run/glimmer/esp-log.txt"; // \\EFI\\GLIMMER\\log.txt, copied at boot by bootd
const OS_INSTALL_MARK: &str = "/etc/glimmer/oneshot-os-install";
const OS_PAYLOAD: &str = "/payload/glimmer-os";
const EFI_GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const HOME: &str = "/run/glimmer/home";
const READY: &str = "/run/glimmer/home/ready";
const STATUS: &str = "/run/glimmer/status"; // written by bootd, readable by maintenance
const HEALTH_DEADLINE: Duration = Duration::from_secs(120);
const WATCHDOG_SECONDS: i32 = 30;

fn c(s: &str) -> CString { CString::new(s).unwrap() }

fn log(msg: &str) {
    // The console (serial in the VM, screen on hardware) plus a log file maintenance can read.
    if let Ok(mut f) = fs::OpenOptions::new().write(true).open("/dev/console") {
        let _ = writeln!(f, "[glimmer] {msg}");
    } else {
        eprintln!("[glimmer] {msg}");
    }
    if let Ok(mut f) = fs::OpenOptions::new().append(true).open(BOOT_LOG) {
        let _ = writeln!(f, "{msg}");
    }
}

fn test_fault() -> Option<String> {
    cmdline_flag("glimmer.test").or_else(|| fs::read_to_string("/etc/glimmer/test-fault").ok().map(|t| t.trim().to_string()))
}

fn cmdline_flag(name: &str) -> Option<String> {
    let line = fs::read_to_string("/proc/cmdline").unwrap_or_default();
    line.split_whitespace().find_map(|w| w.strip_prefix(&format!("{name}=")).map(str::to_string))
}

fn mount_fs(src: &str, target: &str, kind: &str, flags: u64, data: &str) -> bool {
    let _ = fs::create_dir_all(target);
    unsafe { mount(c(src).as_ptr(), c(target).as_ptr(), c(kind).as_ptr(), flags, c(data).as_ptr()) == 0 }
}

// ---------- PID 1 ----------

fn pid1() -> ! {
    const NOSUID: u64 = 2; const NODEV: u64 = 4; const NOEXEC: u64 = 8;
    mount_fs("proc", "/proc", "proc", NOSUID | NODEV | NOEXEC, "");
    mount_fs("sysfs", "/sys", "sysfs", NOSUID | NODEV | NOEXEC, "");
    mount_fs("devtmpfs", "/dev", "devtmpfs", NOSUID, "mode=0755");
    mount_fs("devpts", "/dev/pts", "devpts", NOSUID | NOEXEC, "gid=5,mode=620,ptmxmode=666");
    mount_fs("efivarfs", "/sys/firmware/efi/efivars", "efivarfs", NOSUID | NODEV | NOEXEC, "");
    mount_fs("tmpfs", "/run", "tmpfs", NOSUID | NODEV, "mode=0755");
    mount_fs("tmpfs", "/tmp", "tmpfs", NOSUID | NODEV, "mode=1777");
    let name = "glimmer";
    unsafe { sethostname(c(name).as_ptr(), name.len()); }
    let _ = fs::create_dir_all("/run/glimmer");
    if fs::write(BOOT_LOG, "").is_ok() {
        let _ = fs::set_permissions(BOOT_LOG, std::os::unix::fs::PermissionsExt::from_mode(0o644));
    }
    log("PID1 up: no OS login, Glimmer ID is the only user account surface.");

    if test_fault().as_deref() == Some("panic") {
        log("TEST FAULT: init exits on purpose to simulate a broken boot.");
        process::exit(1);
    }
    for m in fs::read_to_string("/etc/glimmer/modules").unwrap_or_default().lines().filter(|l| !l.trim().is_empty()) {
        load_module(m.trim());
    }
    gpu_nodes();
    network();
    if Path::new(OS_INSTALL_MARK).exists() {
        spawn(Command::new("/init").arg("sshd"), "sshd");
        os_install();
        loop { sleep(Duration::from_secs(3600)); }
    }
    if cmdline_flag("glimmer.mode").as_deref() == Some("install") {
        spawn(Command::new("/init").arg("sshd"), "sshd");
        install();
        loop { sleep(Duration::from_secs(3600)); }
    }
    sleep(Duration::from_secs(2)); // let USB input devices enumerate
    prepare_session_devices();
    data_partition();

    let me = "/init";
    spawn(Command::new(me).arg("bootd"), "bootd");
    if Path::new("/usr/libexec/vecadd_linux").exists() {
        spawn(Command::new(me).arg("gpucheck"), "gpucheck (one-shot)");
    }
    spawn(Command::new(me).arg("updated").uid(UPDATER_UID).gid(UPDATER_UID), "updated (uid 1002)");
    if test_fault().as_deref() == Some("nossh") {
        log("TEST FAULT: SSH service deliberately not started.");
    } else {
        spawn(Command::new(me).arg("sshd"), "sshd");
    }
    let mut session = start_session();
    let mut restarts = 0;
    loop {
        let mut status = 0;
        let pid = unsafe { waitpid(-1, &mut status, 0) };
        if pid > 0 && Some(pid as u32) == session && restarts < 5 {
            restarts += 1;
            log(&format!("Session exited (status {status}); restart {restarts}/5."));
            sleep(Duration::from_secs(2));
            session = start_session();
        } else if pid < 0 {
            sleep(Duration::from_secs(1));
        }
    }
}

fn spawn(cmd: &mut Command, label: &str) -> Option<u32> {
    match cmd.env_clear().env("PATH", "/usr/sbin:/usr/bin").stdin(Stdio::null()).spawn() {
        Ok(child) => { log(&format!("started {label} (pid {})", child.id())); Some(child.id()) }
        Err(e) => { log(&format!("could not start {label}: {e}")); None }
    }
}

fn start_session() -> Option<u32> {
    let tty = fs::OpenOptions::new().read(true).write(true).open("/dev/tty1");
    let mut cmd = Command::new("/init");
    cmd.arg("session").env_clear().uid(SESSION_UID).gid(SESSION_UID).current_dir(HOME);
    if let Ok(t) = tty { cmd.stdin(t); }
    unsafe {
        cmd.pre_exec(|| {
            setsid();
            ioctl(0, 0x540E, 0); // TIOCSCTTY: tty1 becomes the session's controlling tty
            Ok(())
        });
    }
    // setgroups([]) happens inside std when uid/gid are set; no supplementary groups.
    match cmd.spawn() {
        Ok(child) => { log(&format!("started unprivileged session uid {SESSION_UID} (pid {})", child.id())); Some(child.id()) }
        Err(e) => { log(&format!("could not start session: {e}")); None }
    }
}

fn load_module(rel: &str) {
    let path = format!("/lib/modules/{KERNEL}/{rel}");
    let name = Path::new(rel).file_stem().and_then(|s| s.to_str()).unwrap_or(rel).to_string();
    match fs::File::open(&path) {
        Ok(f) => {
            let rc = unsafe { syscall(313, f.as_raw_fd() as i64, c("").as_ptr(), 0i64) }; // finit_module
            let err = io::Error::last_os_error();
            if rc == 0 { log(&format!("module {name}: loaded (kernel verified its signature)")); }
            else if err.raw_os_error() == Some(17) { } // already loaded
            else { log(&format!("module {name}: not loaded ({err})")); }
        }
        Err(e) => log(&format!("module {name}: missing ({e})")),
    }
}

fn prepare_session_devices() {
    let _ = fs::create_dir_all(HOME);
    let mut owned = vec!["/run/glimmer/home".to_string(), "/dev/tty0".into(), "/dev/tty1".into(), "/dev/fb0".into()];
    for dir in ["/dev/dri", "/dev/input"] {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path().to_string_lossy().to_string();
                if p.contains("card") || p.contains("render") || p.contains("event") { owned.push(p); }
            }
        }
    }
    for p in owned {
        if Path::new(&p).exists() { unsafe { chown(c(&p).as_ptr(), SESSION_UID, SESSION_UID); } }
    }
    let _ = fs::set_permissions(HOME, std::os::unix::fs::PermissionsExt::from_mode(0o700));
}

fn data_partition() {
    let _ = fs::create_dir_all(UPDATES);
    unsafe { chown(c(UPDATES).as_ptr(), SESSION_UID, SESSION_UID); }
    let Some(dev) = partition_by_name("glimmer-data") else { log("data: no glimmer-data partition; live updates disabled"); return };
    if !mount_fs(&dev, "/data", "ext4", 2 | 4 | 8, "") {
        log(&format!("data: could not mount {dev}: {}", io::Error::last_os_error()));
        return;
    }
    for (dir, uid) in [("/data/incoming", MAINT_UID), (RELEASES, UPDATER_UID)] {
        let _ = fs::create_dir_all(dir);
        unsafe { chown(c(dir).as_ptr(), uid, uid); }
        let _ = fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
    log(&format!("data: {dev} mounted at /data (nosuid,nodev,noexec)"));
}

// ---- GPU device nodes (no udev): /dev/nvidia* for the gpu group ----

fn makedev(major: u64, minor: u64) -> u64 {
    ((major & 0xfffff000) << 32) | ((major & 0xfff) << 8) | ((minor & 0xffffff00) << 12) | (minor & 0xff)
}

fn gpu_nodes() {
    let Ok(gpus) = fs::read_dir("/proc/driver/nvidia/gpus") else { log("gpu: NVIDIA driver not active (no NVIDIA GPU, or the module did not load)"); return };
    let count = gpus.count() as u64;
    let devices = fs::read_to_string("/proc/devices").unwrap_or_default();
    let uvm = devices.lines().find_map(|l| l.strip_suffix(" nvidia-uvm").and_then(|n| n.trim().parse::<u64>().ok()));
    let mut nodes = vec![("/dev/nvidiactl".to_string(), 195, 255)];
    for i in 0..count { nodes.push((format!("/dev/nvidia{i}"), 195, i)); }
    if let Some(m) = uvm { nodes.push(("/dev/nvidia-uvm".into(), m, 0)); nodes.push(("/dev/nvidia-uvm-tools".into(), m, 1)); }
    for (path, major, minor) in &nodes {
        unsafe {
            mknod(c(path).as_ptr(), 0o020660, makedev(*major, *minor));
            chown(c(path).as_ptr(), 0, GPU_GID);
        }
        let _ = fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o660));
    }
    let version = fs::read_to_string("/proc/driver/nvidia/version").unwrap_or_default();
    log(&format!("gpu: {count} NVIDIA GPU(s); {}", version.lines().next().unwrap_or("").trim()));
}

// ---- network: static, from glimmer.net=IP/PREFIX,GATEWAY (default: QEMU user networking) ----

fn sockaddr(ip: [u8; 4]) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[0] = 2; // AF_INET
    s[4..8].copy_from_slice(&ip);
    s
}

fn ifreq(name: &str) -> [u8; 40] {
    let mut r = [0u8; 40];
    r[..name.len()].copy_from_slice(name.as_bytes());
    r
}

fn ipv4(text: &str) -> Option<[u8; 4]> {
    let parts: Vec<u8> = text.split('.').filter_map(|p| p.parse().ok()).collect();
    parts.try_into().ok()
}

fn network() {
    let spec = cmdline_flag("glimmer.net").unwrap_or("10.0.2.15/24,10.0.2.2".into());
    let (cidr, gw) = spec.split_once(',').unwrap_or((spec.as_str(), ""));
    let (ip, prefix) = cidr.split_once('/').unwrap_or((cidr, "24"));
    let (Some(ip), Some(gw), Ok(prefix)) = (ipv4(ip), ipv4(gw), prefix.parse::<u32>()) else { log(&format!("network: bad glimmer.net={spec}")); return };
    let mask = (u32::MAX.checked_shl(32 - prefix).unwrap_or(0)).to_be_bytes();
    if let Some(dns) = cmdline_flag("glimmer.dns") { let _ = fs::write("/etc/resolv.conf", format!("nameserver {dns}\n")); }
    let t = Instant::now();
    while !Path::new("/sys/class/net/eth0").exists() && t.elapsed() < Duration::from_secs(15) { sleep(Duration::from_millis(250)); }
    let fd = unsafe { socket(2, 2, 0) };
    if fd < 0 { log("network: no socket"); return; }
    let up = |name: &str| {
        let mut r = ifreq(name);
        unsafe { ioctl(fd, 0x8913, r.as_mut_ptr()); } // SIOCGIFFLAGS
        r[16] |= 1; // IFF_UP
        unsafe { ioctl(fd, 0x8914, r.as_mut_ptr()) == 0 } // SIOCSIFFLAGS
    };
    up("lo");
    let mut addr = ifreq("eth0");
    addr[16..32].copy_from_slice(&sockaddr(ip));
    let a = unsafe { ioctl(fd, 0x8916, addr.as_mut_ptr()) }; // SIOCSIFADDR
    let mut m = ifreq("eth0");
    m[16..32].copy_from_slice(&sockaddr(mask));
    unsafe { ioctl(fd, 0x891c, m.as_mut_ptr()); } // SIOCSIFNETMASK
    let ok = a == 0 && up("eth0");
    sleep(Duration::from_secs(2)); // link negotiation before the route
    let mut route = [0u8; 120]; // struct rtentry on x86-64
    route[8..24].copy_from_slice(&sockaddr([0, 0, 0, 0]));
    route[24..40].copy_from_slice(&sockaddr(gw));
    route[40..56].copy_from_slice(&sockaddr([0, 0, 0, 0]));
    route[56] = 1 | 2; // RTF_UP | RTF_GATEWAY
    let r = unsafe { ioctl(fd, 0x890B, route.as_mut_ptr()) }; // SIOCADDRT
    unsafe { close(fd); }
    log(&format!("network: eth0 {spec} {} {}", if ok { "up" } else { "FAILED" }, if r == 0 { "routed" } else { "no route" }));
}

// ---------- bootd: watchdog, health and boot blessing ----------

fn efivar(name: &str, guid: &str) -> Option<Vec<u8>> {
    fs::read(format!("/sys/firmware/efi/efivars/{name}-{guid}")).ok().filter(|v| v.len() > 4).map(|v| v[4..].to_vec())
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|u| *u != 0).collect();
    String::from_utf16_lossy(&units)
}

fn secure_boot() -> &'static str {
    match efivar("SecureBoot", EFI_GLOBAL_GUID).as_deref() {
        Some([1, ..]) => "enabled",
        Some(_) => "disabled",
        None => "unknown",
    }
}

fn ssh_healthy() -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&"127.0.0.1:22".parse().unwrap(), Duration::from_secs(3)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut banner = [0u8; 8];
    s.read_exact(&mut banner).is_ok() && &banner == b"SSH-2.0-"
}

fn session_healthy() -> bool {
    Path::new("/tmp/.X11-unix/X0").exists() && Path::new(READY).exists()
}

// Find a partition by its GPT name (the data partition).
fn partition_by_name(name: &str) -> Option<String> {
    gpt_find(|e| utf16(&e[56..128]) == name)
}

fn gpt_find(matches: impl Fn(&[u8]) -> bool) -> Option<String> {
    for disk in fs::read_dir("/sys/block").ok()?.flatten() {
        let name = disk.file_name().to_string_lossy().to_string();
        let Ok(mut dev) = fs::File::open(format!("/dev/{name}")) else { continue };
        let mut buf = vec![0u8; 512 * 34];
        if dev.read_exact(&mut buf).is_err() || &buf[512..520] != b"EFI PART" { continue; }
        let h = &buf[512..1024];
        let lba = u64::from_le_bytes(h[72..80].try_into().ok()?) as usize;
        let count = u32::from_le_bytes(h[80..84].try_into().ok()?) as usize;
        let size = u32::from_le_bytes(h[84..88].try_into().ok()?) as usize;
        if lba != 2 || size != 128 { continue; }
        for i in 0..count.min(128) {
            let e = &buf[1024 + i * 128..1024 + (i + 1) * 128];
            if e[0..16] != [0u8; 16] && matches(e) {
                let sep = if name.chars().last().map_or(false, |c| c.is_ascii_digit()) { "p" } else { "" };
                return Some(format!("/dev/{name}{sep}{}", i + 1));
            }
        }
    }
    None
}

// ---- A/B slots: GRUB reads /glimmer/grubenv on the ESP (slot_good, trial_slot, trial_tries) ----

const ESP_MOUNT: &str = "/run/esp";
const GRUBENV: &str = "/run/esp/glimmer/grubenv";

fn mount_esp() -> Result<(), String> {
    let dev = partition_by_name("glimmer-esp").ok_or("no glimmer-esp partition")?;
    let _ = fs::create_dir_all(ESP_MOUNT);
    if !mount_fs(&dev, ESP_MOUNT, "vfat", 2 | 4 | 8, "codepage=437,utf8=1,flush") {
        return Err(format!("could not mount {dev}: {}", io::Error::last_os_error()));
    }
    Ok(())
}

fn unmount_esp() { unsafe { sync(); umount2(c(ESP_MOUNT).as_ptr(), 0); } }

fn grubenv_read() -> Vec<(String, String)> {
    fs::read_to_string(GRUBENV).unwrap_or_default().lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

fn grubenv_get(env: &[(String, String)], key: &str) -> String {
    env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default()
}

// Rewrite the 1024-byte block in place so GRUB's save_env keeps working on the same sectors.
fn grubenv_write(vars: &[(&str, &str)]) -> Result<(), String> {
    let mut block = String::from("# GRUB Environment Block\n");
    for (k, v) in vars { block.push_str(&format!("{k}={v}\n")); }
    if block.len() > 1024 { return Err("grubenv too large".into()); }
    block.push_str(&"#".repeat(1024 - block.len()));
    let mut f = fs::OpenOptions::new().write(true).open(GRUBENV).map_err(|e| e.to_string())?;
    f.write_all(block.as_bytes()).and_then(|_| f.sync_all()).map_err(|e| e.to_string())
}

fn slot_state() -> (String, Vec<(String, String)>) {
    let slot = cmdline_flag("glimmer.slot").unwrap_or_default();
    let env = if mount_esp().is_ok() { let e = grubenv_read(); unmount_esp(); e } else { Vec::new() };
    (slot, env)
}

fn bless(slot: &str) -> Result<String, String> {
    mount_esp()?;
    let env = grubenv_read();
    let result = if grubenv_get(&env, "trial_slot") == slot && !slot.is_empty() {
        grubenv_write(&[("slot_good", slot), ("trial_slot", ""), ("trial_tries", "0"), ("trial_failed", "")])
            .map(|_| format!("slot {slot} is now the known-good slot"))
    } else {
        Ok(format!("slot {slot} was not a trial; nothing to bless"))
    };
    unmount_esp();
    result
}

// Copy the Glimmer OS kernel's log off the ESP so maintenance can read it without root.
fn esp_log_snapshot() {
    if mount_esp().is_err() { return; }
    let text = fs::read(format!("{ESP_MOUNT}/EFI/GLIMMER/log.txt"));
    unmount_esp();
    let body = match text {
        Ok(b) => b,
        Err(_) => b"(no \\EFI\\GLIMMER\\log.txt on the ESP)\n".to_vec(),
    };
    if fs::write(ESP_LOG_COPY, body).is_ok() {
        let _ = fs::set_permissions(ESP_LOG_COPY, std::os::unix::fs::PermissionsExt::from_mode(0o644));
    }
}

fn bootd() {
    esp_log_snapshot();
    let (slot, env) = slot_state();
    let trial = !slot.is_empty() && grubenv_get(&env, "trial_slot") == slot;
    let failed = grubenv_get(&env, "trial_failed");
    log(&format!("bootd: slot {}; Secure Boot {}; trial {}{}", if slot.is_empty() { "?" } else { &slot }, secure_boot(),
        if trial { "yes" } else { "no" }, if failed.is_empty() { String::new() } else { format!("; FELL_BACK: trial slot {failed} failed and was abandoned") }));
    let mut dog = fs::OpenOptions::new().write(true).custom_flags(0x80000).open("/dev/watchdog").ok();
    match &dog {
        Some(f) => {
            let mut t = WATCHDOG_SECONDS;
            unsafe { ioctl(f.as_raw_fd(), 0xC004_5706, &mut t as *mut i32); } // WDIOC_SETTIMEOUT
            log(&format!("bootd: hardware watchdog armed ({t}s)"));
        }
        None => log("bootd: NO watchdog device; a stuck system will not restart"),
    }
    let start = Instant::now();
    let mut healthy = false;
    loop {
        if healthy {
            // Blessed: keep the watchdog fed while this service runs; a hung system still resets.
            // Verifying a large bundle can outlast the watchdog timeout on a slow CPU, so the
            // poll runs on its own thread while this one keeps feeding the watchdog.
            std::thread::scope(|scope| {
                let poll = scope.spawn(|| boot_update_poll(&slot));
                while !poll.is_finished() {
                    if let Some(f) = dog.as_mut() { let _ = f.write_all(b"k"); }
                    sleep(Duration::from_secs(2));
                }
            });
            if let Some(f) = dog.as_mut() { let _ = f.write_all(b"k"); }
            sleep(Duration::from_secs(10));
            continue;
        }
        let (s, x) = (ssh_healthy(), session_healthy());
        if s && x {
            healthy = true;
            log(&format!("HEALTH_OK after {}s: Glimmer session up, SSH answering", start.elapsed().as_secs()));
            let outcome = match bless(&slot) {
                Ok(m) => format!("BOOT_BLESSED: {m}"),
                Err(e) => format!("BLESS_FAILED: {e}"),
            };
            log(&outcome);
            let _ = fs::write(STATUS, format!("health=ok\nslot={slot}\n{outcome}\n"));
        }
        if trial && !healthy && start.elapsed() > HEALTH_DEADLINE {
            log(&format!("HEALTH_FAILED: session={x} ssh={s}; trial boot not blessed; stopping watchdog pings so the machine restarts"));
            let _ = fs::write(STATUS, format!("health=failed\nslot={slot}\n"));
            // Still honor a firmware-setup request, so a stuck trial can be sent to the BIOS remotely.
            loop { firmware_setup_poll(); sleep(Duration::from_secs(10)); }
        }
        if let Some(f) = dog.as_mut() { let _ = f.write_all(b"k"); }
        sleep(Duration::from_secs(5));
    }
}

// ---- kernel/boot updates: signed bundle -> inactive slot -> trial boot with automatic fallback ----

fn verify_signed(raw: &[u8], work: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    if raw.len() < 64 + 1024 { return Err("bundle too small".into()); }
    let (sig, tar) = raw.split_at(64);
    let _ = fs::remove_dir_all(work);
    fs::create_dir_all(work).map_err(|e| e.to_string())?;
    fs::write(format!("{work}/sig"), sig).map_err(|e| e.to_string())?;
    fs::write(format!("{work}/tar"), tar).map_err(|e| e.to_string())?;
    let ok = Command::new("/usr/bin/openssl")
        .args(["pkeyutl", "-verify", "-pubin", "-inkey", "/etc/glimmer/release-pub.pem", "-rawin", "-in", &format!("{work}/tar"), "-sigfile", &format!("{work}/sig")])
        .env_clear().stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    let _ = fs::remove_dir_all(work);
    if !ok { return Err("signature does not match the release controller key".into()); }
    untar(tar)
}

// Ask the firmware to open its setup screen on the next boot (EFI_OS_INDICATIONS_BOOT_TO_FW_UI),
// the same variable `systemctl reboot --firmware-setup` writes.
fn request_firmware_setup() -> Result<(), String> {
    let supported = efivar("OsIndicationsSupported", EFI_GLOBAL_GUID).unwrap_or_default();
    if supported.first().map_or(true, |b| b & 1 == 0) { return Err("this firmware does not offer boot-to-setup".into()); }
    let path = format!("/sys/firmware/efi/efivars/OsIndications-{EFI_GLOBAL_GUID}");
    let mut value = efivar("OsIndications", EFI_GLOBAL_GUID).map(|v| { let mut b = [0u8; 8]; for (i, x) in v.iter().take(8).enumerate() { b[i] = *x; } u64::from_le_bytes(b) }).unwrap_or(0);
    value |= 1;
    if let Ok(f) = fs::File::open(&path) {
        // efivarfs marks existing variables immutable; clear that flag before rewriting.
        let mut flags: i32 = 0;
        unsafe {
            ioctl(f.as_raw_fd(), 0x8008_6601, &mut flags as *mut i32); // FS_IOC_GETFLAGS
            flags &= !0x10; // FS_IMMUTABLE_FL
            ioctl(f.as_raw_fd(), 0x4008_6602, &mut flags as *mut i32); // FS_IOC_SETFLAGS
        }
    }
    let mut data = 7u32.to_le_bytes().to_vec(); // non-volatile, boot service and runtime access
    data.extend_from_slice(&value.to_le_bytes());
    fs::OpenOptions::new().write(true).create(true).open(&path).and_then(|mut f| f.write_all(&data)).map_err(|e| format!("write OsIndications: {e}"))?;
    let back = efivar("OsIndications", EFI_GLOBAL_GUID).unwrap_or_default();
    if back.first().map_or(true, |b| b & 1 == 0) { return Err("OsIndications did not read back with the setup bit".into()); }
    Ok(())
}

fn boot_update_poll(slot: &str) {
    firmware_setup_poll();
    let path = "/data/incoming/boot.bundle";
    if !Path::new(path).exists() { return; }
    let outcome = stage_boot(path, slot);
    let _ = fs::remove_file(path);
    match outcome {
        Ok(next) => {
            log(&format!("BOOT_UPDATE_STAGED: verified kernel/initrd written to slot {next}; rebooting into it as a trial (2 tries, then automatic fallback to {slot})"));
            sleep(Duration::from_secs(3));
            unsafe { sync(); reboot(0x01234567); }
        }
        Err(e) => log(&format!("BOOT_UPDATE_REJECTED: {e}")),
    }
}

fn firmware_setup_poll() {
    let fw = "/data/incoming/firmware-setup";
    if Path::new(fw).exists() {
        let _ = fs::remove_file(fw);
        match request_firmware_setup() {
            Ok(()) => {
                log("FIRMWARE_SETUP: OsIndications set; rebooting straight into the firmware setup screen in 3s");
                sleep(Duration::from_secs(3));
                unsafe { sync(); reboot(0x01234567); }
            }
            Err(e) => log(&format!("FIRMWARE_SETUP_FAILED: {e}")),
        }
    }
}

/// Writes to `tmp`, flushes it to disk, then renames it into place, so a reset can never leave a
/// half-written bundle under the final name.
fn write_durably(tmp: &str, data: &[u8], dest: &str) -> io::Result<()> {
    let mut f = fs::File::create(tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(tmp, dest)?;
    if let Some(dir) = Path::new(dest).parent() { fs::File::open(dir)?.sync_all()?; }
    Ok(())
}

fn stage_boot(path: &str, slot: &str) -> Result<String, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let files = verify_signed(&raw, "/run/glimmer/bootwork")?;
    let get = |n: &str| files.iter().find(|(f, _)| f == n).map(|(_, d)| d.clone());
    let manifest = String::from_utf8_lossy(&get("MANIFEST").ok_or("no MANIFEST")?).to_string();
    let field = |k: &str| manifest.lines().find_map(|l| l.strip_prefix(&format!("{k}=")).map(str::to_string));
    if field("compat").as_deref() != Some("glimmer-boot-1") { return Err("not a boot bundle".into()); }
    let generation: u64 = field("generation").and_then(|g| g.parse().ok()).ok_or("bad generation")?;
    let highest: u64 = fs::read_to_string("/data/boot-highest").ok().and_then(|t| t.trim().parse().ok()).unwrap_or(1);
    if generation <= highest { return Err(format!("boot generation {generation} is not newer than {highest} (stale or replayed)")); }
    let (kernel, initrd) = (get("vmlinuz").ok_or("no vmlinuz")?, get("initrd").ok_or("no initrd")?);
    let next = if slot == "a" { "b" } else { "a" };
    mount_esp()?;
    let result = (|| -> Result<(), String> {
        let dir = format!("{ESP_MOUNT}/glimmer/{next}");
        let _ = fs::create_dir_all(&dir);
        for (name, data) in [("vmlinuz", &kernel), ("initrd", &initrd)] {
            fs::write(format!("{dir}/{name}"), data).map_err(|e| e.to_string())?;
        }
        unsafe { sync(); }
        for (name, data) in [("vmlinuz", &kernel), ("initrd", &initrd)] {
            if fs::read(format!("{dir}/{name}")).map_err(|e| e.to_string())? != *data { return Err(format!("{name} did not read back intact")); }
        }
        fs::write("/data/boot-highest", generation.to_string()).map_err(|e| e.to_string())?;
        grubenv_write(&[("slot_good", slot), ("trial_slot", next), ("trial_tries", "2"), ("trial_failed", "")])
    })();
    unmount_esp();
    result.map(|_| next.to_string())
}

// ---- installer: only ever writes to the one disk named on the kernel command line ----

fn sysfs(path: String) -> String { fs::read_to_string(path).unwrap_or_default().trim().to_string() }

fn run(prog: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(prog).args(args).env_clear().env("PATH", "/usr/sbin:/usr/bin").stdin(Stdio::null()).output().map_err(|e| format!("{prog}: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    for line in text.lines().filter(|l| !l.trim().is_empty()).take(20) { log(&format!("  {prog}: {line}")); }
    if out.status.success() { Ok(()) } else { Err(format!("{prog} failed ({})", out.status)) }
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<u64> {
    let mut n = 0;
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)?.flatten() {
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() { n += copy_tree(&e.path(), &to)?; } else { n += fs::copy(e.path(), &to)?; }
    }
    Ok(n)
}

fn same_tree(src: &Path, dst: &Path) -> Result<(), String> {
    for e in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let to = dst.join(e.file_name());
        if e.file_type().map_err(|e| e.to_string())?.is_dir() { same_tree(&e.path(), &to)?; }
        else if fs::read(e.path()).map_err(|e| e.to_string())? != fs::read(&to).map_err(|e| format!("{}: {e}", to.display()))? {
            return Err(format!("{} differs after copy", to.display()));
        }
    }
    Ok(())
}

fn install() {
    let want_serial = cmdline_flag("glimmer.install.serial").unwrap_or_default();
    let want_model = cmdline_flag("glimmer.install.model").unwrap_or_default();
    log(&format!("INSTALLER: target must have serial {want_serial:?} and a model containing {want_model:?}; every other disk is left alone"));
    sleep(Duration::from_secs(5)); // let NVMe controllers enumerate
    let mut matches = Vec::new();
    for e in fs::read_dir("/sys/block").into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("loop") || name.starts_with("ram") { continue; }
        let serial = sysfs(format!("/sys/block/{name}/device/serial"));
        let model = sysfs(format!("/sys/block/{name}/device/model"));
        let gb = sysfs(format!("/sys/block/{name}/size")).parse::<u64>().unwrap_or(0) * 512 / 1_000_000_000;
        let hit = !want_serial.is_empty() && !want_model.is_empty() && serial == want_serial && model.contains(&want_model);
        log(&format!("INSTALLER: disk {name}: model {model:?} serial {serial:?} {gb} GB -> {}", if hit { "TARGET" } else { "untouched" }));
        if hit { matches.push(name); }
    }
    if matches.len() != 1 {
        log(&format!("INSTALL_REFUSED: {} disks matched; need exactly one. Nothing was written.", matches.len()));
        return;
    }
    let disk = format!("/dev/{}", matches[0]);
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    if mounts.lines().any(|l| l.starts_with(&disk)) { log(&format!("INSTALL_REFUSED: {disk} is mounted")); return; }
    let sep = if disk.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
    let (esp, data) = (format!("{disk}{sep}1"), format!("{disk}{sep}2"));
    let steps = || -> Result<(), String> {
        let layout = "label: gpt\nsize=1GiB, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=\"glimmer-esp\"\ntype=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name=\"glimmer-data\"\n";
        fs::write("/run/glimmer/layout.sfdisk", layout).map_err(|e| e.to_string())?;
        let out = Command::new("/usr/sbin/sfdisk").args(["--wipe", "always", "--wipe-partitions", "always", &disk])
            .stdin(fs::File::open("/run/glimmer/layout.sfdisk").map_err(|e| e.to_string())?).env_clear().output().map_err(|e| e.to_string())?;
        for line in String::from_utf8_lossy(&out.stdout).lines().chain(String::from_utf8_lossy(&out.stderr).lines()).filter(|l| !l.trim().is_empty()).take(30) { log(&format!("  sfdisk: {line}")); }
        if !out.status.success() { return Err("sfdisk failed".into()); }
        let t = Instant::now();
        while !(Path::new(&esp).exists() && Path::new(&data).exists()) && t.elapsed() < Duration::from_secs(20) { sleep(Duration::from_millis(250)); }
        run("/usr/sbin/mkfs.vfat", &["-F", "32", "-n", "GLIMMER", &esp])?;
        run("/usr/sbin/mkfs.ext4", &["-F", "-q", "-L", "glimmer-data", "-E", "lazy_itable_init=1,lazy_journal_init=1,nodiscard,root_owner=0:0", &data])?;
        let _ = fs::create_dir_all("/run/target");
        if !mount_fs(&esp, "/run/target", "vfat", 2 | 4 | 8, "codepage=437,utf8=1") { return Err(format!("mount {esp}: {}", io::Error::last_os_error())); }
        let copied = copy_tree(Path::new("/payload/esp"), Path::new("/run/target")).map_err(|e| e.to_string());
        unsafe { sync(); umount2(c("/run/target").as_ptr(), 0); }
        log(&format!("INSTALLER: copied {} MB to {esp}", copied? >> 20));
        if !mount_fs(&esp, "/run/target", "vfat", 1 | 2 | 4 | 8, "codepage=437,utf8=1") { return Err("remount for verify failed".into()); }
        let same = same_tree(Path::new("/payload/esp"), Path::new("/run/target"));
        unsafe { umount2(c("/run/target").as_ptr(), 0); }
        same?;
        log("INSTALLER: every file read back from disk matches the payload");
        run("/usr/bin/efibootmgr", &["--create", "--disk", &disk, "--part", "1", "--label", "Glimmer", "--loader", "\\EFI\\glimmer\\shimx64.efi"])?;
        Ok(())
    };
    match steps() {
        Ok(()) => {
            log(&format!("INSTALL_DONE: Glimmer installed on {disk}; firmware boot entry added first; rebooting in 15s"));
            sleep(Duration::from_secs(15));
            unsafe { sync(); reboot(0x01234567); }
        }
        Err(e) => log(&format!("INSTALL_FAILED: {e}")),
    }
}

// ---- one-shot: add the Glimmer OS boot entry, boot it once, then come back here ----

fn capture(prog: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(prog).args(args).env_clear().env("PATH", "/usr/sbin:/usr/bin").stdin(Stdio::null()).output().map_err(|e| format!("{prog}: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    if out.status.success() { Ok(text) } else { Err(format!("{prog} {} failed ({}): {}", args.join(" "), out.status, text.trim())) }
}

fn boot_entries(listing: &str, label: &str) -> Vec<String> {
    listing.lines().filter_map(|l| {
        let (head, rest) = l.split_once(' ')?;
        let num = head.strip_prefix("Boot")?.trim_end_matches('*');
        (num.len() == 4 && rest.split('\t').next()?.trim() == label).then(|| num.to_string())
    }).collect()
}

fn os_install() {
    log("OS_INSTALL: one-shot Glimmer OS install starting (slot A/B kernels and the Glimmer entry are left alone)");
    let steps = || -> Result<String, String> {
        mount_esp()?;
        let esp = |rel: &str| Path::new(ESP_MOUNT).join(rel);
        let staged = (|| -> Result<(), String> {
            // This one-shot slot must never boot again: back to the known-good slot, no trial.
            let env = grubenv_read();
            let good = match grubenv_get(&env, "slot_good") { g if g.is_empty() => "a".to_string(), g => g };
            grubenv_write(&[("slot_good", &good), ("trial_slot", ""), ("trial_tries", "0"), ("trial_failed", "")])?;
            log(&format!("OS_INSTALL: grubenv reset to slot_good={good} with no trial"));
            let sb = secure_boot();
            if sb != "disabled" { return Err(format!("Secure Boot is {sb}; the Glimmer OS loader is unsigned, so nothing was installed")); }
            let src = Path::new(OS_PAYLOAD);
            fs::create_dir_all(esp("EFI/GLIMMER-OS")).map_err(|e| e.to_string())?;
            fs::copy(src.join("EFI/BOOT/BOOTX64.EFI"), esp("EFI/GLIMMER-OS/glimmer.efi")).map_err(|e| format!("copy loader: {e}"))?;
            let n = copy_tree(&src.join("glimmer/modules"), &esp("glimmer/modules")).map_err(|e| format!("copy modules: {e}"))?;
            fs::create_dir_all(esp("EFI/GLIMMER")).map_err(|e| e.to_string())?;
            unsafe { sync(); }
            if fs::read(src.join("EFI/BOOT/BOOTX64.EFI")).ok() != fs::read(esp("EFI/GLIMMER-OS/glimmer.efi")).ok() { return Err("loader did not read back intact".into()); }
            same_tree(&src.join("glimmer/modules"), &esp("glimmer/modules"))?;
            log(&format!("OS_INSTALL: copied \\EFI\\GLIMMER-OS\\glimmer.efi and {} KB of \\glimmer\\modules; read back intact", n >> 10));
            Ok(())
        })();
        unmount_esp();
        staged?;
        let part = partition_by_name("glimmer-esp").ok_or("no glimmer-esp partition")?;
        let partnum = part.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect::<String>();
        let mut disk = part[..part.len() - partnum.len()].to_string();
        if disk.ends_with('p') && disk[..disk.len() - 1].ends_with(|c: char| c.is_ascii_digit()) { disk.pop(); }
        for old in boot_entries(&capture("/usr/bin/efibootmgr", &[])?, "Glimmer OS") {
            capture("/usr/bin/efibootmgr", &["-q", "-b", &old, "-B"])?;
            log(&format!("OS_INSTALL: removed old Glimmer OS entry Boot{old}"));
        }
        let before = capture("/usr/bin/efibootmgr", &[])?;
        let order: Vec<String> = before.lines().find_map(|l| l.strip_prefix("BootOrder: ")).unwrap_or("").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
        let made = capture("/usr/bin/efibootmgr", &["-c", "-d", &disk, "-p", &partnum, "-L", "Glimmer OS", "-l", "\\EFI\\GLIMMER-OS\\glimmer.efi"])?;
        let new = boot_entries(&made, "Glimmer OS").pop().ok_or("efibootmgr did not report the new entry")?;
        let mut last: Vec<String> = order.into_iter().filter(|n| *n != new).collect();
        last.push(new.clone());
        capture("/usr/bin/efibootmgr", &["-q", "-o", &last.join(",")])?;
        capture("/usr/bin/efibootmgr", &["-q", "-n", &new])?;
        let after = capture("/usr/bin/efibootmgr", &[])?;
        for line in after.lines().filter(|l| l.starts_with("Boot")) { log(&format!("  efibootmgr: {line}")); }
        Ok(new)
    };
    match steps() {
        Ok(entry) => log(&format!("OS_INSTALL_DONE: Boot{entry} \"Glimmer OS\" is last in BootOrder and set as BootNext; rebooting into it once in 10s")),
        Err(e) => log(&format!("OS_INSTALL_FAILED: {e}; rebooting to the known-good slot in 10s")),
    }
    sleep(Duration::from_secs(10));
    unsafe { sync(); reboot(0x01234567); }
}

// ---------- gpucheck: one-shot GPU compute probe; never affects health ----------

fn gpucheck() {
    log("vecadd: starting one-shot GPU compute check as uid 1005, group gpu (60 s limit, does not affect health)");
    let child = Command::new("/usr/libexec/vecadd_linux").env_clear().uid(GPU_PROBE_UID).gid(GPU_GID)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut ch = match child { Ok(c) => c, Err(e) => { log(&format!("vecadd: could not start: {e}")); return; } };
    let pipe = |r: Option<Box<dyn Read + Send>>| std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut r) = r { let _ = r.take(64 << 10).read_to_string(&mut text); }
        text
    });
    let out = pipe(ch.stdout.take().map(|x| Box::new(x) as Box<dyn Read + Send>));
    let err = pipe(ch.stderr.take().map(|x| Box::new(x) as Box<dyn Read + Send>));
    let start = Instant::now();
    let outcome = loop {
        match ch.try_wait() {
            Ok(Some(status)) => break format!("exited with {status} after {:.1}s", start.elapsed().as_secs_f32()),
            Ok(None) if start.elapsed() > Duration::from_secs(60) => {
                let _ = ch.kill(); let _ = ch.wait();
                break "KILLED after 60 s (SIGKILL)".to_string();
            }
            Ok(None) => sleep(Duration::from_millis(200)),
            Err(e) => break format!("wait failed: {e}"),
        }
    };
    for line in out.join().unwrap_or_default().lines().chain(err.join().unwrap_or_default().lines()) {
        log(&format!("vecadd: {line}"));
    }
    log(&format!("vecadd: {outcome}"));
}

// ---------- sshd ----------

fn sshd() {
    let err = Command::new("/usr/sbin/dropbear")
        .args(["-F", "-E", "-s", "-g", "-j", "-k", "-p", "22", "-r", "/etc/dropbear/dropbear_ed25519_host_key"])
        .exec();
    log(&format!("sshd: exec failed: {err}"));
}

// ---------- unprivileged session ----------

fn input_devices() -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/input") {
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if !n.starts_with("event") { continue; }
            let name = fs::read_to_string(e.path().join("device/name")).unwrap_or_default().trim().to_string();
            out.push((format!("/dev/input/{n}"), name));
        }
    }
    out.sort();
    out
}

fn session() {
    if unsafe { libc_getuid() } == 0 { eprintln!("session refuses to run as root"); return; }
    let mut conf = String::from("Section \"ServerFlags\"\n Option \"AutoAddDevices\" \"false\"\n Option \"DontVTSwitch\" \"true\"\nEndSection\nSection \"Extensions\"\n Option \"GLX\" \"Disable\"\nEndSection\n\
        Section \"Device\"\n Identifier \"card\"\n Driver \"modesetting\"\n Option \"kmsdev\" \"/dev/dri/card0\"\n Option \"AccelMethod\" \"none\"\nEndSection\n");
    let mut layout = String::from("Section \"ServerLayout\"\n Identifier \"glimmer\"\n");
    for (i, (dev, name)) in input_devices().iter().enumerate() {
        let lower = name.to_lowercase();
        let role = if lower.contains("keyboard") { "CoreKeyboard" } else if lower.contains("mouse") || lower.contains("tablet") { "CorePointer" } else { "SendCoreEvents" };
        conf += &format!("Section \"InputDevice\"\n Identifier \"in{i}\"\n Driver \"evdev\"\n Option \"Device\" \"{dev}\"\nEndSection\n");
        layout += &format!(" InputDevice \"in{i}\" \"{role}\"\n");
    }
    conf += &(layout + "EndSection\n");
    let conf_path = format!("{HOME}/xorg.conf");
    let _ = fs::remove_file("/tmp/.X11-unix/X0"); // stale socket from a previous session
    let _ = fs::remove_file(READY);
    let _ = fs::write(&conf_path, conf);
    let xorg = Command::new("/usr/lib/xorg/Xorg")
        .args([":0", "vt1", "-keeptty", "-novtswitch", "-nolisten", "tcp", "-noreset", "-config", &conf_path, "-logfile", &format!("{HOME}/Xorg.0.log")])
        .env_clear().env("HOME", HOME).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut xorg) = xorg else { log("session: Xorg would not start"); return };
    let t = Instant::now();
    while !Path::new("/tmp/.X11-unix/X0").exists() && t.elapsed() < Duration::from_secs(180) {
        if let Ok(Some(st)) = xorg.try_wait() { log(&format!("session: Xorg exited early ({st})")); dump_xorg_log(); return; }
        sleep(Duration::from_millis(250));
    }
    log(&format!("session: display ready in {}s", t.elapsed().as_secs()));
    let cache = format!("{HOME}/.cache/glimmer-desktop");
    let _ = fs::create_dir_all(&cache);
    let _ = fs::copy("/usr/share/glimmer/public-library.json", format!("{cache}/public-library.json"));
    supervise(&mut xorg);
    let _ = xorg.kill();
}

struct Instance { child: std::process::Child, build: String }

// The release new work should use: /data/releases/current, else the build in the image.
fn release_target() -> (String, String) {
    if let Ok(target) = fs::read_link(format!("{RELEASES}/current")) {
        let name = target.to_string_lossy().to_string();
        let dir = format!("{RELEASES}/{name}");
        if Path::new(&dir).join("app.py").exists() {
            return (name.trim_start_matches("gen-").to_string(), dir);
        }
    }
    ("1".into(), "/opt/glimmer".into())
}

fn launch(build: &str, dir: &str) -> Option<Instance> {
    let ready = format!("{HOME}/ready-{build}");
    let _ = fs::remove_file(&ready);
    Command::new("/usr/bin/python3")
        .args(["-E", "-s", &format!("{dir}/app.py"), "--kiosk"])
        .env_clear()
        .envs([("DISPLAY", ":0"), ("HOME", HOME), ("XDG_CACHE_HOME", &format!("{HOME}/.cache")), ("LANG", "C.UTF-8"),
               ("GLIMMER_READY_FILE", ready.as_str()), ("GLIMMER_BUILD", build)])
        .current_dir(dir).spawn().ok()
        .map(|child| Instance { child, build: build.to_string() })
}

fn wait_ready(inst: &mut Instance, limit: Duration) -> bool {
    let ready = format!("{HOME}/ready-{}", inst.build);
    let t = Instant::now();
    while t.elapsed() < limit {
        if Path::new(&ready).exists() { return true; }
        if let Ok(Some(_)) = inst.child.try_wait() { return false; }
        sleep(Duration::from_millis(250));
    }
    false
}

fn supervise(xorg: &mut std::process::Child) {
    let (build, dir) = release_target();
    let Some(mut active) = launch(&build, &dir) else { log("session: could not start the Glimmer app"); return };
    if wait_ready(&mut active, Duration::from_secs(120)) {
        let _ = fs::write(READY, "ready\n");
        let _ = fs::write(format!("{UPDATES}/active"), &active.build);
        log(&format!("session: Glimmer build {} on screen", active.build));
    }
    let mut failed: Vec<String> = Vec::new();
    let mut crashes = 0;
    loop {
        sleep(Duration::from_secs(2));
        if let Ok(Some(st)) = xorg.try_wait() { log(&format!("session: Xorg exited ({st})")); return; }
        if let Ok(Some(st)) = active.child.try_wait() {
            crashes += 1;
            log(&format!("session: build {} exited ({st}); restarting", active.build));
            let (b, d) = if crashes > 3 { ("1".to_string(), "/opt/glimmer".to_string()) } else { release_target() };
            match launch(&b, &d) { Some(i) => active = i, None => return }
            continue;
        }
        let (want, dir) = release_target();
        if want == active.build || failed.contains(&want) { continue; }
        // Route new work to the new build: start it beside the running one, switch only when it is ready.
        log(&format!("session: build {want} published; starting it beside build {}", active.build));
        let Some(mut next) = launch(&want, &dir) else { continue };
        if wait_ready(&mut next, Duration::from_secs(90)) {
            let old = std::mem::replace(&mut active, next);
            let mut old_child = old.child;
            let _ = old_child.kill(); let _ = old_child.wait();
            let _ = fs::write(format!("{UPDATES}/active"), &want);
            let _ = fs::write(format!("{UPDATES}/result"), format!("{want} ok\n"));
            log(&format!("LIVE_UPDATE: build {want} on screen, build {} closed, no reboot", old.build));
        } else {
            let _ = next.child.kill(); let _ = next.child.wait();
            let _ = fs::write(format!("{UPDATES}/result"), format!("{want} failed\n"));
            log(&format!("LIVE_UPDATE_FAILED: build {want} never became ready; build {} kept running", active.build));
            failed.push(want);
        }
    }
}

// ---------- updated: verify, stage and roll back app releases (uid 1002) ----------

fn ulog(msg: &str) {
    log(msg);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(format!("{RELEASES}/log")) {
        let _ = writeln!(f, "{msg}");
    }
}

fn untar(raw: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files = Vec::new();
    let mut pos = 0;
    while pos + 512 <= raw.len() {
        let h = &raw[pos..pos + 512];
        if h.iter().all(|b| *b == 0) { break; }
        let name = String::from_utf8_lossy(&h[..100]).trim_end_matches('\0').to_string();
        let size_text = String::from_utf8_lossy(&h[124..136]).trim_matches(|c: char| c == '\0' || c == ' ').to_string();
        let size = usize::from_str_radix(&size_text, 8).map_err(|_| "bad tar size")?;
        let kind = h[156];
        pos += 512;
        if pos + size > raw.len() { return Err("truncated tar".into()); }
        if kind == b'0' || kind == 0 {
            let ok = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && !name.starts_with('.');
            if !ok { return Err(format!("refusing file name {name:?}")); }
            files.push((name, raw[pos..pos + size].to_vec()));
        } else if kind != b'5' {
            return Err(format!("refusing non-regular entry {name:?}"));
        }
        pos += (size + 511) / 512 * 512;
    }
    Ok(files)
}

fn flip(target: &str) -> io::Result<()> {
    let tmp = format!("{RELEASES}/.current.tmp");
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, format!("{RELEASES}/current"))?; // atomic: new work sees old or new, never neither
    unsafe { sync(); }
    Ok(())
}

fn apply_bundle(path: &Path) -> Result<String, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if raw.len() < 64 + 1024 || raw.len() > 50 << 20 { return Err("bundle size out of range".into()); }
    let (sig, tar) = raw.split_at(64);
    let work = format!("{RELEASES}/.work");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    fs::write(format!("{work}/sig"), sig).map_err(|e| e.to_string())?;
    fs::write(format!("{work}/tar"), tar).map_err(|e| e.to_string())?;
    let verified = Command::new("/usr/bin/openssl")
        .args(["pkeyutl", "-verify", "-pubin", "-inkey", "/etc/glimmer/release-pub.pem", "-rawin", "-in", &format!("{work}/tar"), "-sigfile", &format!("{work}/sig")])
        .env_clear().stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
    if !verified { return Err("signature does not match the release controller key".into()); }
    let files = untar(tar)?;
    let manifest = files.iter().find(|(n, _)| n == "MANIFEST").map(|(_, d)| String::from_utf8_lossy(d).to_string()).ok_or("no MANIFEST")?;
    let field = |k: &str| manifest.lines().find_map(|l| l.strip_prefix(&format!("{k}=")).map(str::to_string));
    if field("compat").as_deref() != Some("glimmer-app-1") { return Err("incompatible release".into()); }
    let generation: u64 = field("generation").and_then(|g| g.parse().ok()).ok_or("bad generation")?;
    let highest: u64 = fs::read_to_string(format!("{RELEASES}/highest")).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(1);
    if generation <= highest { return Err(format!("generation {generation} is not newer than {highest} (stale or replayed)")); }
    let name = format!("gen-{generation}");
    let dir = format!("{RELEASES}/{name}");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (n, d) in &files { fs::write(format!("{dir}/{n}"), d).map_err(|e| e.to_string())?; }
    let previous = fs::read_link(format!("{RELEASES}/current")).ok().map(|p| p.to_string_lossy().to_string());
    let _ = fs::remove_file(format!("{UPDATES}/result"));
    fs::write(format!("{RELEASES}/highest"), generation.to_string()).map_err(|e| e.to_string())?; // never retried
    flip(&name).map_err(|e| e.to_string())?;
    ulog(&format!("UPDATE_STAGED: signed generation {generation} is live for new work; waiting for the session canary"));
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(150) {
        let result = fs::read_to_string(format!("{UPDATES}/result")).unwrap_or_default();
        if result.trim() == format!("{generation} ok") { return Ok(format!("UPDATE_PROMOTED: generation {generation}")); }
        if result.trim() == format!("{generation} failed") { break; }
        sleep(Duration::from_secs(1));
    }
    match &previous {
        Some(p) => flip(p).map_err(|e| e.to_string())?,
        None => { let _ = fs::remove_file(format!("{RELEASES}/current")); }
    }
    Ok(format!("UPDATE_ROLLED_BACK: generation {generation} failed its canary; new work routes to {}", previous.unwrap_or("the built-in release".into())))
}

fn updated() {
    if !Path::new(RELEASES).exists() { log("updated: no data partition; idle"); loop { sleep(Duration::from_secs(3600)); } }
    log("updated: watching /data/incoming for signed bundles");
    let mut seen = None;
    loop {
        sleep(Duration::from_secs(2));
        let bundle = Path::new("/data/incoming/bundle");
        let Ok(meta) = fs::metadata(bundle) else { continue };
        let stamp = (meta.modified().ok(), meta.len());
        if Some(stamp) == seen { continue; }
        seen = Some(stamp);
        match apply_bundle(bundle) {
            Ok(m) => ulog(&m),
            Err(e) => ulog(&format!("UPDATE_REJECTED: {e}")),
        }
    }
}

fn dump_xorg_log() {
    if let Ok(t) = fs::read_to_string(format!("{HOME}/Xorg.0.log")) {
        for line in t.lines().filter(|l| l.contains("(EE)") || l.contains("Fatal")) { log(&format!("Xorg: {line}")); }
    }
}

extern "C" { #[link_name = "getuid"] fn libc_getuid() -> u32; }

// ---------- /bin/sh shim ----------
// Xorg compiles its keymap through popen("/bin/sh -c ..."). There is no system
// shell in the image: this shim splits the quoted words and runs xkbcomp only.

fn shell_words(line: &str) -> Vec<String> {
    let (mut words, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for ch in line.chars() {
        match (quote, ch) {
            (None, '"') | (None, '\'') => { quote = Some(ch); any = true; }
            (Some(q), c) if c == q => quote = None,
            (None, c) if c.is_whitespace() => { if any { words.push(std::mem::take(&mut cur)); any = false; } }
            (_, c) => { cur.push(c); any = true; }
        }
    }
    if any { words.push(cur); }
    words
}

fn keymap_shim(args: &[String]) {
    let words = if args.first().map(String::as_str) == Some("-c") { shell_words(args.get(1).map(String::as_str).unwrap_or("")) } else { vec![] };
    if words.first().map(String::as_str) != Some("/usr/bin/xkbcomp") {
        eprintln!("sh: only the X keymap compiler may run here");
        process::exit(126);
    }
    let err = Command::new(&words[0]).args(&words[1..]).exec();
    eprintln!("sh: {err}");
    process::exit(127);
}

// ---------- maintenance shell (SSH) ----------

fn maint(args: &[String]) {
    let run = |cmd: &str| -> bool {
        match cmd.trim() {
            "status" => {
                let entry = format!("slot-{}", cmdline_flag("glimmer.slot").unwrap_or("?".into()));
                let up = fs::read_to_string("/proc/uptime").unwrap_or_default();
                let health = fs::read_to_string(STATUS).unwrap_or("health=pending\n".into());
                let active = fs::read_to_string(format!("{UPDATES}/active")).unwrap_or("?".into());
                let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
                println!("host=glimmer entry={entry} secure_boot={} uptime_s={} boot_id={}\n{}\napp_build={}",
                    secure_boot(), up.split('.').next().unwrap_or("?"), boot_id.trim(), health.trim_end(), active.trim());
                let dmi = |f: &str| sysfs(format!("/sys/class/dmi/id/{f}"));
                println!("board={} {} (BIOS {} {})", dmi("board_vendor"), dmi("board_name"), dmi("bios_vendor"), dmi("bios_version"));
                let log = fs::read_to_string(format!("{RELEASES}/log")).unwrap_or_default();
                for line in log.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev() { println!("update_log: {line}"); }
                true
            }
            "help" => { println!("Commands: status, log, esp-log, gpu, firmware-setup (restart into BIOS setup), stage-update (signed app bundle on stdin), stage-boot (signed kernel bundle on stdin), help, exit. No system shell."); true }
            "log" => { print!("{}", fs::read_to_string(BOOT_LOG).unwrap_or_default()); true }
            "esp-log" => { print!("{}", fs::read_to_string(ESP_LOG_COPY).unwrap_or("(not read yet this boot)\n".into())); true }
            "gpu" => {
                match Command::new("/usr/bin/nvidia-smi").env_clear().status() {
                    Ok(_) => {}
                    Err(e) => println!("nvidia-smi: {e}"),
                }
                true
            }
            "firmware-setup" => {
                let ok = fs::write("/data/incoming/firmware-setup", "").is_ok();
                println!("{}", if ok { "requested: within 10 s the device sets the firmware's boot-to-setup flag and restarts into the BIOS setup screen (see log for FIRMWARE_SETUP)" } else { "could not request firmware setup" });
                true
            }
            "stage-boot" => {
                let mut raw = Vec::new();
                let n = io::stdin().lock().take(1 << 30).read_to_end(&mut raw).unwrap_or(0);
                let tmp = "/data/incoming/.boot.tmp";
                let ok = write_durably(tmp, &raw, "/data/incoming/boot.bundle").is_ok();
                println!("{}", if ok { format!("staged {n} bytes; the device verifies the signature, then trial-boots the new kernel with automatic fallback") } else { "could not stage the bundle".into() });
                true
            }
            "stage-update" => {
                let mut raw = Vec::new();
                let n = io::stdin().lock().take(50 << 20).read_to_end(&mut raw).unwrap_or(0);
                let tmp = "/data/incoming/.bundle.tmp";
                let ok = write_durably(tmp, &raw, "/data/incoming/bundle").is_ok();
                println!("{}", if ok { format!("staged {n} bytes; the device verifies the signature before using it") } else { "could not stage the bundle".into() });
                true
            }
            "exit" | "" => false,
            other => { println!("Unknown command: {other}"); true }
        }
    };
    if args.first().map(String::as_str) == Some("-c") {
        run(args.get(1).map(String::as_str).unwrap_or(""));
        return;
    }
    println!("Glimmer maintenance. Type help.");
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if !run(&line) { break; }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let prog = Path::new(&args[0]).file_name().and_then(|s| s.to_str()).unwrap_or("").trim_start_matches('-');
    if prog == "glimmer-maint" { return maint(&args[1..]); }
    if prog == "sh" { return keymap_shim(&args[1..]); }
    match args.get(1).map(String::as_str) {
        Some("bootd") => bootd(),
        Some("sshd") => sshd(),
        Some("session") => session(),
        Some("updated") => updated(),
        Some("gpucheck") => gpucheck(),
        _ if process::id() == 1 => pid1(),
        _ => { eprintln!("glimmer-init: run as PID 1, or bootd|sshd|session"); process::exit(64); }
    }
}
