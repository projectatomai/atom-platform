# nvidia-glue

NVIDIA's open GPU driver, running on the Glimmer kernel.

NVIDIA's [open-gpu-kernel-modules](https://github.com/NVIDIA/open-gpu-kernel-modules) contain two OS-agnostic cores: the resource manager (`nv-kernel.o`, which drives the GPU and its GSP processor) and the display core (`nv-modeset-kernel.o`, NVKMS). On Linux about 50,000 lines of C glue connect them to the Linux kernel. This crate is that glue for Glimmer, written in Rust, with no Linux compatibility layer.

Pinned release: **620.70.06** ([`NVIDIA_VERSION`](NVIDIA_VERSION)). It must match the GSP firmware and the CUDA user-space libraries.

## How it fits together

```
 Glimmer kernel ── implements ──▶ Host trait (src/host.rs)
                                     ▲
 nvidia-glue (Rust): os_*, nv_*, nvkms_* ── calls ──┘
        ▲  exported as C symbols
 nv-kernel.o + nv-modeset-kernel.o (NVIDIA, C, built from source)
```

- `src/host.rs` is everything the glue needs from a kernel: memory, mappings, PCI config space, time, interrupts, firmware files. The kernel implements it in `kernel/src/drivers/nvidia/`.
- `src/os/` implements the RM's `os_*` interface (heap, locks, time, PCI, registry, work queue).
- `src/nv/` implements `nv_*` (per-GPU state, memory, DMA, firmware, ACPI).
- `src/kms/` implements `nvkms_*` for the display core.
- `src/driver.rs` is the boot sequence (Linux's `nv.c`/`nv-pci.c`), `src/rmapi.rs` the RM API that /dev/nvidiactl and /dev/nvidiaN give processes on Linux (`RmFile::open`, `rm_ioctl`, `rm_mmap_info`, events), for the Linux ABI layer and CUDA.
- `src/unimplemented.rs` is generated: a typed placeholder for every import not written yet. Each logs its name once and fails safely, so the cores always link and the log says what to write next.
- Variadic C functions (`nv_printf`, `os_snprintf`, ...) use a small assembly trampoline (`src/varargs.rs`) and our own printf (`src/fmt.rs`), so everything builds on stable Rust.

## Status

| Step | State |
|---|---|
| Cores build from source at 620.70.06 | done: 438 RM imports, 74 NVKMS imports |
| Glue links against both cores | done: every import resolved |
| RM core starts (`rm_init_rm`) on the glue | done, in the hosted test (20 ms) |
| GPU probe and start path (`nv_state_t`, BARs, MSI, sysmem, DMA, firmware, `rm_init_adapter`) | written, needs the real GPU |
| Display core loads (`nvKmsModuleLoad`) on the glue | done, in the hosted test: every `nvkms_*` written |
| RM API for processes (open, ioctl, mmap plan, events) | done, in the hosted test: version check, root client alloc and free |
| Kernel boots with the cores linked (`NVIDIA_CORE_DIR`) | done, in QEMU: `resource manager started` |
| NVKMS modeset on a GPU | after GSP |

## Display core (KMS)

`src/kms/` is nvidia-modeset-linux.c in Rust. `kms::load()` runs `nvKmsModuleLoad` under `nvkms_lock`, after `driver::init`; its RM calls (`nvkms_call_rm`) go straight to nv-kernel.o's `rm_kernel_rmapi_op`. `kms::kapi_functions()` returns the kapi function table nvidia-drm uses on Linux (allocate a device per GPU, displays, modes, surfaces, flips) for the compositor.

The probe code registers each GPU with `kms::register_gpu(kms::Gpu { gpu_id, pci, os_device, is_soc_display, open, close })`, where `open`/`close` are Linux's `nvidia_dev_get`/`nvidia_dev_put`; `kms::unregister_gpu` removes one. NVKMS timers and kapi event callbacks run from `poll()`, timer callbacks holding `nvkms_lock` as on Linux. Module parameters have Linux's defaults. There is no /dev/nvidia-modeset (all clients go through kapi), and no backlight class, extcon or Tegra syncpoints, so those hooks behave as on a Linux kernel built without them.

## Build and test

```sh
tools/build-core.sh          # clone + build NVIDIA's cores into $NV_WORK/out (default ~/.cache/glimmer-nvidia)
tools/gen-bindings.sh        # regenerate src/bindings.rs and src/kms/bindings.rs (needs bindgen)
tools/gen-stubs.py           # regenerate src/unimplemented.rs after implementing functions
cd hosted && cargo run       # run the glue + cores as a Linux program
```

On Brad's Mac use `NV_WORK=/Volumes/Expand/glimmer-nvidia` (the objects are about 20 MB and are never committed).

`hosted/` runs the same glue and the same NVIDIA objects as an ordinary Linux program, so the OS layer can be tested in seconds without booting. The cores are built `-mcmodel=kernel -fno-pic`, which links into a non-PIE program in the low 2 GiB just as it links into the kernel in the top 2 GiB. The few privileged instructions the cores execute directly (reading CR4, MSRs) are trapped and emulated there.

## Firmware

The RM loads the GSP firmware through `Host::firmware("nvidia/620.70.06/gsp_ga10x.bin")` (Ada and Ampere). The loader puts `\glimmer\modules\nvidia\620.70.06\gsp_ga10x.bin` from the ESP into memory before leaving UEFI.

`tools/fetch-firmware.sh` downloads the matching firmware (18 MB `gsp_ga10x.bin`, checksum-pinned) from Ubuntu's archive package `nvidia-firmware-620-server` into `$NV_WORK/modules/`, ready to copy to the ESP (`MODULES_DIR=$NV_WORK/modules tools/run-vm.sh`).
