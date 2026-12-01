# Glimmer kernel

Glimmer's own operating system kernel, written in Rust from scratch. No Linux, no GRUB, no BusyBox. The firmware loads one signed file, `BOOTX64.EFI`, and from there everything is ours.

The Linux-based Glimmer in [`../linux-lab`](../linux-lab) stays installed on Gojira as the fallback until this kernel boots on Gojira and drives the RTX 4090.

## Layout and who owns what

| Path | What | Owner thread |
|---|---|---|
| `boot-abi/` | `BootInfo`: the loader → kernel hand-off (versioned) | Kernel core (lead) |
| `loader/` | Signed UEFI loader (`BOOTX64.EFI`) that carries the kernel ELF inside it | Kernel core (lead) |
| `kernel/src/main.rs`, `arch/`, `kapi/`, `sched/`, `proc/`, `acpi.rs`, `pci.rs` | Boot sequence, CPU, memory, interrupts, time, PCI, threads, processes, system-call entry | Kernel core (lead) |
| `kernel/src/drivers/<name>/` | NVMe, filesystem, xHCI/USB HID, Ethernet, TCP/IP, A/B updates, SMP bring-up | Hardware drivers |
| `kernel/src/drivers/nvidia/` | NVIDIA open driver port (`os_*`/`nv_*` layer, RM core link, GSP) | NVIDIA port |
| `kernel/src/ui/`, `../glimmer-ui/` (crate) | Glimmer interface: compositor, windows, text, input, the Glimmer app, passwordless sign-in. Framebuffer now, GPU later | Native interface |
| `linux-abi/` (crate) | Linux program loader and system calls for CUDA's closed libraries | CUDA |

Rules: change only your own paths; ask the lead for `kapi`, `arch`, `boot-abi` or `main.rs` changes. The one boot hook for drivers is `drivers::init(&BootInfo, &[pci::Device])`. Rebase on `main` before every push and run `tools/run-vm.sh` (it must reach `boot complete`).

## Build and test

```sh
tools/build.sh                       # kernel ELF + loader EFI, prints the .efi path
tools/run-vm.sh OUT                  # boot in QEMU q35 + OVMF; OUT/serial.log, OUT/screen.png
tools/run-vm.sh OUT secure           # signed with the OVMF test key, Secure Boot enforcing
tools/run-vm.sh OUT unsigned-secure  # must be refused by the firmware
```

## What works today (VM-tested, 2026-12-01)

