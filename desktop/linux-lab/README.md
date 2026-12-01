# Linux desktop boot lab
An x86-64 virtual prototype, built on Gojira. Linux launches a small Rust PID 1, which starts an unprivileged local session without a login screen, passwd/shadow files, shell, storage drives, or networking. The console is a boot proof, not the Glimmer desktop itself. Glimmer identity belongs inside the app, with device-bound authentication for sync, wallet or sensitive changes rather than a system-wide account.

The VM deliberately has no disk. This directory contains no installer. Next: put the real offline Glimmer interface in the session, verify hardware input/display and recovery in a VM, then make a separately tested USB boot image without touching Ubuntu. No implication of Galaxy Tab compatibility. Background builds and privileged updates use fixed services, not general passwordless administrator access.

## Lab ISO
`make-live.sh VERIFIED_KERNEL VERIFIED_INITRAMFS NEW_OUTPUT.iso` builds a GRUB hybrid ISO and a SHA-256 manifest. On Gojira the resulting ISO booted from a virtual USB in both BIOS and non-Secure-Boot UEFI. No real disk, USB or firmware settings were changed. The ISO still opens the Rust prompt, not the graphical Glimmer app; it is not a permanent installer. Verify current hashes before a physical test. Use an explicitly identified spare USB only; do not select an internal disk or change firmware settings as part of this lab.

## Kiosk boot: Glimmer on screen, no OS login (VM-tested)
`build-kiosk.sh WORK MAINT_KEY.pub` builds a 41 MB initramfs: the static Rust `glimmer-init` as PID 1, Xorg, Python/Tk and the Glimmer Library app with an offline snapshot, and dropbear. There are no passwords and no system shell. `/bin/sh` is a shim that only runs the X keymap compiler.

- PID 1 (root) mounts, loads three Ubuntu-signed modules, configures the lab network and starts fixed services. It runs no user code.
- `session` (uid 1000) runs Xorg and the app full screen. It has no supplementary groups, and PID 1 hands it only the display, input and tty1 devices.
- `bootd` (root, narrow) arms the i6300esb watchdog (30 s) and checks that the Glimmer window is up and SSH answers. On a trial boot it renames the boot-counted UKI to its blessed name on the ESP. If health fails within 120 s it stops feeding the watchdog, so the machine restarts.
- `sshd`: dropbear, public key only, no forwarding. The `maint` account's shell answers `status`/`help` only.
- Glimmer ID is not wired into this boot yet. The app shows public guides only.

`make-signed-disk.sh WORK SCENARIO OUT.img` builds unified kernel images (systemd-stub, Ubuntu kernel, initramfs, cmdline) and an A/B ESP. The images and systemd-boot are signed with OVMF's snakeoil test key (`SB_KEY`/`SB_CERT`). A is `glimmer-1.efi`, the known-good image. B is `glimmer-2+2.efi`, a trial image with two tries. `run-recovery-tests.sh WORK` boots every scenario under enforcing Secure Boot firmware (OVMF snakeoil, q35, TCG):

| Scenario | Result on Gojira, 2026-12-01 |
|---|---|
| good | B booted, health OK in 5 s, renamed `glimmer-2+1-1.efi` → `glimmer-2.efi`. Key SSH `status` worked, the shell attempt was refused and password auth was denied. |
| boot-failure (init exits → panic) | B panicked twice; the loader then booted A, which came up healthy. The ESP shows `glimmer-2+0-2.efi`, so B is marked bad. |
| ssh-failure (sshd not started) | B showed the app but no SSH. Each try, bootd logged HEALTH_FAILED and stopped feeding the watchdog, and the watchdog reset the VM. After two tries A booted with SSH working. |
| unsigned UKI | Firmware refused: `Error loading \EFI\Linux\glimmer-2.efi: Access denied` |

Limits: the test key is not trusted by Gojira's firmware. A real install needs our own key enrolled (MOK or db), or a shim path. The lab network is static QEMU user networking. The watchdog is armed only once PID 1 runs, so a kernel that hangs before userspace relies on panic/softlockup reboot. On hardware, that needs the board's TCO watchdog. Nothing here touches a real disk.

## Live app updates without reboot (VM-tested)
The data partition `glimmer-data` holds `/data/incoming`, writable only by `maint`, and `/data/releases`, owned by the `updater` service (uid 1002).

- `release-controller.py` runs on the build host and holds the only Ed25519 release key. It exports the agent's commit with `git archive`, reruns the unit tests itself, writes a MANIFEST (generation, compat), signs the bundle and stages it over key-only SSH. Then it watches the device and appends the outcome to a ledger.
- On the device, `updated` checks the signature against the public key baked into the signed UKI. It refuses stale or replayed generations, unpacks only plain file names, and atomically points `current` at the new release.
- The session starts the new build beside the running one and closes the old window only once the new one reports ready. Otherwise it keeps the old build, and `updated` points `current` back.
- `live-update-test.sh` result (2026-12-01, one boot, same boot_id throughout): build 2 was promoted and is on screen. Build 3 is an agent commit that passed unit tests but crashes the UI; it was rolled back while build 2 kept running. A replay of build 2 was rejected as stale, and a tampered bundle was rejected for its signature.
- Kernel, loader and firmware changes don't use this path. They ship as a new trial UKI (`glimmer-N+2.efi`) and are blessed or rolled back by the next boot, as above.

