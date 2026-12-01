//! RM class ids used for compute on Ada (`class/cl*.h`, release 620.70.06).

pub const NV01_ROOT: u32 = 0x0000;
pub const NV01_ROOT_NON_PRIV: u32 = 0x0001;
/// Userspace clients are always forced to this class by the Linux escape layer.
pub const NV01_ROOT_CLIENT: u32 = 0x0041;
pub const NV01_DEVICE_0: u32 = 0x0080;
pub const NV20_SUBDEVICE_0: u32 = 0x2080;

pub const NV01_MEMORY_SYSTEM: u32 = 0x003e;
pub const NV01_MEMORY_LOCAL_USER: u32 = 0x0040;
pub const NV01_MEMORY_VIRTUAL: u32 = 0x0070;
pub const NV01_MEMORY_SYSTEM_OS_DESCRIPTOR: u32 = 0x0071;
pub const NV50_MEMORY_VIRTUAL: u32 = 0x50a0;

pub const FERMI_VASPACE_A: u32 = 0x90f1;
pub const FERMI_CONTEXT_SHARE_A: u32 = 0x9067;
pub const KEPLER_CHANNEL_GROUP_A: u32 = 0xa06c;
pub const AMPERE_CHANNEL_GPFIFO_A: u32 = 0xc56f;

/// Usermode (doorbell) classes. Ada exposes TURING_USERMODE_A; all share the
/// NVC361 register layout (`NVC361_NOTIFY_CHANNEL_PENDING` at 0x90).
pub const VOLTA_USERMODE_A: u32 = 0xc361;
pub const TURING_USERMODE_A: u32 = 0xc461;
pub const HOPPER_USERMODE_A: u32 = 0xc661;

pub const AMPERE_DMA_COPY_B: u32 = 0xc7b5;
pub const AMPERE_COMPUTE_A: u32 = 0xc6c0;
pub const AMPERE_COMPUTE_B: u32 = 0xc7c0;
/// Ada (AD10x) compute class. Method layout is NVC6C0-compatible and launches use QMD V03_00.
pub const ADA_COMPUTE_A: u32 = 0xc9c0;
pub const GT200_DEBUGGER: u32 = 0x83de;
