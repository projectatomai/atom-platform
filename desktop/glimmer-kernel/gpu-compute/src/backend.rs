//! The RM backend: one shared escape-level encoding over a tiny transport.
//!
//! Layering:
//!
//! ```text
//!   gpu layer  ──uses──▶  RmBackend (alloc/control/free/map/...)      object-level API
//!                              ▲
//!                    RmClient<E: Escape>                               escape encoding (shared)
//!                              ▲
//!          ┌───────────────────┴────────────────────┐
//!   LinuxEscape (/dev/nvidia*, ioctl, mmap)    in-kernel adapter over nvidia-glue
//!   [backend_linux, `linux` feature]           RmFile::open / rm_ioctl / rm_mmap_info
//! ```
//!
//! An [`Escape`] transport only has to (1) open the control node or a GPU
//! node, (2) run escape `nr` with a byte buffer on such a file, and (3) after
//! `NV_ESC_RM_MAP_MEMORY` has attached a mapping context to a file, make that
//! mapping visible to the CPU. Everything else (parameter blocks, pointers,
//! the version check, `NV_ESC_REGISTER_FD`, which node maps what) is done once,
//! here, for every transport.

use crate::error::{Error, Result};
use crate::rm::escape::*;
use crate::rm::nvos::*;
use crate::rm::{Abi, NvHandle, Pod, SUPPORTED_VERSIONS, classes, cstr, set_cstr};
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

/// Minimal OS transport for RM escapes.
pub trait Escape {
    /// An open RM node (`/dev/nvidiactl` or `/dev/nvidiaN` on Linux; an `RmFile` in our kernel).
    type File;

    /// Opens the control node (`None`) or GPU node `minor` (`Some`).
    fn open(&mut self, minor: Option<u32>) -> Result<Self::File>;
    /// Closes a node (drops any mapping context it holds).
    fn close(&mut self, file: Self::File);
    /// The number the RM uses to name this file inside parameter blocks
    /// (`nv_ioctl_register_fd_t.ctl_fd`, `*_with_fd.fd`).
    fn fd_number(&self, file: &Self::File) -> i32;
    /// Runs escape `nr` with `args` as the in/out parameter block.
    fn escape(&mut self, file: &Self::File, nr: u32, args: &mut [u8]) -> Result<()>;
    /// After `NV_ESC_RM_MAP_MEMORY` targeted `file`, maps its `len` bytes for the CPU.
    ///
    /// # Safety
    /// The returned memory aliases device or DMA memory; the caller owns its lifetime.
    unsafe fn map(&mut self, file: &Self::File, len: usize) -> Result<*mut u8>;
    /// Undoes [`Escape::map`].
    ///
    /// # Safety
    /// `ptr`/`len` must come from a previous `map` and not be used afterwards.
    unsafe fn unmap(&mut self, ptr: *mut u8, len: usize);
}

/// Information about one GPU from `NV_ESC_CARD_INFO`.
#[derive(Clone, Copy, Debug)]
pub struct CardInfo {
    pub gpu_id: u32,
    pub minor: u32,
    pub pci_domain: u32,
    pub pci_bus: u8,
    pub pci_slot: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub fb_size: u64,
}

/// Which node a CPU mapping goes through (the Linux RM maps BAR memory
/// through a GPU node and system memory through the control node).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapVia {
    /// Video memory or register apertures (BAR0/BAR1): GPU node.
    Gpu,
    /// System memory: control node.
    Control,
}

/// A CPU mapping of an RM memory object.
#[derive(Debug)]
pub struct CpuMapping {
    pub ptr: *mut u8,
    pub len: usize,
    /// `pLinearAddress` as returned by the RM (an mmap cookie on Linux).
    pub linear: u64,
    pub(crate) slot: usize,
}

/// What to do when the driver is not exactly one of the releases in [`Abi::ALL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionPolicy {
    /// Require an exact supported release (strict `NV_ESC_CHECK_VERSION_STR`).
    Exact,
    /// Accept a driver with the same major version as a supported release
    /// (relaxed check) and use that release's ABI. The ABI structs were only
    /// verified for the exact releases; use for experiments.
    SameMajor,
}

