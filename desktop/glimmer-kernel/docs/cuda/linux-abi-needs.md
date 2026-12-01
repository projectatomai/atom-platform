# CUDA on Glimmer: what NVIDIA's userspace needs from our kernel

Measured 2026-12-01 against `libcuda.so.620.70.06` (conda-forge `cuda-compat-impl-620.70.06`, the only 620-series libcuda we can fetch). The NVIDIA RM core port is pinned to the same release, because RM refuses a userspace whose version string differs (`NV_ESC_CHECK_VERSION_STR`).

Measured statically (imports, strings, NVIDIA's own headers). Nothing here has run against a GPU under our kernel yet.

## Route

Two layers on top of the ported RM core (`nvidia-glue`):

1. **Linux personality** (`linux-abi/`) so the closed `libcuda.so` runs unmodified: stock glibc and `ld-linux-x86-64.so.2` as userspace, our kernel answering the Linux system calls glibc issues, and `/dev/nvidiactl`, `/dev/nvidia0`, `/dev/nvidia-uvm` as device files. This is what gets PyTorch, llama.cpp and every CUDA program.
2. **Native compute** (`gpu-compute/`): our own RM-API client that creates channels and launches cubins directly, with no libcuda (the approach tinygrad's NV backend uses). It also runs as a plain Linux program on Gojira today, so the hardware path is proven before our kernel drives the card, and it is the fallback if libcuda ever needs something we cannot provide.

## libcuda's link-time needs

`NEEDED`: `libpthread.so.0`, `libm.so.6`, `libc.so.6`, `libdl.so.2`, `librt.so.1`. 249 undefined symbols, all glibc (full list: `nm -D --undefined-only libcuda.so.620.70.06`). Grouped by the system calls they reach:

| glibc calls libcuda imports | Linux syscalls | Status in `linux-abi` |
|---|---|---|
| open, open64, openat64, fopen, read, write, close, lseek, fstat/stat (`__xstat`, `__fxstat`), access, faccessat, readlink, realpath, opendir/readdir/scandir/nftw | openat, read, write, pread64, close, lseek, newfstatat, fstat, faccessat2, readlink, getdents64 | done except getdents64 (directories read as name lists for now) |
| mmap, mmap64, munmap, mprotect, mremap, madvise, mlock, munlock, msync | mmap, munmap, mprotect, mremap, madvise, mlock, munlock, msync | done; device mmap goes to RM physical ranges, write-combined; mremap returns ENOMEM (glibc falls back) |
| malloc, calloc, realloc, memalign, free | brk, mmap | done |
| pthread_create/join/detach/kill, mutex, cond, rwlock, spin, once, keys, sem_* | clone (CLONE_VM\|CLONE_THREAD\|CLONE_SETTLS\|CLONE_*TID), futex, set_tid_address, set_robust_list, rseq (ENOSYS), arch_prctl(SET_FS), tgkill, sched_yield | done; needs the process core's threads and futex |
| dlopen, dlmopen, dlsym, dlvsym, dladdr, dlclose | openat, mmap, mprotect (ld.so does the work) | done |
| eventfd, timerfd_create, timerfd_settime, pipe, poll, dup/dup2/dup3, fcntl, flock | eventfd2, timerfd_create, timerfd_settime, pipe2, poll/ppoll, dup*, fcntl, flock | done except timerfd_settime and blocking poll |
| clock_gettime, gettimeofday, time, nanosleep, usleep, localtime_r | clock_gettime, gettimeofday, time, nanosleep, clock_nanosleep | done |
| getpid, getuid, geteuid, getegid, uname, gethostname, sysconf, get_nprocs, sysinfo, getrlimit, setrlimit, getpagesize | getpid, getuid..., uname, sysinfo, prlimit64, sched_getaffinity | done |
| sigaction, longjmp, _setjmp | rt_sigaction, rt_sigprocmask | handler table done; delivery is the process core's |
| socket, bind, listen, connect, sendmsg, recvmsg, setsockopt, getsockopt, shutdown | socket, ... | returns EAFNOSUPPORT. Used for MPS and CUDA IPC only; optional |
| fork, posix_spawn, execvp, execle, waitpid | clone (no CLONE_VM), execve, wait4 | ENOSYS. libcuda uses them to run `nvidia-modprobe` when device files are missing; ours always exist |
| shm_open, shm_unlink, mkfifo, mkdir, unlink, rename, symlink, chmod, chown, `__xmknod` | openat on /dev/shm, mkdirat, unlinkat... | EACCES (read-only image). Used for IPC and the JIT cache; optional, the JIT cache can be turned off with `CUDA_CACHE_DISABLE=1` |

`ld-linux` itself also needs: `arch_prctl`, `set_tid_address`, `set_robust_list`, `rseq`, `prlimit64`, `getrandom`, `mprotect`, `pread64`, `newfstatat`, all present. The initial stack and auxiliary vector (AT_PHDR, AT_PHENT, AT_PHNUM, AT_PAGESZ, AT_BASE, AT_ENTRY, AT_RANDOM, AT_HWCAP, AT_PLATFORM, AT_EXECFN) are built by `linux-abi::elf`. No vDSO: glibc falls back to real syscalls when AT_SYSINFO_EHDR is absent.

## Files libcuda reads

From its strings. Synthetic versions are served by `linux-abi::vfs::synthetic`:

- Devices: `/dev/nvidiactl`, `/dev/nvidia%d`, `/dev/nvidia-uvm`, `/dev/nvidia-uvm-tools`, `/dev/nvidia-caps/nvidia-cap%d` (MIG only), `/dev/null`, `/dev/zero`, `/dev/char/%d:%d`.
- `/proc/driver/nvidia/params`, `/proc/driver/nvidia/gpus/<bus>/numa_status`, `/proc/driver/nvidia/capabilities/*` (MIG and profiler; optional), `/proc/devices`, `/proc/modules`, `/proc/cpuinfo`, `/proc/self/{exe,maps,stat,status,cmdline,comm,cgroup,task}`, `/proc/sys/vm/mmap_min_addr`, `/proc/sys/kernel/yama/ptrace_scope`.
- `/sys/bus/pci/devices/<bus>/numa_node`, `/sys/devices/system/node/*`, `/sys/devices/system/memory/*`, `/sys/module/nvidia*/initstate`, `/sys/fs/cgroup`, `/sys/kernel/iommu_groups`.
- `/etc/nvidia/nvidia-application-profiles-rc*`, `/usr/share/nvidia/...` (optional).
- `/run/nvidia-mps`, `/tmp/nvidia-mps` (MPS; optional).
- 219 `CUDA_*`/`NV_*` environment variables are recognized; none are required.

Still to add: `/proc/self/maps` (generated from the process core's mappings), `/proc/self/stat` and `status`.

## Device ioctls

`/dev/nvidiactl` and `/dev/nvidiaN` take Linux `_IOWR('F', nr, size)` commands. Large parameter blocks go through `NV_ESC_IOCTL_XFER_CMD` (a `{cmd, size, ptr}` header pointing at the real block). Both are decoded by `linux-abi::nvdev` and passed to `nvidia-glue::rm_ioctl(file, nr, &mut [u8])` unchanged, exactly as Linux's `nvidia_ioctl` does.

| Escape | Nr | Purpose |
|---|---|---|
| NV_ESC_CHECK_VERSION_STR | 210 | Version handshake. Must be 620.70.06 on both sides |
| NV_ESC_CARD_INFO | 200 | List GPUs (PCI ids, minor numbers) |
| NV_ESC_ATTACH_GPUS_TO_FD | 212 | Bind GPUs to a control fd |
| NV_ESC_REGISTER_FD | 201 | Tie a /dev/nvidiaN fd to the control fd |
| NV_ESC_SYS_PARAMS, NV_ESC_WAIT_OPEN_COMPLETE, NV_ESC_STATUS_CODE | 214, 218, 209 | Setup and status |
| NV_ESC_ALLOC_OS_EVENT / FREE_OS_EVENT | 206 / 207 | Event delivery to userspace (poll on the fd) |
| NV_ESC_RM_ALLOC / RM_FREE / RM_CONTROL | 0x2B / 0x29 / 0x2A | Every RM object: client, device, subdevice, VA space, memory, channel group, GPFIFO channel, compute and copy classes, control calls |
| NV_ESC_RM_ALLOC_MEMORY | 0x27 | Sysmem / OS-descriptor memory |
| NV_ESC_RM_MAP_MEMORY / UNMAP_MEMORY | 0x4E / 0x4F | CPU mapping of GPU memory, USERD and doorbells, followed by `mmap` on the fd |
| NV_ESC_RM_MAP_MEMORY_DMA / UNMAP_MEMORY_DMA | 0x57 / 0x58 | GPU virtual mappings |
| NV_ESC_RM_DUP_OBJECT, RM_SHARE, RM_VID_HEAP_CONTROL, RM_UPDATE_DEVICE_MAPPING_INFO, RM_EXPORT/IMPORT_OBJECT_*_FD | 0x34, 0x35, 0x4A, 0x5E, 0x5C/0x5D | Sharing and bookkeeping |

The RM core follows user pointers inside these blocks (control `params`, alloc `pAllocParms`) by itself, through `os_memcpy_from_user` / `os_memcpy_to_user`. The `nvidia-glue` versions of those must reach the calling process's memory via the process core.

## nvidia-uvm: the hard part

libcuda opens `/dev/nvidia-uvm` during `cuInit` and fails without it. Linux's nvidia-uvm is about 155,000 lines written directly against Linux mm (HMM, page faults, migration), so we do not port it. We write our own UVM in Rust behind `linux-abi::nvdev::Uvm`, covering the explicit-memory path that ordinary CUDA programs and PyTorch use:

| UVM ioctl | Nr | Needed for |
|---|---|---|
| UVM_INITIALIZE | 0x30000001 | cuInit |
| UVM_MM_INITIALIZE | 75 | cuInit |
| UVM_PAGEABLE_MEM_ACCESS | 39 | cuInit (we answer "not supported") |
| UVM_REGISTER_GPU / UNREGISTER_GPU | 37 / 38 | context creation |
| UVM_REGISTER_GPU_VASPACE / UNREGISTER | 25 / 26 | context creation; adopts the RM `FERMI_VASPACE_A` |
| UVM_REGISTER_CHANNEL / UNREGISTER | 27 / 28 | each CUDA stream's channel |
| UVM_VALIDATE_VA_RANGE, UVM_CREATE_EXTERNAL_RANGE | 72, 73 | VA reservation |
| UVM_MAP_EXTERNAL_ALLOCATION / UNMAP_EXTERNAL | 33 / 66 | `cuMemAlloc`: maps RM vidmem at a fixed GPU VA (RM `NV_ESC_RM_MAP_MEMORY_DMA` with a fixed offset underneath) |
| UVM_FREE | 34 | `cuMemFree` |
| UVM_ALLOC_SEMAPHORE_POOL | 68 | stream sync |
| UVM_TOOLS_*, UVM_MIGRATE, UVM_SET_PREFERRED_LOCATION, ... | various | managed memory (`cudaMallocManaged`) and profilers: return `NV_ERR_NOT_SUPPORTED` at first |

Managed memory (GPU page faults and migration) is left out of the first version; it needs the GPU's replayable-fault buffer and is rarely needed for inference.

### How our UVM drives the GPU

`linux-abi/src/uvm.rs` (`UvmLite<G: GpuOps>`) follows nvidia-uvm 620.70.06's RM flow call for call. `GpuOps` is the set of `nvUvmInterface*` calls it makes, and `linux-abi/src/uvm_rm.rs` (`RmGpuOps`, feature `nvidia`) implements them with nvidia-glue's `rm_gpu_ops_*`:

- **REGISTER_GPU** (`uvm_gpu.c`): `open_gpu_by_uuid` (nvidia_dev_get_uuid), `get_gpu_info` with the caller's hClient/hSmcPartRef, `device_create`, `query_caps`. Then UVM's own `address_space_create(0, 128 TiB)` and one copy-engine channel: first usable CE from `query_ces_caps`, `tsg_allocate` + `channel_allocate` (1024 entries, GPFIFO/GPPUT in vidmem as on x86), and a sysmem pushbuffer from `memory_alloc_sys` + `memory_cpu_map`. The init push sets the CE class on subchannel 0 and GP100_UVM_SW (0xc076) on subchannel 5. Only GMMU v2 hosts are accepted (Turing C46F, Ampere/Ada C56F). Hopper and later use MMU v3 and get NOT_SUPPORTED.
- **REGISTER_GPU_VASPACE** (`uvm_va_space.c`): `dup_address_space` (big page size must be 64K), a new zeroed 4K vidmem root, then `set_page_directory(root, 4 entries, vidmem, no PASID)`. RM moves its PDEs into our root. From here on UVM writes every PDE and PTE in that VA space. RM's NOT_SUPPORTED becomes INVALID_DEVICE. Teardown order: unset_page_directory, free tables, address_space_destroy.
- **Page tables** (`uvm_mmu.c`, `uvm_pte_batch.c`, `uvm_tlb_batch.c`): GMMU v2 format, vidmem, one contiguous `memory_alloc_fb` per table (physical address from `gpuPhysOffset`). Writes go through the CE as pushes:
  1. memset_8 clears new tables.
  2. WFI + membar GPU.
  3. PTE writes are inline data copied by the CE to the physical address. PDEs are written last, bottom-up.
  4. WFI + membar GPU, then a host `MMU_TLB_INVALIDATE` of all levels for the PDB. A map is an upgrade and uses membar NONE; an unmap is a downgrade and uses membar SYS.
  5. A CE semaphore release (with flush) that the CPU polls. The doorbell is `uvm_hal_turing_host_write_gpu_put`: dummy BAR1 read, GPPUT, wmb, then the work-submit token.
- **MAP_EXTERNAL_ALLOCATION** (`uvm_map_external.c`): `dup_memory`. Page size is the largest of 2M/64K/4K that divides the allocation's page size, VA, length and offset. 2M falls back to 64K if that PD0 slot already has page tables. `get_external_alloc_ptes` returns the PTEs, already formatted by RM, and we copy them in. Older mappings that overlap are split. A split that would cut through a larger page gives INVALID_ADDRESS. offset+length past the allocation gives INVALID_OFFSET. UNMAP_EXTERNAL and FREE clear the PTEs and drop the dup at the last reference.
- **REGISTER_CHANNEL** (`uvm_user_channel.c`): this changed. It used to only record the channel. Now it does what nvidia-uvm does:
  1. `retain_channel`.
  2. Place each resource (instance block buffers, etc.) inside the caller's [base, base+length), largest alignment first. Resources are shared within a TSG.
  3. Map each one with `get_channel_resource_ptes`.
  4. `bind_channel_resources`.

  End at or above 2^40 gives OUT_OF_RANGE; registering the same channel twice gives INVALID_CHANNEL. UNREGISTER_CHANNEL runs `stop_channel` (if bound), drops the ranges (unmapping when the TSG's last user goes), then `release_channel`.
- rmCtrlFd is not checked, the same as nvidia-uvm. So no fd resolution and no `nvdev.rs` change.

Simplifications compared with nvidia-uvm:
- Tables live until the VA space is unregistered; empty ones are not freed.
- Every invalidate is `tlb_invalidate_all` rather than a targeted VA invalidate.
- No PMA sub-allocation.
- No L2 invalidate at unmap, so `bNeedL2InvalidateAtUnmap` is ignored.
- UVM's internal VA space stays RM-managed, because we need no flat vidmem mapping.
- Each commit waits for the GPU; there are no trackers.
- The wait is bounded by a spin count (TIMEOUT); the error notifier is checked for RC.
- SMC partitions get NOT_SUPPORTED.

**Verified (host, no GPU):**
- `cargo test -p linux-abi --target x86_64-unknown-linux-gnu` passes 29 tests. They drive the ioctl flow (register, cuMemAlloc-style map/split/unmap/free, channel registration and TSG sharing, close teardown) against a fake GPU that runs the page-table ops and walks the tables like the GMMU.
- Further tests check PTE/PDE bits against dev_mmu.h, and host/CE method words against clc56f.h / clc7b5.h.
- `cargo build -p linux-abi --features nvidia --target x86_64-unknown-none` builds `RmGpuOps` against nvidia-glue's bindgen signatures.
- `glimmer-kernel` still builds.

**Unproven (needs the 4090):** every hardware effect. In particular:
- the CE writes and the TLB invalidate taking effect;
- the doorbell sequence;
- RM accepting our root in `set_page_directory`;
- `gpuPhysOffset` being the physical address for contiguous `memory_alloc_fb`;
- `memory_cpu_map` working in nvidia-glue;
- the GP100_UVM_SW object existing on our RM build;
- `bind_channel_resources` matching resources by id when they are passed in alignment order.

## What the process core must provide

The `linux_abi::ProcessCore` trait is the whole contract: user memory copy with fault checks; map/unmap/protect at fixed or hinted addresses with anonymous or physical backing and WB/WC/UC caching; brk; FS base per thread; threads with TLS, set/clear-tid; futex wait/wake with timeout; sleep and yield; signals to a thread; pid/tid; monotonic and wall time; CPU count. The SYSCALL entry calls `Linux::syscall(rax, [rdi, rsi, rdx, r10, r8, r9])`.

## Remaining steps

1. Process core implements `ProcessCore`; boot a static then a dynamic glibc program (`/bin/true`, then `hello`) from the boot image.
2. `nvidia-glue` lands; bind `NvRm` to `RmFile::open` / `rm_ioctl` / `rm_mmap_info`.
3. Our UVM (table above). The RM flow is written and tested on the host (see "How our UVM drives the GPU"). Still to do: the kernel creates `linux_abi::uvm_rm::new_uvm()` for `/dev/nvidia-uvm`, turns on linux-abi's `nvidia` feature, and we verify it on hardware.
4. `cuInit` → `cuDeviceGetName` → `cuMemAlloc` → `cuLaunchKernel` on Gojira's 4090 under our kernel.
5. A model runs (llama.cpp CUDA build).
