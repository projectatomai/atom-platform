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
}

const SESSION_UID: u32 = 1000;
const MAINT_UID: u32 = 1001;
const UPDATER_UID: u32 = 1002;
const RELEASES: &str = "/data/releases";
const UPDATES: &str = "/run/glimmer/updates"; // session <-> updater handshake
const KERNEL: &str = "6.8.0-142-generic";
const MODULES: [&str; 3] = ["psmouse", "i6300esb", "nls_iso8859-1"];
const EFI_LOADER_GUID: &str = "4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";
const EFI_GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const HOME: &str = "/run/glimmer/home";
const READY: &str = "/run/glimmer/home/ready";
const STATUS: &str = "/run/glimmer/status"; // written by bootd, readable by maintenance
const HEALTH_DEADLINE: Duration = Duration::from_secs(120);
const WATCHDOG_SECONDS: i32 = 30;

fn c(s: &str) -> CString { CString::new(s).unwrap() }

fn log(msg: &str) {
    // The console is the serial port in the VM; keep every line greppable.
    if let Ok(mut f) = fs::OpenOptions::new().write(true).open("/dev/console") {
        let _ = writeln!(f, "[glimmer] {msg}");
    } else {
        eprintln!("[glimmer] {msg}");
    }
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
    log("PID1 up: no OS login, Glimmer ID is the only user account surface.");

    if cmdline_flag("glimmer.test").as_deref() == Some("panic") {
        log("TEST FAULT: init exits on purpose to simulate a broken boot.");
        process::exit(1);
    }
    for m in MODULES { load_module(m); }
    network();
    prepare_session_devices();
    data_partition();

    let me = "/init";
    spawn(Command::new(me).arg("bootd"), "bootd");
    spawn(Command::new(me).arg("updated").uid(UPDATER_UID).gid(UPDATER_UID), "updated (uid 1002)");
    if cmdline_flag("glimmer.test").as_deref() == Some("nossh") {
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

fn load_module(name: &str) {
    let path = format!("/lib/modules/{KERNEL}/{name}.ko");
    match fs::File::open(&path) {
        Ok(f) => {
            let rc = unsafe { syscall(313, f.as_raw_fd() as i64, c("").as_ptr(), 0i64) }; // finit_module
            if rc != 0 { log(&format!("module {name}: load failed ({})", io::Error::last_os_error())); }
            else { log(&format!("module {name}: loaded (kernel verified its signature)")); }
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

// ---- lab network: QEMU user networking (10.0.2.15/24 via 10.0.2.2) ----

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

fn network() {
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
    addr[16..32].copy_from_slice(&sockaddr([10, 0, 2, 15]));
    let a = unsafe { ioctl(fd, 0x8916, addr.as_mut_ptr()) }; // SIOCSIFADDR
    let mut mask = ifreq("eth0");
    mask[16..32].copy_from_slice(&sockaddr([255, 255, 255, 0]));
    unsafe { ioctl(fd, 0x891c, mask.as_mut_ptr()); } // SIOCSIFNETMASK
    let ok = a == 0 && up("eth0");
    let mut route = [0u8; 120]; // struct rtentry on x86-64
    route[8..24].copy_from_slice(&sockaddr([0, 0, 0, 0]));
    route[24..40].copy_from_slice(&sockaddr([10, 0, 2, 2]));
    route[40..56].copy_from_slice(&sockaddr([0, 0, 0, 0]));
    route[56] = 1 | 2; // RTF_UP | RTF_GATEWAY
    let r = unsafe { ioctl(fd, 0x890B, route.as_mut_ptr()) }; // SIOCADDRT
    unsafe { close(fd); }
    log(&format!("network: eth0 10.0.2.15/24 {} default route {}", if ok { "up" } else { "FAILED" }, if r == 0 { "set" } else { "missing" }));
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

fn guid_text(b: &[u8]) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{}",
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9],
        b[10..16].iter().map(|x| format!("{x:02x}")).collect::<String>())
}

// Find a partition by its GPT unique GUID (the ESP the loader came from).
fn esp_device(part_uuid: &str) -> Option<String> {
    gpt_find(|e| guid_text(&e[16..32]) == part_uuid)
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

fn bless() -> Result<String, String> {
    let Some(raw) = efivar("LoaderBootCountPath", EFI_LOADER_GUID) else {
        return Ok("not a trial boot; nothing to bless".into());
    };
    let counted = utf16(&raw).replace('\\', "/");
    let uuid = efivar("LoaderDevicePartUUID", EFI_LOADER_GUID).map(|v| utf16(&v).to_lowercase()).ok_or("no LoaderDevicePartUUID")?;
    let dev = esp_device(&uuid).ok_or("boot partition not found")?;
    if !mount_fs(&dev, "/run/esp", "vfat", 2 | 4 | 8, "codepage=437,utf8=1,flush") {
        return Err(format!("could not mount {dev}: {}", io::Error::last_os_error()));
    }
    let file = Path::new(&counted);
    let base = file.file_name().and_then(|n| n.to_str()).ok_or("bad path")?;
    let plus = base.rfind('+').ok_or("no counter in name")?;
    let blessed = format!("{}{}", &base[..plus], &base[base.rfind('.').unwrap_or(base.len())..]);
    let dir = Path::new("/run/esp").join(file.parent().unwrap().strip_prefix("/").unwrap_or(file.parent().unwrap()));
    let result = fs::rename(dir.join(base), dir.join(&blessed));
    unsafe { sync(); umount2(c("/run/esp").as_ptr(), 0); }
    result.map_err(|e| e.to_string())?;
    Ok(format!("{base} -> {blessed}"))
}

fn bootd() {
    let trial = efivar("LoaderBootCountPath", EFI_LOADER_GUID).map(|v| utf16(&v));
    let entry = efivar("LoaderEntrySelected", EFI_LOADER_GUID).map(|v| utf16(&v)).unwrap_or("?".into());
    log(&format!("bootd: entry {entry}; Secure Boot {}; trial {}", secure_boot(), trial.as_deref().unwrap_or("no")));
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
    let mut healthy_logged = false;
    loop {
        if healthy_logged {
            // Blessed: keep the watchdog fed while this service runs; a hung system still resets.
            if let Some(f) = dog.as_mut() { let _ = f.write_all(b"k"); }
            sleep(Duration::from_secs(10));
            continue;
        }
        let (s, x) = (ssh_healthy(), session_healthy());
        if s && x && !healthy_logged {
            healthy_logged = true;
            log(&format!("HEALTH_OK after {}s: Glimmer session up, SSH answering", start.elapsed().as_secs()));
            let outcome = match bless() {
                Ok(m) => format!("BOOT_BLESSED: {m}"),
                Err(e) => format!("BLESS_FAILED: {e}"),
            };
            log(&outcome);
            let _ = fs::write(STATUS, format!("health=ok\n{outcome}\n"));
        }
        let give_up = trial.is_some() && !healthy_logged && start.elapsed() > HEALTH_DEADLINE;
        if give_up {
            log(&format!("HEALTH_FAILED: session={x} ssh={s}; trial boot not blessed; stopping watchdog pings so the machine restarts"));
            loop { sleep(Duration::from_secs(60)); }
        }
        if let Some(f) = dog.as_mut() { let _ = f.write_all(b"k"); }
        sleep(Duration::from_secs(if healthy_logged { 10 } else { 5 }));
    }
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
                let entry = efivar("LoaderEntrySelected", EFI_LOADER_GUID).map(|v| utf16(&v)).unwrap_or("?".into());
                let up = fs::read_to_string("/proc/uptime").unwrap_or_default();
                let health = fs::read_to_string(STATUS).unwrap_or("health=pending\n".into());
                let active = fs::read_to_string(format!("{UPDATES}/active")).unwrap_or("?".into());
                let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
                println!("host=glimmer entry={entry} secure_boot={} uptime_s={} boot_id={}\n{}\napp_build={}",
                    secure_boot(), up.split('.').next().unwrap_or("?"), boot_id.trim(), health.trim_end(), active.trim());
                let log = fs::read_to_string(format!("{RELEASES}/log")).unwrap_or_default();
                for line in log.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev() { println!("update_log: {line}"); }
                true
            }
            "help" => { println!("Commands: status, stage-update (signed bundle on stdin), help, exit. No system shell."); true }
            "stage-update" => {
                let mut raw = Vec::new();
                let n = io::stdin().lock().take(50 << 20).read_to_end(&mut raw).unwrap_or(0);
                let tmp = "/data/incoming/.bundle.tmp";
                let ok = fs::write(tmp, &raw).and_then(|_| fs::rename(tmp, "/data/incoming/bundle")).is_ok();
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
        _ if process::id() == 1 => pid1(),
        _ => { eprintln!("glimmer-init: run as PID 1, or bootd|sshd|session"); process::exit(64); }
    }
}