/// Object-level RM API used by the gpu layer.
pub trait RmBackend {
    /// The root client handle.
    fn client(&self) -> NvHandle;
    /// The driver version string the RM reported.
    fn driver_version(&self) -> &str;
    /// The RM ABI selected for that driver.
    fn abi(&self) -> Abi;
    /// Lists GPUs (`NV_ESC_CARD_INFO`).
    fn card_info(&mut self) -> Result<Vec<CardInfo>>;
    /// Opens and registers the GPU node for `minor` (needed before NV01_DEVICE_0 alloc).
    fn open_gpu(&mut self, minor: u32) -> Result<()>;
    /// `NV_ESC_RM_ALLOC` (NVOS21): allocates object of `class` under `parent`;
    /// `params` is the class's allocation parameter block (empty for none).
    fn alloc(&mut self, parent: NvHandle, class: u32, params: &mut [u8]) -> Result<NvHandle>;
    /// `NV_ESC_RM_FREE` (NVOS00).
    fn free(&mut self, parent: NvHandle, object: NvHandle) -> Result<()>;
    /// `NV_ESC_RM_CONTROL` (NVOS54).
    fn control(&mut self, object: NvHandle, cmd: u32, params: &mut [u8]) -> Result<()>;
    /// `NV_ESC_RM_ALLOC_MEMORY` (NVOS02, "Nv01AllocMemory"), e.g. NV01_MEMORY_SYSTEM_OS_DESCRIPTOR.
    fn alloc_memory64(
        &mut self,
        parent: NvHandle,
        class: u32,
        flags: u32,
        address: u64,
        limit: u64,
    ) -> Result<NvHandle>;
    /// `NV_ESC_RM_MAP_MEMORY` (NVOS33) plus the transport's map step.
    fn map_memory(
        &mut self,
        device: NvHandle,
        memory: NvHandle,
        offset: u64,
        length: u64,
        flags: u32,
        via: MapVia,
    ) -> Result<CpuMapping>;
    /// `NV_ESC_RM_UNMAP_MEMORY` (NVOS34) plus the transport's unmap step.
    fn unmap_memory(&mut self, device: NvHandle, memory: NvHandle, mapping: CpuMapping) -> Result<()>;
    /// `NV_ESC_RM_MAP_MEMORY_DMA` (NVOS46): maps `memory` into the GPU VA space behind `dma`.
    /// Returns the GPU virtual address.
    #[allow(clippy::too_many_arguments)]
    fn map_dma(
        &mut self,
        device: NvHandle,
        dma: NvHandle,
        memory: NvHandle,
        offset: u64,
        length: u64,
        flags: u32,
        dma_offset: u64,
    ) -> Result<u64>;
    /// `NV_ESC_RM_UNMAP_MEMORY_DMA` (NVOS47).
    fn unmap_dma(
        &mut self,
        device: NvHandle,
        dma: NvHandle,
        memory: NvHandle,
        flags: u32,
        dma_offset: u64,
    ) -> Result<()>;
}

/// Typed helpers over [`RmBackend`].
pub trait RmBackendExt: RmBackend {
    fn alloc_with<T: Pod>(&mut self, parent: NvHandle, class: u32, params: &mut T) -> Result<NvHandle> {
        self.alloc(parent, class, params.as_bytes_mut())
    }
    fn alloc_noparams(&mut self, parent: NvHandle, class: u32) -> Result<NvHandle> {
        self.alloc(parent, class, &mut [])
    }
    fn control_with<T: Pod>(&mut self, object: NvHandle, cmd: u32, params: &mut T) -> Result<()> {
        self.control(object, cmd, params.as_bytes_mut())
    }
}
impl<B: RmBackend + ?Sized> RmBackendExt for B {}

fn as_ptr(buf: &mut [u8]) -> u64 {
    if buf.is_empty() { 0 } else { buf.as_mut_ptr() as u64 }
}

/// [`RmBackend`] over any [`Escape`] transport.
pub struct RmClient<E: Escape> {
    esc: E,
    ctl: Option<E::File>,
    gpu: Option<(u32, E::File)>,
    client: NvHandle,
    version: String,
    abi: Abi,
    /// Files that carry live CPU mappings (one per mapping: the RM keeps one mmap context per file).
    map_files: Vec<Option<E::File>>,
}

