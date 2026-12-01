use std::io::{self, BufRead, Write};
use std::os::unix::process::CommandExt;
use std::process::{self, Command, Stdio};
use std::time::Duration;

extern "C" {
    fn getuid() -> u32;
    fn getgid() -> u32;
    fn setgroups(size: usize, list: *const u32) -> i32;
}

fn session() {
    if unsafe { getuid() != 65534 || getgid() != 65534 } {
        eprintln!("Lab session refused unexpected privileges.");
        return;
    }
    println!("Glimmer Lab / offline");
    println!("BOOT_OK: Rust session started; no OS login; unprivileged.");
    println!("This is a boot prototype. The Glimmer app and ID are not connected.");
    loop {
        print!("glimmer> ");
        let _ = io::stdout().flush();
        let mut bytes = Vec::new();
        let result = io::stdin().lock().take(257).read_until(b'\n', &mut bytes);
        match result {
            Ok(0) | Err(_) => break,
            Ok(_) if bytes.len() > 256 => { println!("Input too long."); break; }
            _ => match String::from_utf8_lossy(&bytes).trim() {
                "help" => println!("Commands: help, about. No system shell."),
                "about" => println!("Linux kernel, Rust init. No accounts or network."),
                "" => {},
                _ => println!("Unknown command. Type help."),
            },
        }
    }
}
use std::io::Read;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--session") {
        session();
        return;
    }
    if process::id() != 1 {
        eprintln!("This init only runs as PID 1 inside the lab guest.");
        process::exit(64);
    }
    // No account lookup or login, but the visible session cannot run as root.
    if unsafe { setgroups(0, std::ptr::null()) } != 0 {
        eprintln!("Could not drop supplementary groups; refusing to start the session.");
    } else {
        let result = Command::new("/init").arg("--session").env_clear().uid(65534).gid(65534)
            .stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit()).status();
        if let Err(e) = result { eprintln!("Unable to start lab session: {e}"); }
    }
    loop { std::thread::sleep(Duration::from_secs(60)); }
}
