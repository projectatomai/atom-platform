//! RM API smoke test: what a CUDA process does first on nvidiactl.
use nvidia_glue::bindings::*;
use nvidia_glue::rmapi::{rm_ioctl, RmFile};

const NV_ESC_RM_FREE: u32 = 0x29;
const NV_ESC_RM_ALLOC: u32 = 0x2B;
const NV01_ROOT_CLIENT: u32 = 0x41;

fn bytes<T>(v: &mut T) -> &mut [u8] {
    unsafe { core::slice::from_raw_parts_mut(v as *mut T as *mut u8, core::mem::size_of::<T>()) }
}

pub fn run() {
    let f = RmFile::open(None).expect("open nvidiactl");

    let mut v: nv_ioctl_rm_api_version_t = unsafe { core::mem::zeroed() };
    v.cmd = NV_RM_API_VERSION_CMD_STRICT;
    for (i, b) in nvidia_glue::VERSION.bytes().enumerate() {
        v.versionString[i] = b as _;
    }
    let r = rm_ioctl(&f, NV_ESC_CHECK_VERSION_STR, bytes(&mut v));
    println!("rmapi: CHECK_VERSION_STR {} -> {r:?} (reply {})", nvidia_glue::VERSION, v.reply);
    assert!(r.is_ok());

    let mut cards: [nv_ioctl_card_info_t; 2] = unsafe { core::mem::zeroed() };
    let r = rm_ioctl(&f, NV_ESC_CARD_INFO, bytes(&mut cards));
    println!("rmapi: CARD_INFO -> {r:?}, valid {}", cards.iter().filter(|c| c.valid != 0).count());

    // NVOS21_PARAMETERS: hRoot, hObjectParent, hObjectNew, hClass, pAllocParms, paramsSize, status
    #[repr(C)]
    struct Alloc { root: u32, parent: u32, new: u32, class: u32, params: u64, size: u32, status: u32 }
    let mut a = Alloc { root: 0, parent: 0, new: 0, class: NV01_ROOT_CLIENT, params: 0, size: 0, status: !0 };
    let r = rm_ioctl(&f, NV_ESC_RM_ALLOC, bytes(&mut a));
    println!("rmapi: RM_ALLOC root client -> {r:?}, status {:#x}, handle {:#x}", a.status, a.new);
    assert!(r.is_ok() && a.status == 0 && a.new != 0);

    #[repr(C)]
    struct Free { root: u32, parent: u32, old: u32, status: u32 }
    let mut fr = Free { root: a.new, parent: 0, old: a.new, status: !0 };
    let r = rm_ioctl(&f, NV_ESC_RM_FREE, bytes(&mut fr));
    println!("rmapi: RM_FREE -> {r:?}, status {:#x}", fr.status);

    let g = f.clone();
    drop(f);
    drop(g);
    println!("rmapi: closed");
}

/// The unified-memory interface: a session needs no GPU.
pub fn run_uvm() {
    use nvidia_glue::uvm::bindings::*;
    let mut s: nvgpuSessionHandle_t = core::ptr::null_mut();
    let st = unsafe { rm_gpu_ops_create_session(core::ptr::null_mut(), &mut s) };
    println!("uvm: create_session -> {st:#x}, session {:?}", s);
    assert!(st == 0 && !s.is_null());
    let st = unsafe { rm_gpu_ops_destroy_session(core::ptr::null_mut(), s) };
    println!("uvm: destroy_session -> {st:#x}; GPUs with UUIDs: {}", nvidia_glue::uvm::gpu_uuids().len());
}