impl<E: Escape> RmClient<E> {
    /// Opens the control node, checks the RM version and allocates a root client.
    pub fn open(mut esc: E, policy: VersionPolicy) -> Result<Self> {
        let ctl = esc.open(None)?;
        let mut me = RmClient {
            esc,
            ctl: Some(ctl),
            gpu: None,
            client: 0,
            version: String::new(),
            abi: Abi::R620_70_06,
            map_files: Vec::new(),
        };
        (me.version, me.abi) = me.check_version(policy)?;
        // Root client: hRoot = parent = new = 0, no params; the RM returns the handle.
        let mut p = NVOS21_PARAMETERS {
            hRoot: 0,
            hObjectParent: 0,
            hObjectNew: 0,
            hClass: classes::NV01_ROOT_CLIENT,
            pAllocParms: 0,
            paramsSize: 0,
            status: 0,
        };
        me.ctl_escape(NV_ESC_RM_ALLOC, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("alloc root client", p.status));
        }
        me.client = p.hObjectNew;
        Ok(me)
    }

    /// The transport (e.g. to inspect a test fake).
    pub fn transport(&self) -> &E {
        &self.esc
    }
    pub fn transport_mut(&mut self) -> &mut E {
        &mut self.esc
    }

    fn ctl(&self) -> &E::File {
        self.ctl.as_ref().expect("control node open")
    }

    fn ctl_escape(&mut self, nr: u32, args: &mut [u8]) -> Result<()> {
        let ctl = self.ctl.as_ref().expect("control node open");
        self.esc.escape(ctl, nr, args)
    }

    /// Asks the driver for its version (query), selects the matching [`Abi`],
    /// then runs the strict (or, under [`VersionPolicy::SameMajor`], relaxed)
    /// check with that release's string.
    fn check_version(&mut self, policy: VersionPolicy) -> Result<(String, Abi)> {
        let mut q = nv_ioctl_rm_api_version_t { cmd: NV_RM_API_VERSION_CMD_QUERY, reply: 0, versionString: [0; 64] };
        self.ctl_escape(NV_ESC_CHECK_VERSION_STR, q.as_bytes_mut())?;
        let found = String::from(cstr(&q.versionString));
        let mismatch = |found: String| Error::VersionMismatch { expected: SUPPORTED_VERSIONS, found };
        let (abi, cmd) = match (Abi::from_version(&found), policy) {
            (Some(a), _) => (a, NV_RM_API_VERSION_CMD_STRICT),
            (None, VersionPolicy::SameMajor) => match Abi::same_major(&found) {
                Some(a) => (a, NV_RM_API_VERSION_CMD_RELAXED),
                None => return Err(mismatch(found)),
            },
            (None, VersionPolicy::Exact) => return Err(mismatch(found)),
        };
        let mut c = nv_ioctl_rm_api_version_t { cmd, reply: 0, versionString: [0; 64] };
        set_cstr(&mut c.versionString, abi.version());
        // The Linux escape returns -EINVAL when the check fails.
        self.ctl_escape(NV_ESC_CHECK_VERSION_STR, c.as_bytes_mut()).map_err(|_| mismatch(found.clone()))?;
        if c.reply != NV_RM_API_VERSION_REPLY_RECOGNIZED {
            return Err(mismatch(found));
        }
        Ok((found, abi))
    }

    fn open_registered(&mut self, minor: u32) -> Result<E::File> {
        let f = self.esc.open(Some(minor))?;
        let mut reg = nv_ioctl_register_fd_t { ctl_fd: self.esc.fd_number(self.ctl()) };
        if let Err(e) = self.esc.escape(&f, NV_ESC_REGISTER_FD, reg.as_bytes_mut()) {
            self.esc.close(f);
            return Err(e);
        }
        Ok(f)
    }
}

impl<E: Escape> Drop for RmClient<E> {
    fn drop(&mut self) {
        if self.client != 0 {
            let mut p = NVOS00_PARAMETERS { hRoot: self.client, hObjectParent: 0, hObjectOld: self.client, status: 0 };
            let _ = self.ctl_escape(NV_ESC_RM_FREE, p.as_bytes_mut());
        }
        for f in self.map_files.drain(..).flatten() {
            self.esc.close(f);
        }
        if let Some((_, f)) = self.gpu.take() {
            self.esc.close(f);
        }
        if let Some(f) = self.ctl.take() {
            self.esc.close(f);
        }
    }
}