Limits: on Gojira the agent and controller run as the same Unix user, and the controller key is a file. Production needs a separate account and a hardware-backed key. The agent's test run has no network sandbox, because unprivileged user namespaces are restricted on this Ubuntu host. Only the Python app is updatable this way so far. Services and a model server are not wired in yet.

## Installing on Gojira (vendor-signed boot chain, Secure Boot on)
Gojira's firmware only trusts Microsoft's keys, so the installed disk boots only vendor-signed code: shim (Microsoft-signed) → GRUB (Canonical-signed) → the Ubuntu 6.8.0-142 kernel (Canonical-signed). Under Secure Boot the kernel runs in lockdown and only loads Canonical-signed modules, including the NVIDIA 595.91.07 open modules. The initramfs that carries Glimmer is **not** signature-checked on this path; covering it needs our own key enrolled through MOK at the console.

- `build-kiosk.sh` now adds the real-hardware modules in dependency order (`/etc/glimmer/modules`: igc, nvme, xHCI, USB HID, iTCO watchdog, nvidia, nvidia-modeset, nvidia-uvm), the RTX GSP firmware, `nvidia-smi`/NVML, and the installer tools (sfdisk, mkfs.fat, mkfs.ext4, efibootmgr). PID 1 creates `/dev/nvidia*` for a `gpu` group and reads a static address from `glimmer.net=IP/PREFIX,GW` and `glimmer.dns=`. Its log is `/run/glimmer/boot.log`; maintenance SSH adds `log` and `gpu` (runs `nvidia-smi`).
- `make-installer.sh WORK "CMDLINE"` writes the ESP payload and an installer initrd (the Glimmer image plus the payload as a second archive). Slots `/glimmer/a` and `/glimmer/b` each hold a kernel and initrd; GRUB reads `/glimmer/grubenv` (`slot_good`, `trial_slot`, `trial_tries`). A trial slot gets two tries and GRUB then falls back on its own. `bootd` blesses a healthy trial by rewriting grubenv in place.
- Kernel updates: `maint stage-boot` takes a signed boot bundle (MANIFEST `compat=glimmer-boot-1`, `vmlinuz`, `initrd`). `bootd` checks the release-controller signature and the generation, writes the inactive slot, reads it back, sets the trial and reboots. App updates still go through `stage-update` with no reboot.
- Installer mode (`glimmer.mode=install`) writes only to the one disk whose serial equals `glimmer.install.serial` and whose model contains `glimmer.install.model`; with zero or several matches it refuses and writes nothing. It partitions (1 GiB ESP `glimmer-esp`, the rest ext4 `glimmer-data`), copies the payload, unmounts, remounts and compares every file, then adds a first-in-order `Glimmer` firmware entry and reboots. SSH runs during the install.
- `stage-gojira-install.sh DIR` (run with sudo on Gojira) checks Secure Boot, prints every NVMe disk with TARGET/untouched, verifies the installer hashes, copies the kernel and installer initrd to `/boot/glimmer-install`, adds a GRUB entry and arms it for the next boot only with `grub-reboot`, then restarts.

VM proof (`test-install-vm.py`, 2026-12-01, OVMF with Microsoft Secure Boot keys, NVMe target with serial 24456N802828 and three NVMe decoys with the Music, Games and Photos serials): the installer picked only the target, read every file back intact and added the boot entry; with the installer disk removed the firmware booted `Glimmer` through shim and GRUB, health and key SSH were OK and a shell was refused. A trial kernel whose init panics got two tries and GRUB fell back to slot a; a trial with no SSH was reset twice by the watchdog and fell back; a good trial was blessed and became the known-good slot. NVIDIA modules passed signature checks and reported no device (the VM has no GPU), so nvidia-smi is unproven until real hardware.

Real install on Gojira (2026-12-01): the installer wrote only the 8 TB WD. Glimmer booted through shim → GRUB → kernel with Secure Boot enabled, and loaded all 21 Canonical-signed modules, including NVIDIA 595.91.07. `nvidia-smi` sees the RTX 4090 (24564 MiB). The app session is healthy, key SSH works at 10.21.21.8, a shell is refused and password login is denied. Open items: no hardware watchdog appeared (iTCO_wdt loaded but no /dev/watchdog), so an SSH-only failure on hardware won't self-reset yet; the installer's wrong-serial refusal test was rerun with fresh firmware settings but was cut off by the real install; the screen was not checked remotely; Glimmer ID is not wired.
