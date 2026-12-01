# gpu-compute

Glimmer's own GPU compute path for the RTX 4090 (Ada AD102, SM 8.9). It talks to the
NVIDIA open Resource Manager (RM) through escapes (ioctls) only, the way tinygrad's
`ops_nv.py` does: no libcuda, no CUDA runtime, and no nvidia-uvm. A `no_std` + `alloc`
library, so the same code can run under Linux now and inside our kernel later.

**Status: none of this has run on a GPU.** Everything below marked unproven still needs
a run on Gojira. The host tests prove the encodings agree with NVIDIA's headers and with
each other. They do not prove the hardware accepts them.

## Layout

| Path | What |
|---|---|
| `src/rm/` | RM ABI for open-gpu-kernel-modules **620.70.06**, plus `rm/v595.rs` with the few structs that differ in **595.91.07** (Gojira's Ubuntu driver) and `rm::Abi` to pick between them at run time. Contents: escape numbers, NVOS00/02/21/33/34/46/47/54/55/64, allocation parameter structs, class ids, controls, flags, host/compute/copy methods, status codes. `#[repr(C)]` with the C names, plus compile-time size asserts. |
| `src/backend.rs` | `Escape` transport trait, `RmBackend` object API, and `RmClient<E: Escape>`, which holds the escape encoding all backends share. |
| `src/backend_linux.rs` | `linux` feature: `/dev/nvidiactl` and `/dev/nvidiaN`, `ioctl`, `mmap`. |
| `src/gpu/` | Device open, VA space, memory, TSG, GPFIFO channels (compute + copy), USERD and doorbell, pushbuffers, semaphore fences, QMD V03_00, `launch`. |
| `src/cubin.rs` | sm_89 cubin (ELF) parser: code, registers, barriers, shared memory, constant bank 0, kernel params (EIATTR). |
| `kernels/` | `vecadd.ptx` and `sgemm.ptx` (16x16 shared-memory tiles), hand-written PTX. The committed `*.sm_89.cubin` were built by `build.sh` with ptxas 12.9.86 from NVIDIA's PyPI wheel. |
| `tools/abi-probe/` | `probe.c` prints the sizes, offsets, constants and bit fields of the real headers with gcc. `regen.sh` writes `tests/data/rm-abi.txt`. |
| `tools/gen-status.py` | Generates `src/rm/status.rs` from `nvstatuscodes.h`. |
| `examples/vecadd_linux.rs` | The hardware test for Gojira. |

## Layers and the in-kernel backend

```
gpu layer ──▶ RmBackend (alloc / control / free / map / map_dma / ...)
                 ▲
           RmClient<E: Escape>      parameter blocks, version check, REGISTER_FD,
                 ▲                  which node maps what (shared by every backend)
     ┌───────────┴───────────────┐
 LinuxEscape                in-kernel adapter (not written yet)
 open/ioctl/mmap            nvidia-glue: RmFile::open / rm_ioctl / rm_mmap_info
```

A transport implements only `open(minor)`, `close`, `fd_number`, `escape(file, nr, &mut [u8])`
and `map(file, len)` / `unmap`. Escape numbers are the `NV_ESC_*` values. The Linux backend
wraps them in `_IOWR('F', nr, size)` (and `NV_ESC_IOCTL_XFER_CMD` for arguments of 16 KiB
or more). The in-kernel adapter over the NVIDIA port team's `nvidia_glue` should be about
30 lines, and the crate does not depend on it yet:

```rust
impl Escape for GlueEscape {
    type File = nvidia_glue::RmFile;
    fn open(&mut self, minor: Option<u32>) -> Result<RmFile> { RmFile::open(minor).map_err(..) }
    fn escape(&mut self, f: &RmFile, nr: u32, args: &mut [u8]) -> Result<()> { rm_ioctl(f, nr, args).map_err(..) }
    unsafe fn map(&mut self, f: &RmFile, len: usize) -> Result<*mut u8> {
        let plan = rm_mmap_info(f, 0, len)?;   // then map plan's pages into our address space
        ...
    }
    ...
}
```

Two points to keep in mind for the kernel side:

- `NV2080_CTRL_CMD_GR_GET_INFO` carries an embedded user pointer (`grInfoList`), which is
  a plain address in our single address space. The glue's copy-in/out must handle it the
  way `nv-ioctl`'s embedded-pointer handling does.
- `fd_number` must return something the RM accepts in `ctl_fd` / `*_with_fd.fd`.

## GPU virtual memory without nvidia-uvm

tinygrad and CUDA give the VA space to nvidia-uvm (`IS_EXTERNALLY_OWNED | ENABLE_PAGE_FAULTING`,
then `NVOS46 DMA_OFFSET_FIXED` + UVM external mappings). nvidia-uvm is about 155k lines of
Linux-specific code, so we do not use it:

- `FERMI_VASPACE_A` is allocated with flags `NONE`, so the RM owns the page tables.
- One `NV01_MEMORY_VIRTUAL` object covers `[0, 1 TiB)` of that VA space. It is the
  `hDma` for every `NV_ESC_RM_MAP_MEMORY_DMA`. Mappings are not fixed: the RM picks the
  VA and returns it in `dmaOffset`. Staying below 1 TiB keeps every address usable by host
  semaphores (40-bit).
- The TSG's context share points at this VA space, so the compute and copy channels share
  addresses.

What we lose: replayable faults and demand paging, which a runtime that allocates up front
does not need. Reading the RM source (`virtual_mem.c`, `vma_gm107.c`) indicates that a
non-fixed NVOS46 through such an object allocates inside its range of the given `hVASpace`.
This has not been tried on hardware.

## Building and testing (host)

```
cargo test                                   # x86_64-unknown-linux-gnu (see .cargo/config.toml)
cargo clippy --all-targets --features linux
cargo build --lib --target x86_64-unknown-uefi   # checks the no_std build
```

Test files:

- `tests/abi.rs`: every size, offset, constant and bit field in `tests/data/rm-abi.txt`
  (480 entries, printed by gcc from the 620.70.06 headers and open-gpu-doc's
  `clc6c0qmd.h`) matches the Rust definitions. A coverage check makes sure no entry is
  skipped. The same check runs against `tests/data/rm-abi-595.91.07.txt` (479 entries from
  the 595.91.07 headers) with the 595 ABI's structs.
- `tests/pushbuf.rs`: method headers, GP entries, semaphore, copy and launch words. Decoded
  with the header bit positions and compared with tinygrad's literal formulas.
- `tests/qmd.rs`: `build_qmd` decoded independently, field by field. Setting any QMD field
  touches only that field's bits.
- `tests/cubin.rs`: facts about both cubins, cross-checked with binutils `readelf`;
  param packing; constant bank 0.
- `tests/fake_gpu.rs`: end to end through the real `RmClient` escape encoding and the
  `gpu` layer, against `tests/common/fake.rs`:
  - a fake RM that enforces the driver rules we rely on;
  - a software GPU thread that runs only when the doorbell gets a valid work-submit token.
    It walks GPFIFO/USERD and decodes pushbuffers, semaphores, copy-engine copies, QMDs and
    constant bank 0 using the header bit positions (not the crate's constants). It then runs
    a CPU reference of the kernel whose SASS sits at the QMD program address.
  - Covered: open and teardown, version refusal, chunked upload/download, vecadd and SGEMM
    results, and more than 1024 submissions wrapping the GPFIFO ring.
  - Every end-to-end test runs twice: once with the fake RM reporting 620.70.06 and once
    with 595.91.07. The fake checks parameter sizes and decodes the channel parameters with
    that release's golden table, not the crate's structs. A test also confirms that a
    mismatched pair (595 structs sent to a 620-shaped RM) is refused.
  - Two deliberate mutations were caught: an off-by-one GP entry length and a wrong grid width.

Rebuild kernels with `kernels/build.sh` (downloads the ptxas wheel into `kernels/.ptxas/`,
which git ignores). Regenerate the golden tables with `tools/abi-probe/regen.sh`
(620.70.06) and `NV_RELEASE=595.91.07 tools/abi-probe/regen.sh`.

## Running on Gojira

Gojira's Ubuntu install loads NVIDIA **595.91.07** (Canonical-signed), so the modules do
not need to change. `RmClient::open` asks the driver for its version
(`NV_ESC_CHECK_VERSION_STR` query) and picks the ABI from it:

- an exact 620.70.06 or 595.91.07 gets the strict check and that release's structs;
- `RM_RELAXED_VERSION=1` (`VersionPolicy::SameMajor`) accepts another release with the same
  major version, using the ABI of the supported release with that major (unverified);
- anything else is refused.

Only these structs differ between the two releases (`src/rm/v595.rs`; checked against
`tests/data/rm-abi-595.91.07.txt`):

- `NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS`: 32 bytes in 620, 20 in 595 (no `reserved`,
  `reserved2`, `internalFlags`).
- `NV_CTXSHARE_ALLOCATION_PARAMETERS`: 16 bytes in 620, 12 in 595 (no trailing `reserved`).
- `NV_CHANNEL_ALLOC_PARAMS`: 376 bytes in 620, 368 in 595 (no `hHandleVASpace`, so
  `hUserdMemory` and everything after it move).
- The `NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS` bit fields start one bit lower (not used by
  the gpu layer).

The version string is the same one `/proc/driver/nvidia/version` shows. The crate reads it
through the escape, which also works in our kernel, where there is no procfs.

Build a fully static binary (musl, static-pie, no shared libraries) on any x86_64 Linux and
copy it over:

```
cd desktop/glimmer-kernel/gpu-compute
rustup target add x86_64-unknown-linux-musl     # rust-toolchain.toml also lists it
cargo build --release --features linux --example vecadd_linux --target x86_64-unknown-linux-musl
# -> target/x86_64-unknown-linux-musl/release/examples/vecadd_linux  (about 720 KB, "statically linked")
```

Or run it in place with `cargo run --release --features linux --example vecadd_linux`.
`GPU_INDEX=n` picks a card. The user needs read/write access to `/dev/nvidiactl` and
`/dev/nvidia0`, and the nvidia module must be loaded. nvidia-uvm is not needed.

The example opens the GPU, prints the driver version, the ABI it chose and what the RM
reports. It then checks vecadd (n = 2^20, exact) and SGEMM (512x384x300, alpha 1.5,
beta 0.25, max error 1e-3) against the CPU, and exits 0 only if both are correct. On a
machine without the driver it prints `FAILED: open /dev/nvidia*: OS error 2` (checked
here with the static binary).

## Proven and unproven

Proven on the host:
- Struct layouts, constants and bit fields equal the 620.70.06 headers and, for the 595
  ABI, the 595.91.07 headers, as compiled by gcc.
- Pushbuffer, GPFIFO, semaphore, copy, launch and QMD encodings decode correctly with
  NVIDIA's field positions and match tinygrad's literals.
- Both cubins parse, and the parsed facts match `readelf`.
- The gpu layer's whole sequence is self-consistent against a fake RM and a software GPU,
  under both ABIs.
- The library builds `no_std` (x86_64-unknown-uefi).

Unproven (needs Gojira; listed roughly in the order a first run would hit them):
- Everything on real hardware. No escape from this crate has reached a real RM, and neither
  ABI has been accepted by a real driver yet.
- The RM-owned VA space with `NV01_MEMORY_VIRTUAL` as the non-fixed `hDma` (the no-UVM path).
- Mapping memory for the CPU. The rules come from reading `nv-mmap.c`, not from a run:
  sysmem goes through a fresh `/dev/nvidiactl`, and vidmem/usermode through a fresh
  registered `/dev/nvidiaN`.
- `NV01_MEMORY_SYSTEM` via `NV_ESC_RM_ALLOC` for sysmem. tinygrad uses OS-descriptor sysmem
  instead.
- The GP entry `LEVEL`: we use MAIN, as nouveau does. tinygrad sets SUBROUTINE.
- QMD values. These follow tinygrad, including `CONSTANT_BUFFER_SIZE_SHIFTED4` = byte size.
- The PTX kernels. They are compiled, but no GPU has executed them. The CPU references in
  the fake show what they should compute.
- `GpuInfo::sm_count()` (shader pipes x SMs per TPC).
- Error reporting: there is no error-notifier decoding, and no MMU fault or SM exception
  reporting. A bad launch shows up as a fence timeout (`Error::Timeout`).

Known gaps: only the two exact releases are verified; memory is not reclaimed apart from explicit `free`;
the pushbuffer reclaim drains everything at once; no events or interrupts (fences are
polled); one TSG with one compute and one copy channel; no multi-GPU.