impl<E: Escape> RmBackend for RmClient<E> {
    fn client(&self) -> NvHandle {
        self.client
    }

    fn driver_version(&self) -> &str {
        &self.version
    }

    fn abi(&self) -> Abi {
        self.abi
    }

    fn card_info(&mut self) -> Result<Vec<CardInfo>> {
        const N: usize = 32; // NV_MAX_DEVICES
        let mut cards = [nv_ioctl_card_info_t::zeroed(); N];
        // SAFETY: an array of Pod is Pod-like bytes.
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(cards.as_mut_ptr() as *mut u8, N * size_of::<nv_ioctl_card_info_t>())
        };
        self.ctl_escape(NV_ESC_CARD_INFO, bytes)?;
        Ok(cards
            .iter()
            .filter(|c| c.valid != 0)
            .map(|c| CardInfo {
                gpu_id: c.gpu_id,
                minor: c.minor_number,
                pci_domain: c.pci_info.domain,
                pci_bus: c.pci_info.bus,
                pci_slot: c.pci_info.slot,
                vendor_id: c.pci_info.vendor_id,
                device_id: c.pci_info.device_id,
                fb_size: c.fb_size,
            })
            .collect())
    }

    fn open_gpu(&mut self, minor: u32) -> Result<()> {
        if self.gpu.as_ref().map(|g| g.0) == Some(minor) {
            return Ok(());
        }
        let f = self.open_registered(minor)?;
        if let Some((_, old)) = self.gpu.replace((minor, f)) {
            self.esc.close(old);
        }
        Ok(())
    }

    fn alloc(&mut self, parent: NvHandle, class: u32, params: &mut [u8]) -> Result<NvHandle> {
        let mut p = NVOS21_PARAMETERS {
            hRoot: self.client,
            hObjectParent: parent,
            hObjectNew: 0,
            hClass: class,
            pAllocParms: as_ptr(params),
            paramsSize: params.len() as u32,
            status: 0,
        };
        self.ctl_escape(NV_ESC_RM_ALLOC, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("RM alloc", p.status));
        }
        Ok(p.hObjectNew)
    }

    fn free(&mut self, parent: NvHandle, object: NvHandle) -> Result<()> {
        let mut p = NVOS00_PARAMETERS { hRoot: self.client, hObjectParent: parent, hObjectOld: object, status: 0 };
        self.ctl_escape(NV_ESC_RM_FREE, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("RM free", p.status));
        }
        Ok(())
    }

    fn control(&mut self, object: NvHandle, cmd: u32, params: &mut [u8]) -> Result<()> {
        let mut p = NVOS54_PARAMETERS {
            hClient: self.client,
            hObject: object,
            cmd,
            flags: 0,
            params: as_ptr(params),
            paramsSize: params.len() as u32,
            status: 0,
        };
        self.ctl_escape(NV_ESC_RM_CONTROL, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("RM control", p.status));
        }
        Ok(())
    }

    fn alloc_memory64(
        &mut self,
        parent: NvHandle,
        class: u32,
        flags: u32,
        address: u64,
        limit: u64,
    ) -> Result<NvHandle> {
        let mut p = nv_ioctl_nvos02_parameters_with_fd {
            params: NVOS02_PARAMETERS {
                hRoot: self.client,
                hObjectParent: parent,
                hObjectNew: 0,
                hClass: class,
                flags,
                pMemory: address,
                limit,
                status: 0,
            },
            fd: -1,
        };
        // NV_ESC_RM_ALLOC_MEMORY is only accepted on a GPU node.
        let gpu = &self.gpu.as_ref().ok_or(Error::NoDevice)?.1;
        self.esc.escape(gpu, NV_ESC_RM_ALLOC_MEMORY, p.as_bytes_mut())?;
        if p.params.status != 0 {
            return Err(Error::rm("RM alloc memory (NVOS02)", p.params.status));
        }
        Ok(p.params.hObjectNew)
    }

    fn map_memory(
        &mut self,
        device: NvHandle,
        memory: NvHandle,
        offset: u64,
        length: u64,
        flags: u32,
        via: MapVia,
    ) -> Result<CpuMapping> {
        // One fresh file per mapping: the RM attaches exactly one mmap context to the file named in `fd`.
        let file = match via {
            MapVia::Gpu => {
                let minor = self.gpu.as_ref().ok_or(Error::NoDevice)?.0;
                self.open_registered(minor)?
            }
            MapVia::Control => self.esc.open(None)?,
        };
        let mut p = nv_ioctl_nvos33_parameters_with_fd {
            params: NVOS33_PARAMETERS {
                hClient: self.client,
                hDevice: device,
                hMemory: memory,
                offset,
                length,
                pLinearAddress: 0,
                status: 0,
                flags,
            },
            fd: self.esc.fd_number(&file),
        };
        let r = self.ctl_escape(NV_ESC_RM_MAP_MEMORY, p.as_bytes_mut()).and_then(|_| {
            if p.params.status != 0 { Err(Error::rm("RM map memory (NVOS33)", p.params.status)) } else { Ok(()) }
        });
        if let Err(e) = r {
            self.esc.close(file);
            return Err(e);
        }
        // SAFETY: the RM just attached a mapping context of `length` bytes to `file`.
        let ptr = match unsafe { self.esc.map(&file, length as usize) } {
            Ok(p) => p,
            Err(e) => {
                self.esc.close(file);
                return Err(e);
            }
        };
        let slot = match self.map_files.iter().position(|s| s.is_none()) {
            Some(i) => {
                self.map_files[i] = Some(file);
                i
            }
            None => {
                self.map_files.push(Some(file));
                self.map_files.len() - 1
            }
        };
        Ok(CpuMapping { ptr, len: length as usize, linear: p.params.pLinearAddress, slot })
    }

    fn unmap_memory(&mut self, device: NvHandle, memory: NvHandle, mapping: CpuMapping) -> Result<()> {
        // SAFETY: the mapping came from map_memory and is consumed here.
        unsafe { self.esc.unmap(mapping.ptr, mapping.len) };
        let mut p = NVOS34_PARAMETERS {
            hClient: self.client,
            hDevice: device,
            hMemory: memory,
            pLinearAddress: mapping.linear,
            status: 0,
            flags: 0,
        };
        let r = self.ctl_escape(NV_ESC_RM_UNMAP_MEMORY, p.as_bytes_mut());
        if let Some(f) = self.map_files.get_mut(mapping.slot).and_then(Option::take) {
            self.esc.close(f);
        }
        r?;
        if p.status != 0 {
            return Err(Error::rm("RM unmap memory (NVOS34)", p.status));
        }
        Ok(())
    }

    fn map_dma(
        &mut self,
        device: NvHandle,
        dma: NvHandle,
        memory: NvHandle,
        offset: u64,
        length: u64,
        flags: u32,
        dma_offset: u64,
    ) -> Result<u64> {
        let mut p = NVOS46_PARAMETERS {
            hClient: self.client,
            hDevice: device,
            hDma: dma,
            hMemory: memory,
            offset,
            length,
            flags,
            flags2: 0,
            kindOverride: 0,
            dmaOffset: dma_offset,
            status: 0,
        };
        self.ctl_escape(NV_ESC_RM_MAP_MEMORY_DMA, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("RM map memory dma (NVOS46)", p.status));
        }
        Ok(p.dmaOffset)
    }

    fn unmap_dma(
        &mut self,
        device: NvHandle,
        dma: NvHandle,
        memory: NvHandle,
        flags: u32,
        dma_offset: u64,
    ) -> Result<()> {
        let mut p = NVOS47_PARAMETERS {
            hClient: self.client,
            hDevice: device,
            hDma: dma,
            hMemory: memory,
            flags,
            dmaOffset: dma_offset,
            size: 0,
            status: 0,
        };
        self.ctl_escape(NV_ESC_RM_UNMAP_MEMORY_DMA, p.as_bytes_mut())?;
        if p.status != 0 {
            return Err(Error::rm("RM unmap memory dma (NVOS47)", p.status));
        }
        Ok(())
    }
}
