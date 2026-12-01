# Glimmer kernel

Glimmer's own operating system kernel, written in Rust from scratch. No Linux, no GRUB, no BusyBox. The firmware loads one signed file, `BOOTX64.EFI`, and from there everything is ours.

The Linux-based Glimmer in [`../linux-lab`](../linux-lab) stays installed on Gojira as the fallback until this kernel boots on Gojira and drives the RTX 4090.

## What works today (VM-tested, 2026-12-01)

`tools/run-vm.sh OUT [secure|unsigned-secure]` builds the kernel and boots it in QEMU (q35) with OVMF UEFI firmware, saving `OUT/serial.log` and `OUT/screen.png`.

| Step | Result |
|---|---|
| Boot | UEFI loads `glimmer-kernel.efi` (about 260 KB, fonts included). |
| Display | Picks the largest firmware mode up to 1920x1200 and keeps the framebuffer. |
| Leave firmware | Takes the memory map, calls `ExitBootServices`; from then on no firmware code runs. |
| CPU setup | Our own GDT, TSS (separate fault stack), IDT with exception handlers, and 2 MiB-page identity tables (RAM write-back, framebuffer write-combining, MMIO uncached). |
| Memory | 64 MiB kernel heap (first-fit free list); Rust `alloc` works. |
| PCI Express | Finds ECAM through ACPI (RSDP → XSDT → MCFG) and lists every device (8 in the VM). |
| NVIDIA first contact | For any NVIDIA display device: enables decoding, maps BAR0, reads `PMC_BOOT_0`, `PMC_BOOT_42` (chip, such as AD102), usable VRAM (`0x1183a4`) and the PCIe link. Written, not yet run on real hardware (QEMU has no NVIDIA GPU). |
| Interface | Draws the Glimmer screen with anti-aliased Inter text: this machine, graphics, devices. |
| Secure Boot | Signed with the OVMF test key, it boots with Secure Boot enforcing and reports `SecureBoot=1`. The unsigned file is refused by the firmware (`Access Denied`). |

Not yet: interrupts and timers (APIC), keyboard and mouse (xHCI/USB HID), storage (NVMe), processes and a user/kernel split, SMP, networking.

## Architecture

- **Language and shape.** Rust, `no_std`, one small kernel. Drivers start in-kernel to move fast; each driver gets a narrow interface so it can move out later.
- **Boot.** UEFI only (x86-64). The kernel is a signed UEFI image for now. Next it splits into a small signed loader (PE) and the kernel proper (ELF, linked in the top 2 GiB). The split is required because NVIDIA's driver core is compiled with `-mcmodel=kernel` (63,000+ `R_X86_64_32S` relocations), which only links at that address.
- **Secure Boot on Gojira.** Gojira trusts only Microsoft's keys. To boot our own kernel with Secure Boot on, we enroll our own key in the firmware's `db` from the firmware setup screen (one time, at the keyboard). We avoid the shim/MokManager route because it asks for a one-time password.
- **Updates.** The same A/B model as linux-lab: a trial image gets two tries, a healthy boot blesses it, otherwise the firmware boots the previous one.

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
| 1 | Loader/kernel split, APIC interrupts, NVMe read, USB keyboard | Boots on Gojira from its own disk | 1 to 2 weeks |
| 2 | NVIDIA core links into our kernel with the 300-function layer | `nv-kernel.o` links, RM init runs | 2 to 3 weeks |
| 3 | GSP firmware boots; the GPU reports name, VRAM, temperature | Our own `nvidia-smi` equivalent on screen | 3 to 6 weeks after 2 |
| 4 | Display through NVIDIA's modeset core (native resolution, page flips) | Glimmer drawn by the 4090 instead of the firmware framebuffer | 4 to 8 weeks after 3 |
| 5 | Compute (CUDA) | A model runs on the 4090 | months |

Milestone 5 is the hard one. CUDA and the OpenGL/Vulkan drivers are closed Linux programs that talk to `/dev/nvidiactl`, `/dev/nvidia0` and `/dev/nvidia-uvm`. Running them needs a Linux program loader and system-call layer in our kernel, plus a port of `nvidia-uvm` (about 155,000 lines written directly against Linux, not part of the portable core).

## Files

- `src/main.rs` UEFI entry, leaving firmware, boot sequence
- `src/arch.rs` port I/O, CPUID, MSRs, GDT/TSS/IDT, page tables
- `src/mem.rs` kernel heap
- `src/acpi.rs`, `src/pci.rs` PCI Express discovery
- `src/nvidia.rs` NVIDIA identification
- `src/fb.rs`, `src/ui.rs` framebuffer drawing and the Glimmer screen
- `fonts/` Inter alpha atlases (SIL Open Font License, see `fonts/INTER-LICENSE`), made by `tools/gen-font.py`
- `tools/run-vm.sh` VM boot test with serial log and screenshot