| Step | Result |
|---|---|
| Loader | UEFI runs `BOOTX64.EFI`. It picks a display mode, finds ACPI, reads the Secure Boot state, measures the TSC against the firmware clock, copies the embedded kernel ELF to RAM, leaves firmware and builds page tables. One signature covers loader and kernel. |
| Address space | Kernel linked at `0xffffffff80000000` (`-mcmodel=kernel`, the same as NVIDIA's core). All physical memory at `0xffff800000000000 + phys`. The lower half is emptied at start-up for future processes. |
| CPU | Own GDT, TSS with a separate fault stack, IDT with an entry stub for all 256 vectors. |
| Memory | Frame allocator over free and reclaimed boot RAM, contiguous DMA buffers, MMIO mapping with cache types, 64 MiB locked heap. |
| Interrupts | Legacy PIC masked; local APIC (xAPIC, x2APIC when present) on; 100 Hz timer calibrated against the TSC (5 ticks in 50 ms). A driver vector allocated through `kapi::irq` received a self-sent interrupt: the same path MSI/MSI-X use. |
| PCI Express | ECAM from ACPI MCFG, capabilities, BAR sizing and mapping, MSI and MSI-X programming. |
| NVIDIA | For any NVIDIA display device: map BAR0, read chip (`PMC_BOOT_42`), VRAM and PCIe link. Not yet run on real hardware. |
| Firmware files | The loader reads `\glimmer\modules\**` from the boot partition; the kernel finds them by name (`kapi::modules::get`). |
| Threads | Preemptive scheduler on every CPU (8 of 8 in the VM): one shared run queue, a per-CPU idle thread and timer, reschedule and TLB-shootdown IPIs. A thread that never yields is preempted; sleep, wait queue wake-up, deferred work and timers (with cancel) pass the boot self-test, and 16 spinning threads sharing a Mutex ran on all 8 CPUs. |
| Linux programs | Unmodified glibc programs run in ring 3 and exit 0: static (`tools/hello.c`: printf, malloc, a pthread, floating point) and dynamic (`tools/hello-dyn.c` through `ld-linux`: dlopen libm, call it from a pthread). Own page tables per process, SYSCALL entry, SSE state per thread, futexes, clone, user faults end the process. |
| Firmware runtime | Runtime services moved to the direct map (`SetVirtualAddressMap`); the kernel read `SecureBoot=1` back through them. |
| Interface | The Glimmer screen with anti-aliased Inter text. |
| Secure Boot | Signed: boots with Secure Boot enforcing (`SecureBoot=1`). Unsigned: the firmware refuses it (`Access Denied`). |

Not yet: signals, fork/exec, writable files. Interrupts from devices all go to the boot CPU. x2APIC mode has not been exercised (the VM CPU has no x2APIC).

## Kernel API for drivers (`kernel/src/kapi`)

| Need | Call |
|---|---|
| DMA buffer (zeroed, contiguous) | `mem::dma_alloc(bytes, align) -> Option<Dma { virt, phys, len }>`, `mem::dma_free` |
| Raw frames | `mem::alloc_frames(pages, align)`, `mem::free_frames`, `mem::alloc_low_page()` (below 1 MiB, for SMP start-up) |
| Device registers | `mem::map_mmio(phys, len, Cache::Uncached / WriteCombining / WriteBack) -> virt`, or `pci::Device::map_bar(i, len, cache)` |
| Address conversion | `mem::phys_to_virt`, `mem::virt_to_phys` (direct-map addresses only) |
| PCI config | `Device::read32/write32/read16/write16`, `capability(id)`, `bar(i)`, `bar_size(i)`, `enable()` (memory decode + bus master) |
| Interrupts | `irq::alloc_vector(handler: fn(usize), ctx) -> Option<u8>`, then `Device::enable_msi(v)` or `enable_msix(entry, v)`; `irq::free_vector`. Handlers run with interrupts off; EOI is automatic. |
| Time | `time::now_ns()`, `time::sleep_us(us)` (busy wait), `time::ticks()` at `TICK_HZ` = 100 |
| Locking | `sync::SpinLock<T>` (disables interrupts while held) |
| Firmware files | `modules::get("nvidia/620.70.06/gsp_ga10x.bin") -> Option<&[u8]>`. The loader reads everything under `\glimmer\modules\` on the boot partition (sub-folders kept as `/` paths). Not yet hash-checked by the loader; GSP images are verified by the GPU itself. |
| Firmware variables, reset | `uefi::get_variable(name, guid, buf)`, `uefi::set_variable(name, guid, attrs, data)`, `uefi::reset(0 cold / 1 warm / 2 off)`. The loader moves runtime services into the direct map. |
| Threads | `sched::spawn(name, fn(usize), arg)`, `spawn_on(cpu, ...)` (pinned), `yield_now()`, `sleep_ms(ms)`, `exit()`, `current()`, `cpu_count()`, `WaitQueue::{wait_while(cond), wake_one, wake_all}`. Preemptive, 10 ms slices, threads move between CPUs. The boot thread becomes CPU 0's idle thread and must not block after start-up. `sched::tlb_shootdown(cr3)` after changing a live address space. `arch::user::this_cpu()` is the per-CPU block (interrupts off while using it). |
| Deferred work, timers | `work::queue(fn(usize), arg)` (safe from interrupts), `work::after(ns, fn, arg) -> TimerId`, `work::cancel(id)`. Callbacks run on the `worker` thread and may sleep. |
| Polling | `drivers::poll()` runs from the idle loop at least every tick (100 Hz). Never block in it. |
| Logging | `log!(...)`: serial, plus the in-memory console the interface can show |
| CPUs | `arch::apic::{id, send_ipi(apic_id, vector, mode)}` (mode 5 INIT, 6 start-up), `acpi::cpus(rsdp, &mut ids)` |

## Hardware drivers (`kernel/src/drivers/`, VM-tested 2026-12-01)

All drivers reach the kernel through `drivers/hal.rs` and are polled from `drivers::poll` for now (MSI-X next). One QEMU run with 4 CPUs, NVMe, xHCI and an igb NIC brings everything up together.

| Driver | Proven in the VM | Not yet / untested on Gojira |
|---|---|---|
| `smp/` | Every MADT CPU starts (8 of 8), own GDT/TSS/LAPIC, parallel work checksum | APs wait for `run_on()` work; they join the scheduler once it has per-CPU run queues |
| `usb/`, `input.rs` | xHCI, USB 2/3 ports, boot keyboard and mouse, hubs two levels deep, hot-plug/unplug, stall recovery. Interface reads `input::next()` | Firmware handoff path, report-protocol-only devices (some gaming mice, media keys), real USB 3 hubs |
| `storage/` | NVMe (PRP lists, several controllers and namespaces, 4 KiB blocks), GPT with backup fallback, FAT32 read/write, ext4 read; CRC32s match the host; `fsck.fat` clean | Real SN850X, power states, LVM/LUKS on the Linux disk, ext4 journal replay |
| `net/` | Intel e1000e and igb, DHCP, ARP, ping, TCP client and server (200 KB transfer, retransmits under 1-in-40 loss), HTTP 500 KB to curl | igc (I225/I226) and I219 paths written but never run; DNS answers (no resolver in our test box); boot waits up to 11 s for link and DHCP on an unplugged port |
| `update/`, `watchdog.rs` | See A/B updates below | TCO on Gojira's PCH |

Storage safety: a whole disk is never writable. Writes are allowed only to partitions with Glimmer's own type GUID (`470E63DF-9A6F-424B-A70B-D8AB1AC7D260`) and under `\EFI\GLIMMER\` on the EFI System Partition, checked byte by byte in the block layer. Gojira's current Linux install stays read-only.

## A/B updates and the watchdog

`ab-boot/` is the file the firmware starts on an installed system (`\EFI\BOOT\BOOTX64.EFI`). It reads the A/B state from the `GlimmerBoot` UEFI variable, spends one of a trial slot's two tries *before* booting it, and starts `\EFI\GLIMMER\slot-a.efi` or `slot-b.efi` (each a signed loader+kernel) with the firmware's `LoadImage`, so Secure Boot checks every update. A missing, corrupt or unsigned slot is refused and the other slot boots. If nothing boots, it returns to the firmware's next boot entry (on Gojira, the Linux Glimmer).

The kernel side (`kernel/src/drivers/update/`) blesses a trial slot after 15 s of healthy running, and `stage_other()` puts a newly written image on trial. `kernel/src/drivers/watchdog.rs` arms the Intel TCO hardware watchdog (ICH9 in QEMU; Cannon Lake and newer PCHs, including Gojira's, through the SMBus controller) and pets it from `drivers::poll`; a hung kernel is reset after about 40 s and its try is used up.

`tools/test-ab.sh OUT good|hang|unsigned` runs the whole cycle in one VM with real resets. All three pass (2026-12-01): a good update is blessed; a hanging update is reset twice by the watchdog and the machine returns to slot A; an unsigned update under Secure Boot is refused and slot A boots.

## Booting on Gojira (Secure Boot)

Gojira's firmware trusts only Microsoft's keys, so it refuses our image until our certificate is in its db. `tools/sb-kit.sh KEY_DIR OUT_DIR` signs the loader with our key (created on first use; the project keeps it in project files under `glimmer-kernel/secure-boot-key`, never in git) and writes a USB kit: `EFI/BOOT/BOOTX64.EFI`, `glimmer/modules/`, and `glimmer-db.cer`. To enroll, open firmware setup, go to Secure Boot > Key Management > db > Append (or "Enroll from file"), and choose `glimmer-db.cer`. Keep the Microsoft keys so the installed Linux Glimmer still boots. Then pick the USB stick in the boot menu. There is no password or MOK step.

Proven in the VM with Microsoft-only firmware (`tools/run-vm.sh OUT ms`): the image is refused (`Access Denied`). After the same db append (`ms-enrolled`, uses `virt-fw-vars` from `pip install virt-firmware`), it boots with Secure Boot enforcing.

## No passwords

There is no concept of a password anywhere in this OS.

- The kernel has no user database, no `passwd`/`shadow`, no login screen and no password or PIN API. The machine starts straight into Glimmer.
- **The device is its own key.** On first boot the device creates a key pair that never leaves it, sealed in the TPM where there is one. That key signs the device in to sync and the release channel.
- **People sign in with passkeys** (FIDO2/WebAuthn) for Glimmer ID, approved with a fingerprint, face or a tap on a trusted phone. A sensitive change (wallet, removing a device) asks for that same approval, never a typed secret.
- **Recovery** is another device you already trust: approve the new device from it. No security questions, no reset emails.
- **Maintenance** uses SSH public keys only, as linux-lab already does (password login is refused there today).
- One related item: the Bitcoin wallet's 12-word recovery phrase in `platform/wallet` is a Bitcoin standard backup, not a sign-in password, so it is unchanged.

## NVIDIA RTX 4090: the porting path

NVIDIA's [open GPU kernel modules](https://github.com/NVIDIA/open-gpu-kernel-modules) (release 620.73.04 measured here) are split in two:

1. **The driver core** (`src/nvidia`, about 1.6 million lines, plus `src/common`). It is OS-agnostic and builds on its own into `nv-kernel.o` (19 MB) without any Linux headers. We built it here.
2. **The Linux glue** (`kernel-open/nvidia`, about 53,000 lines, partly vendored crypto). This is what we replace.

The core calls the outside world through a fixed list of functions. Measured with `nm -u`, it needs **438** symbols ([`docs/nvidia-rm-imports.txt`](docs/nvidia-rm-imports.txt)):

| Group | Count | What we do |
|---|---|---|
| `os_*` | 169 | Implement in Rust: memory, locks, timers, PCI config, MMIO mapping, DMA, interrupts, logging. |
| `nv_*` | 131 | Implement in Rust: device state, GPU memory mapping, ACPI, firmware loading. |
| `libspdm_*` | 71 | Confidential computing crypto. Stub; not used on a GeForce card. |
| `nvswitch_*`, `nvlink_*` | 52 | Stub; the 4090 has no NVLink. |
| Retpoline thunks and libc | 15 | Provide directly. |

The display core (`nv-modeset-kernel.o`, 2.1 MB) needs **76** more ([`docs/nvidia-modeset-imports.txt`](docs/nvidia-modeset-imports.txt)), 61 of them `nvkms_*`.

So we implement about 300 real functions natively, instead of carrying a Linux compatibility layer. On Ada GPUs most of the driver runs on the GPU's own GSP processor; our job is to load its firmware (`gsp_ga10x.bin`, read from the boot partition by the loader before leaving UEFI), boot it, and pass messages.

### Milestones

| # | Milestone | Proof | Estimate |
|---|---|---|---|
| 0 | Our kernel boots, sees the GPU, reads its ID | VM today; Gojira after key enrollment | done in VM |
| 1 | Loader/kernel split, APIC interrupts, NVMe read, USB keyboard | Boots on Gojira from its own disk | split and interrupts done in VM; drivers in progress |
| 2 | NVIDIA core links into our kernel with the 300-function layer | `nv-kernel.o` links, RM init runs | 2 to 3 weeks |
| 3 | GSP firmware boots; the GPU reports name, VRAM, temperature | Our own `nvidia-smi` equivalent on screen | 3 to 6 weeks after 2 |
| 4 | Display through NVIDIA's modeset core (native resolution, page flips) | Glimmer drawn by the 4090 instead of the firmware framebuffer | 4 to 8 weeks after 3 |
| 5 | Compute (CUDA) | A model runs on the 4090 | months |

Milestone 5 is the hard one. CUDA and the OpenGL/Vulkan drivers are closed Linux programs that talk to `/dev/nvidiactl`, `/dev/nvidia0` and `/dev/nvidia-uvm`. Running them needs a Linux program loader and system-call layer in our kernel, plus a port of `nvidia-uvm` (about 155,000 lines written directly against Linux, not part of the portable core).

Fonts in `kernel/src/ui/fonts/` are Inter alpha atlases (SIL Open Font License, see `INTER-LICENSE` there), made by `tools/gen-font.py`.
