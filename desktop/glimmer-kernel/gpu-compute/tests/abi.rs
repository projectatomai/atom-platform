//! Every size, offset, constant and bit field in tests/data/rm-abi.txt (gcc
//! against the real 620.70.06 headers) and tests/data/rm-abi-595.91.07.txt
//! (the 595.91.07 headers) must match the Rust definitions for that ABI, and
//! every entry in each file must be covered here.

mod common;

use common::Golden;
use gpu_compute::gpu::pushbuf as pb;
use gpu_compute::gpu::qmd;
use gpu_compute::rm::Abi;
use gpu_compute::rm::classes::*;
use gpu_compute::rm::ctrl::*;
use gpu_compute::rm::escape::*;
use gpu_compute::rm::flags::*;
use gpu_compute::rm::methods::*;
use gpu_compute::rm::nvos::*;
use std::collections::{HashMap, HashSet};
use std::mem::{offset_of, size_of};

struct Check {
    g: Golden,
    seen: HashSet<String>,
    errors: Vec<String>,
}

impl Check {
    fn size(&mut self, name: &str, rust: usize) {
        self.seen.insert(format!("size {name}"));
        match self.g.sizes.get(name) {
            Some(&c) if c == rust as u64 => {}
            Some(&c) => self.errors.push(format!("size {name}: C {c}, Rust {rust}")),
            None => self.errors.push(format!("size {name}: not in golden file")),
        }
    }
    fn offset(&mut self, name: &str, rust: usize) {
        self.seen.insert(format!("offset {name}"));
        match self.g.offsets.get(name) {
            Some(&c) if c == rust as u64 => {}
            Some(&c) => self.errors.push(format!("offset {name}: C {c}, Rust {rust}")),
            None => self.errors.push(format!("offset {name}: not in golden file")),
        }
    }
    fn konst(&mut self, name: &str, rust: u64) {
        self.seen.insert(format!("const {name}"));
        match self.g.consts.get(name) {
            Some(&c) if c == rust => {}
            Some(&c) => self.errors.push(format!("const {name}: C {c:#x}, Rust {rust:#x}")),
            None => self.errors.push(format!("const {name}: not in golden file")),
        }
    }
    fn field(&mut self, name: &str, rust: (u32, u32)) {
        self.seen.insert(format!("field {name}"));
        match self.g.fields.get(name) {
            Some(&c) if c == rust => {}
            Some(&c) => self.errors.push(format!("field {name}: C {}:{}, Rust {}:{}", c.0, c.1, rust.0, rust.1)),
            None => self.errors.push(format!("field {name}: not in golden file")),
        }
    }
}

macro_rules! sizes { ($c:ident; $($t:ident),* $(,)?) => { $( $c.size(stringify!($t), size_of::<$t>()); )* }; }
macro_rules! offs { ($c:ident; $t:ident: $($f:ident),* $(,)?) => {
    $( $c.offset(concat!(stringify!($t), ".", stringify!($f)), offset_of!($t, $f)); )*
}; }
macro_rules! consts { ($c:ident; $($k:ident),* $(,)?) => { $( $c.konst(stringify!($k), $k as u64); )* }; }
macro_rules! fields { ($c:ident; $($k:ident),* $(,)?) => { $( $c.field(stringify!($k), $k); )* }; }

#[test]
fn rm_abi_matches_620_70_06_headers() {
    check(Golden::load(), Abi::R620_70_06);
}

#[test]
fn rm_abi_matches_595_91_07_headers() {
    check(Golden::load_595(), Abi::R595_91_07);
}

#[test]
fn abi_versions() {
    assert_eq!(Abi::from_version("620.70.06"), Some(Abi::R620_70_06));
    assert_eq!(Abi::from_version("595.91.07"), Some(Abi::R595_91_07));
    assert_eq!(Abi::from_version("595.91.08"), None);
    assert_eq!(Abi::same_major("595.58.03"), Some(Abi::R595_91_07));
    assert_eq!(Abi::same_major("580.1.2"), None);
}

fn check(g: Golden, abi: Abi) {
    let mut c = Check { g, seen: HashSet::new(), errors: Vec::new() };

    sizes!(c; nv_ioctl_xfer_t, nv_pci_info_t, nv_ioctl_card_info_t, nv_ioctl_rm_api_version_t, nv_ioctl_register_fd_t,
        nv_ioctl_nvos02_parameters_with_fd, nv_ioctl_nvos33_parameters_with_fd,
        NVOS00_PARAMETERS, NVOS02_PARAMETERS, NVOS21_PARAMETERS, NVOS64_PARAMETERS, NVOS33_PARAMETERS,
        NVOS34_PARAMETERS, NVOS46_PARAMETERS, NVOS47_PARAMETERS, NVOS54_PARAMETERS, NVOS55_PARAMETERS,
        NV_MEMORY_ALLOCATION_PARAMS, NV_VASPACE_ALLOCATION_PARAMETERS, NV0000_ALLOC_PARAMETERS, NV0080_ALLOC_PARAMETERS, NV2080_ALLOC_PARAMETERS,
        NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS, NV83DE_ALLOC_PARAMETERS, NV_MEMORY_DESC_PARAMS,
        NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_PARAMS, NV0000_CTRL_GPU_GET_ATTACHED_IDS_PARAMS,
        NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS, NV0080_CTRL_GPU_GET_CLASSLIST_V2_PARAMS,
        NV2080_CTRL_GPU_GET_NAME_STRING_PARAMS, NV2080_CTRL_GPU_GET_GID_INFO_PARAMS, NV2080_CTRL_GR_INFO,
        NV2080_CTRL_GR_ROUTE_INFO, NV2080_CTRL_GR_GET_INFO_PARAMS, NV2080_CTRL_FB_FLUSH_GPU_CACHE_PARAMS,
        NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN_PARAMS, NVA06C_CTRL_GPFIFO_SCHEDULE_PARAMS, AmpereAControlGPFifo);

    offs!(c; nv_ioctl_xfer_t: cmd, size, ptr);
    offs!(c; nv_pci_info_t: bus, vendor_id, device_id);
    offs!(c; nv_ioctl_card_info_t: pci_info, gpu_id, interrupt_line, reg_address, fb_size, minor_number, dev_name);
    offs!(c; nv_ioctl_rm_api_version_t: reply, versionString);
    offs!(c; nv_ioctl_nvos02_parameters_with_fd: fd);
    offs!(c; nv_ioctl_nvos33_parameters_with_fd: fd);
    offs!(c; NVOS00_PARAMETERS: hObjectOld, status);
    offs!(c; NVOS02_PARAMETERS: hClass, flags, pMemory, limit, status);
    offs!(c; NVOS21_PARAMETERS: hClass, pAllocParms, paramsSize, status);
    offs!(c; NVOS64_PARAMETERS: pAllocParms, pRightsRequested, paramsSize, flags, status);
    offs!(c; NVOS33_PARAMETERS: hMemory, offset, length, pLinearAddress, status, flags);
    offs!(c; NVOS34_PARAMETERS: pLinearAddress, status, flags);
    offs!(c; NVOS46_PARAMETERS: hDma, hMemory, offset, length, flags, flags2, kindOverride, dmaOffset, status);
    offs!(c; NVOS47_PARAMETERS: flags, dmaOffset, size, status);
    offs!(c; NVOS54_PARAMETERS: cmd, flags, params, paramsSize, status);
    offs!(c; NVOS55_PARAMETERS: hClientSrc, hObjectSrc, flags, status);
    offs!(c; NV_MEMORY_ALLOCATION_PARAMS: attr, attr2, format, rangeLo, size, alignment, offset, limit, address,
        ctagOffset, hVASpace, tag, numaNode);
    offs!(c; NV_VASPACE_ALLOCATION_PARAMETERS: vaSize, bigPageSize, vaBase, pasid);
    offs!(c; NV0000_ALLOC_PARAMETERS: processName, pOsPidInfo);
    offs!(c; NV0080_ALLOC_PARAMETERS: flags, vaSpaceSize, vaMode);
    offs!(c; NV_MEMORY_VIRTUAL_ALLOCATION_PARAMS: limit, hVASpace);
    offs!(c; NV83DE_ALLOC_PARAMETERS: hClass3dObject);
    offs!(c; NV_MEMORY_DESC_PARAMS: addressSpace);
    offs!(c; NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_PARAMS: changelistNumber);
    offs!(c; NV0000_CTRL_GPU_GET_ID_INFO_V2_PARAMS: deviceInstance, numaId);
    offs!(c; NV2080_CTRL_GPU_GET_GID_INFO_PARAMS: data);
    offs!(c; NV2080_CTRL_GR_ROUTE_INFO: route);
    offs!(c; NV2080_CTRL_GR_GET_INFO_PARAMS: grInfoList, grRouteInfo);
    offs!(c; NV2080_CTRL_FB_FLUSH_GPU_CACHE_PARAMS: addressArraySize, memBlockSizeBytes, flags);
    offs!(c; AmpereAControlGPFifo: Put, GPGet, GPPut);

    consts!(c; NV_IOCTL_MAGIC, NV_IOCTL_BASE, NV_ESC_CARD_INFO, NV_ESC_REGISTER_FD, NV_ESC_ALLOC_OS_EVENT,
        NV_ESC_FREE_OS_EVENT, NV_ESC_STATUS_CODE, NV_ESC_CHECK_VERSION_STR, NV_ESC_IOCTL_XFER_CMD,
        NV_ESC_ATTACH_GPUS_TO_FD, NV_ESC_QUERY_DEVICE_INTR, NV_ESC_SYS_PARAMS, NV_ESC_EXPORT_TO_DMABUF_FD,
        NV_ESC_WAIT_OPEN_COMPLETE, NV_ESC_RM_ALLOC_MEMORY, NV_ESC_RM_ALLOC_OBJECT, NV_ESC_RM_FREE, NV_ESC_RM_CONTROL,
        NV_ESC_RM_ALLOC, NV_ESC_RM_DUP_OBJECT, NV_ESC_RM_SHARE, NV_ESC_RM_I2C_ACCESS, NV_ESC_RM_IDLE_CHANNELS,
        NV_ESC_RM_VID_HEAP_CONTROL, NV_ESC_RM_ACCESS_REGISTRY, NV_ESC_RM_MAP_MEMORY, NV_ESC_RM_UNMAP_MEMORY,
        NV_ESC_RM_GET_EVENT_DATA, NV_ESC_RM_ALLOC_CONTEXT_DMA2, NV_ESC_RM_ADD_VBLANK_CALLBACK,
        NV_ESC_RM_MAP_MEMORY_DMA, NV_ESC_RM_UNMAP_MEMORY_DMA, NV_ESC_RM_BIND_CONTEXT_DMA,
        NV_ESC_RM_EXPORT_OBJECT_TO_FD, NV_ESC_RM_IMPORT_OBJECT_FROM_FD, NV_ESC_RM_UPDATE_DEVICE_MAPPING_INFO,
        NV_ESC_RM_LOCKLESS_DIAGNOSTIC, NV_RM_API_VERSION_STRING_LENGTH, NV_RM_API_VERSION_CMD_STRICT,
        NV_RM_API_VERSION_CMD_RELAXED, NV_RM_API_VERSION_CMD_QUERY, NV_RM_API_VERSION_REPLY_UNRECOGNIZED,
        NV_RM_API_VERSION_REPLY_RECOGNIZED);
    consts!(c; NV01_ROOT, NV01_ROOT_NON_PRIV, NV01_ROOT_CLIENT, NV01_DEVICE_0, NV20_SUBDEVICE_0, NV01_MEMORY_SYSTEM,
        NV01_MEMORY_LOCAL_USER, NV01_MEMORY_VIRTUAL, NV01_MEMORY_SYSTEM_OS_DESCRIPTOR, NV50_MEMORY_VIRTUAL,
        FERMI_VASPACE_A, FERMI_CONTEXT_SHARE_A, KEPLER_CHANNEL_GROUP_A, AMPERE_CHANNEL_GPFIFO_A, VOLTA_USERMODE_A,
        TURING_USERMODE_A, HOPPER_USERMODE_A, AMPERE_DMA_COPY_B, AMPERE_COMPUTE_A, ADA_COMPUTE_A, GT200_DEBUGGER);
    consts!(c; NV0000_CTRL_CMD_SYSTEM_GET_BUILD_VERSION_V2, NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS,
        NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2, NV0080_CTRL_CMD_GPU_GET_CLASSLIST_V2, NV2080_CTRL_CMD_GPU_GET_NAME_STRING,
        NV2080_CTRL_CMD_GPU_GET_GID_INFO, NV2080_CTRL_CMD_GR_GET_INFO, NV2080_CTRL_CMD_FB_FLUSH_GPU_CACHE,
        NVC36F_CTRL_CMD_GPFIFO_GET_WORK_SUBMIT_TOKEN, NVA06C_CTRL_CMD_GPFIFO_SCHEDULE,
        NV0080_CTRL_GPU_CLASSLIST_MAX_SIZE, NV2080_GPU_MAX_NAME_STRING_LENGTH, NV0000_CTRL_GPU_MAX_ATTACHED_GPUS,
        NV0000_CTRL_SYSTEM_GET_BUILD_VERSION_V2_MAX_STRING_SIZE, NV2080_GPU_MAX_GID_LENGTH,
        NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_COUNT, NV2080_CTRL_GR_INFO_INDEX_SHADER_PIPE_SUB_COUNT,
        NV2080_CTRL_GR_INFO_INDEX_SM_VERSION, NV2080_CTRL_GR_INFO_INDEX_MAX_WARPS_PER_SM,
        NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_GPCS, NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_TPC_PER_GPC,
        NV2080_CTRL_GR_INFO_INDEX_LITTER_NUM_SM_PER_TPC, NV2080_CTRL_GR_INFO_INDEX_THREAD_STACK_SCALING_FACTOR,
        NV2080_CTRL_GR_INFO_SM_VERSION_8_9, NV2080_CTRL_FB_FLUSH_GPU_CACHE_MAX_ADDRESSES,
        NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK_YES, NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE_YES,
        NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE_FULL_CACHE, NV2080_GPU_CMD_GPU_GET_GID_FLAGS_FORMAT_BINARY,
        NV2080_ENGINE_TYPE_GRAPHICS, NV2080_ENGINE_TYPE_COPY0);
    fields!(c; NV2080_GPU_CMD_GPU_GET_GID_FLAGS_FORMAT);

    // The structs and fields that differ between releases.
    match abi {
        Abi::R620_70_06 => {
            sizes!(c; NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS, NV_CTXSHARE_ALLOCATION_PARAMETERS, NV_CHANNEL_ALLOC_PARAMS);
            offs!(c; NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS: engineType, bIsCallingContextVgpuPlugin, internalFlags);
            offs!(c; NV_CTXSHARE_ALLOCATION_PARAMETERS: subctxId);
            offs!(c; NV_CHANNEL_ALLOC_PARAMS: gpFifoOffset, gpFifoEntries, hContextShare, hVASpace, hUserdMemory,
                userdOffset, engineType, hObjectEccError, instanceMem, hPhysChannelGroup, errorNotifierMem, ProcessID,
                encryptIv, hmacNonce, tpcConfigID);
            fields!(c; NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK, NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE,
                NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE);
            c.field("NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_APERTURE", (2, 0));
        }
        Abi::R595_91_07 => {
            use gpu_compute::rm::v595::*;
            sizes!(c; NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS, NV_CTXSHARE_ALLOCATION_PARAMETERS, NV_CHANNEL_ALLOC_PARAMS);
            offs!(c; NV_CHANNEL_GROUP_ALLOCATION_PARAMETERS: engineType, bIsCallingContextVgpuPlugin);
            offs!(c; NV_CTXSHARE_ALLOCATION_PARAMETERS: subctxId);
            offs!(c; NV_CHANNEL_ALLOC_PARAMS: gpFifoOffset, gpFifoEntries, hContextShare, hVASpace, hUserdMemory,
                userdOffset, engineType, hObjectEccError, instanceMem, hPhysChannelGroup, errorNotifierMem, ProcessID,
                encryptIv, hmacNonce, tpcConfigID);
            fields!(c; NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_APERTURE, NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_WRITE_BACK,
                NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_INVALIDATE, NV2080_CTRL_FB_FLUSH_GPU_CACHE_FLAGS_FLUSH_MODE);
        }
    }

    consts!(c; NV_DEVICE_ALLOCATION_VAMODE_OPTIONAL_MULTIPLE_VASPACES, NV_DEVICE_ALLOCATION_VAMODE_SINGLE_VASPACE,
        NV_VASPACE_ALLOCATION_FLAGS_NONE, NV_VASPACE_ALLOCATION_FLAGS_IS_EXTERNALLY_OWNED,
        NV_VASPACE_ALLOCATION_FLAGS_ENABLE_PAGE_FAULTING, NV_VASPACE_ALLOCATION_FLAGS_REQUIRE_FIXED_OFFSET,
        NV_CTXSHARE_ALLOCATION_FLAGS_SUBCONTEXT_ASYNC, NV_MEMORY_VIRTUAL_SYSMEM_DYNAMIC_HVASPACE, NVOS32_TYPE_IMAGE,
        NVOS32_TYPE_NOTIFIER, NVOS32_ALLOC_FLAGS_MAP_NOT_REQUIRED, NVOS32_ALLOC_FLAGS_MEMORY_HANDLE_PROVIDED,
        NVOS32_ALLOC_FLAGS_ALIGNMENT_FORCE, NVOS32_ALLOC_FLAGS_IGNORE_BANK_PLACEMENT,
        NVOS32_ALLOC_FLAGS_PERSISTENT_VIDMEM, NVOS32_ALLOC_FLAGS_VIRTUAL, NVOS32_ATTR_PAGE_SIZE_DEFAULT,
        NVOS32_ATTR_PAGE_SIZE_4KB, NVOS32_ATTR_PAGE_SIZE_BIG, NVOS32_ATTR_PAGE_SIZE_HUGE, NVOS32_ATTR_LOCATION_VIDMEM,
        NVOS32_ATTR_LOCATION_PCI, NVOS32_ATTR_PHYSICALITY_DEFAULT, NVOS32_ATTR_PHYSICALITY_NONCONTIGUOUS,
        NVOS32_ATTR_PHYSICALITY_CONTIGUOUS, NVOS32_ATTR_PHYSICALITY_ALLOW_NONCONTIGUOUS,
        NVOS32_ATTR_COHERENCY_UNCACHED, NVOS32_ATTR_COHERENCY_CACHED, NVOS32_ATTR_COHERENCY_WRITE_COMBINE,
        NVOS32_ATTR2_ZBC_PREFER_NO_ZBC, NVOS32_ATTR2_GPU_CACHEABLE_YES, NVOS32_ATTR2_GPU_CACHEABLE_NO,
        NVOS32_ATTR2_PAGE_SIZE_HUGE_2MB, NVOS02_FLAGS_PHYSICALITY_CONTIGUOUS, NVOS02_FLAGS_PHYSICALITY_NONCONTIGUOUS,
        NVOS02_FLAGS_COHERENCY_UNCACHED, NVOS02_FLAGS_COHERENCY_CACHED, NVOS02_FLAGS_COHERENCY_WRITE_COMBINE,
        NVOS02_FLAGS_MAPPING_DEFAULT, NVOS02_FLAGS_MAPPING_NO_MAP, NVOS33_FLAGS_ACCESS_READ_WRITE,
        NVOS33_FLAGS_MAPPING_DEFAULT, NVOS33_FLAGS_MAPPING_DIRECT, NVOS46_FLAGS_ACCESS_READ_WRITE,
        NVOS46_FLAGS_32BIT_POINTER_ENABLE, NVOS46_FLAGS_CACHE_SNOOP_ENABLE, NVOS46_FLAGS_PAGE_SIZE_DEFAULT,
        NVOS46_FLAGS_PAGE_SIZE_4KB, NVOS46_FLAGS_PAGE_SIZE_BIG, NVOS46_FLAGS_PAGE_SIZE_HUGE,
        NVOS46_FLAGS_DMA_OFFSET_FIXED_FALSE, NVOS46_FLAGS_DMA_OFFSET_FIXED_TRUE);
    fields!(c; NV_CTXSHARE_ALLOCATION_FLAGS_SUBCONTEXT, NVOS32_ATTR_PAGE_SIZE, NVOS32_ATTR_LOCATION,
        NVOS32_ATTR_PHYSICALITY, NVOS32_ATTR_COHERENCY, NVOS32_ATTR2_ZBC, NVOS32_ATTR2_GPU_CACHEABLE,
        NVOS32_ATTR2_PAGE_SIZE_HUGE, NVOS02_FLAGS_PHYSICALITY, NVOS02_FLAGS_COHERENCY, NVOS02_FLAGS_MAPPING,
        NVOS33_FLAGS_ACCESS, NVOS33_FLAGS_MAPPING, NVOS46_FLAGS_ACCESS, NVOS46_FLAGS_32BIT_POINTER,
        NVOS46_FLAGS_CACHE_SNOOP, NVOS46_FLAGS_PAGE_SIZE, NVOS46_FLAGS_DMA_OFFSET_FIXED);

    // Methods.
    consts!(c; NVC56F_SET_OBJECT, NVC56F_NON_STALL_INTERRUPT, NVC56F_SEM_ADDR_LO, NVC56F_SEM_ADDR_HI,
        NVC56F_SEM_PAYLOAD_LO, NVC56F_SEM_PAYLOAD_HI, NVC56F_SEM_EXECUTE, NVC56F_WFI,
        NVC56F_SEM_EXECUTE_OPERATION_ACQUIRE, NVC56F_SEM_EXECUTE_OPERATION_RELEASE,
        NVC56F_SEM_EXECUTE_OPERATION_ACQ_CIRC_GEQ, NVC56F_SEM_EXECUTE_RELEASE_WFI_EN,
        NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_32BIT, NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT,
        NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP_DIS, NVC6C0_SET_OBJECT, NVC6C0_SEND_PCAS_A, NVC6C0_SEND_SIGNALING_PCAS2_B,
        NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_INVALIDATE_COPY_SCHEDULE,
        NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_PREFETCH_SCHEDULE, NVC6C0_SET_SHADER_LOCAL_MEMORY_A,
        NVC6C0_SET_SHADER_LOCAL_MEMORY_B, NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A,
        NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B, NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_C,
        NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_A, NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_B,
        NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_A, NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_B,
        NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI, NVC6C0_WAIT_FOR_IDLE, NVC7B5_OFFSET_IN_UPPER, NVC7B5_OFFSET_IN_LOWER,
        NVC7B5_OFFSET_OUT_UPPER, NVC7B5_OFFSET_OUT_LOWER, NVC7B5_LINE_LENGTH_IN, NVC7B5_LINE_COUNT, NVC7B5_LAUNCH_DMA,
        NVC7B5_SET_SEMAPHORE_A, NVC7B5_SET_SEMAPHORE_B, NVC7B5_SET_SEMAPHORE_PAYLOAD,
        NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE_NON_PIPELINED, NVC7B5_LAUNCH_DMA_FLUSH_ENABLE_TRUE,
        NVC7B5_LAUNCH_DMA_SEMAPHORE_TYPE_RELEASE_ONE_WORD_SEMAPHORE, NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT_PITCH,
        NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT_PITCH, NVC361_NOTIFY_CHANNEL_PENDING, NVC361_NV_USERMODE__SIZE);
    fields!(c; NVC56F_SEM_EXECUTE_OPERATION, NVC56F_SEM_EXECUTE_ACQUIRE_SWITCH_TSG, NVC56F_SEM_EXECUTE_RELEASE_WFI,
        NVC56F_SEM_EXECUTE_PAYLOAD_SIZE, NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP, NVC56F_SEM_ADDR_LO_OFFSET,
        NVC56F_SEM_ADDR_HI_OFFSET, NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_INSTRUCTION,
        NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_GLOBAL_DATA, NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_CONSTANT,
        NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE, NVC7B5_LAUNCH_DMA_FLUSH_ENABLE, NVC7B5_LAUNCH_DMA_SEMAPHORE_TYPE,
        NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT, NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT, NVC7B5_LAUNCH_DMA_MULTI_LINE_ENABLE,
        NVC7B5_LAUNCH_DMA_REMAP_ENABLE);

    // Pushbuffer and GPFIFO entry formats.
    c.field("NVC56F_DMA_INCR_ADDRESS", pb::NVC56F_DMA_INCR_ADDRESS);
    c.field("NVC56F_DMA_INCR_SUBCHANNEL", pb::NVC56F_DMA_INCR_SUBCHANNEL);
    c.field("NVC56F_DMA_INCR_COUNT", pb::NVC56F_DMA_INCR_COUNT);
    c.field("NVC56F_DMA_INCR_OPCODE", pb::NVC56F_DMA_INCR_OPCODE);
    c.konst("NVC56F_DMA_INCR_OPCODE_VALUE", pb::NVC56F_DMA_INCR_OPCODE_VALUE as u64);
    c.field("NVC56F_DMA_NONINCR_COUNT", pb::NVC56F_DMA_INCR_COUNT);
    c.konst("NVC56F_DMA_NONINCR_OPCODE_VALUE", pb::NVC56F_DMA_NONINCR_OPCODE_VALUE as u64);
    c.field("NVC56F_DMA_ONEINCR_COUNT", pb::NVC56F_DMA_INCR_COUNT);
    c.konst("NVC56F_DMA_ONEINCR_OPCODE_VALUE", pb::NVC56F_DMA_ONEINCR_OPCODE_VALUE as u64);
    c.field("NVC56F_DMA_IMMD_ADDRESS", pb::NVC56F_DMA_INCR_ADDRESS);
    c.field("NVC56F_DMA_IMMD_SUBCHANNEL", pb::NVC56F_DMA_INCR_SUBCHANNEL);
    c.field("NVC56F_DMA_IMMD_DATA", pb::NVC56F_DMA_IMMD_DATA);
    c.field("NVC56F_DMA_IMMD_OPCODE", pb::NVC56F_DMA_INCR_OPCODE);
    c.konst("NVC56F_DMA_IMMD_OPCODE_VALUE", pb::NVC56F_DMA_IMMD_OPCODE_VALUE as u64);
    c.field("NVC56F_GP_ENTRY0_GET", pb::NVC56F_GP_ENTRY0_GET);
    c.field("NVC56F_GP_ENTRY1_GET_HI", pb::NVC56F_GP_ENTRY1_GET_HI);
    c.field("NVC56F_GP_ENTRY1_LEVEL", pb::NVC56F_GP_ENTRY1_LEVEL);
    c.konst("NVC56F_GP_ENTRY1_LEVEL_MAIN", 0);
    c.field("NVC56F_GP_ENTRY1_LENGTH", pb::NVC56F_GP_ENTRY1_LENGTH);
    c.field("NVC56F_GP_ENTRY1_SYNC", pb::NVC56F_GP_ENTRY1_SYNC);

    // QMD V03_00.
    let q: &[(&str, (u32, u32))] = &[
        ("QMD_GROUP_ID", qmd::QMD_GROUP_ID),
        ("SM_GLOBAL_CACHING_ENABLE", qmd::SM_GLOBAL_CACHING_ENABLE),
        ("INVALIDATE_TEXTURE_HEADER_CACHE", qmd::INVALIDATE_TEXTURE_HEADER_CACHE),
        ("INVALIDATE_TEXTURE_SAMPLER_CACHE", qmd::INVALIDATE_TEXTURE_SAMPLER_CACHE),
        ("INVALIDATE_TEXTURE_DATA_CACHE", qmd::INVALIDATE_TEXTURE_DATA_CACHE),
        ("INVALIDATE_SHADER_DATA_CACHE", qmd::INVALIDATE_SHADER_DATA_CACHE),
        ("INVALIDATE_INSTRUCTION_CACHE", qmd::INVALIDATE_INSTRUCTION_CACHE),
        ("INVALIDATE_SHADER_CONSTANT_CACHE", qmd::INVALIDATE_SHADER_CONSTANT_CACHE),
        ("PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED", qmd::PROGRAM_PREFETCH_ADDR_LOWER_SHIFTED),
        ("CWD_MEMBAR_TYPE", qmd::CWD_MEMBAR_TYPE),
        ("API_VISIBLE_CALL_LIMIT", qmd::API_VISIBLE_CALL_LIMIT),
        ("SAMPLER_INDEX", qmd::SAMPLER_INDEX),
        ("CTA_RASTER_WIDTH", qmd::CTA_RASTER_WIDTH),
        ("CTA_RASTER_HEIGHT", qmd::CTA_RASTER_HEIGHT),
        ("CTA_RASTER_DEPTH", qmd::CTA_RASTER_DEPTH),
        ("DEPENDENT_QMD0_POINTER", qmd::DEPENDENT_QMD0_POINTER),
        ("DEPENDENT_QMD0_ENABLE", qmd::DEPENDENT_QMD0_ENABLE),
        ("DEPENDENT_QMD0_ACTION", qmd::DEPENDENT_QMD0_ACTION),
        ("DEPENDENT_QMD0_PREFETCH", qmd::DEPENDENT_QMD0_PREFETCH),
        ("SHARED_MEMORY_SIZE", qmd::SHARED_MEMORY_SIZE),
        ("MIN_SM_CONFIG_SHARED_MEM_SIZE", qmd::MIN_SM_CONFIG_SHARED_MEM_SIZE),
        ("MAX_SM_CONFIG_SHARED_MEM_SIZE", qmd::MAX_SM_CONFIG_SHARED_MEM_SIZE),
        ("QMD_VERSION", qmd::QMD_VERSION),
        ("QMD_MAJOR_VERSION", qmd::QMD_MAJOR_VERSION),
        ("CTA_THREAD_DIMENSION0", qmd::CTA_THREAD_DIMENSION0),
        ("CTA_THREAD_DIMENSION1", qmd::CTA_THREAD_DIMENSION1),
        ("CTA_THREAD_DIMENSION2", qmd::CTA_THREAD_DIMENSION2),
        ("REGISTER_COUNT_V", qmd::REGISTER_COUNT_V),
        ("TARGET_SM_CONFIG_SHARED_MEM_SIZE", qmd::TARGET_SM_CONFIG_SHARED_MEM_SIZE),
        ("SHADER_LOCAL_MEMORY_LOW_SIZE", qmd::SHADER_LOCAL_MEMORY_LOW_SIZE),
        ("BARRIER_COUNT", qmd::BARRIER_COUNT),
        ("RELEASE0_ADDRESS_LOWER", qmd::RELEASE0_ADDRESS_LOWER),
        ("RELEASE0_ADDRESS_UPPER", qmd::RELEASE0_ADDRESS_UPPER),
        ("RELEASE0_MEMBAR_TYPE", qmd::RELEASE0_MEMBAR_TYPE),
        ("RELEASE0_ENABLE", qmd::RELEASE0_ENABLE),
        ("RELEASE0_PAYLOAD64B", qmd::RELEASE0_PAYLOAD64B),
        ("RELEASE0_STRUCTURE_SIZE", qmd::RELEASE0_STRUCTURE_SIZE),
        ("RELEASE0_PAYLOAD_LOWER", qmd::RELEASE0_PAYLOAD_LOWER),
        ("RELEASE0_PAYLOAD_UPPER", qmd::RELEASE0_PAYLOAD_UPPER),
        ("PROGRAM_ADDRESS_LOWER", qmd::PROGRAM_ADDRESS_LOWER),
        ("PROGRAM_ADDRESS_UPPER", qmd::PROGRAM_ADDRESS_UPPER),
        ("SHADER_LOCAL_MEMORY_HIGH_SIZE", qmd::SHADER_LOCAL_MEMORY_HIGH_SIZE),
        ("PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED", qmd::PROGRAM_PREFETCH_ADDR_UPPER_SHIFTED),
        ("PROGRAM_PREFETCH_SIZE", qmd::PROGRAM_PREFETCH_SIZE),
        ("PROGRAM_PREFETCH_TYPE", qmd::PROGRAM_PREFETCH_TYPE),
        ("SASS_VERSION", qmd::SASS_VERSION),
    ];
    for (n, f) in q {
        c.field(&format!("NVC6C0_QMDV03_00_{n}"), *f);
    }
    for i in 0..2u32 {
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_VALID_{i}"), qmd::constant_buffer_valid(i));
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_ADDR_LOWER_{i}"), qmd::constant_buffer_addr_lower(i));
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_ADDR_UPPER_{i}"), qmd::constant_buffer_addr_upper(i));
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_PREFETCH_POST_{i}"), qmd::constant_buffer_prefetch_post(i));
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_INVALIDATE_{i}"), qmd::constant_buffer_invalidate(i));
        c.field(&format!("NVC6C0_QMDV03_00_CONSTANT_BUFFER_SIZE_SHIFTED4_{i}"), qmd::constant_buffer_size_shifted4(i));
    }
    c.konst("NVC6C0_QMDV03_00_CWD_MEMBAR_TYPE_L1_SYSMEMBAR", qmd::CWD_MEMBAR_TYPE_L1_SYSMEMBAR as u64);
    c.konst("NVC6C0_QMDV03_00_API_VISIBLE_CALL_LIMIT_NO_CHECK", qmd::API_VISIBLE_CALL_LIMIT_NO_CHECK as u64);
    c.konst("NVC6C0_QMDV03_00_SAMPLER_INDEX_VIA_HEADER_INDEX", qmd::SAMPLER_INDEX_VIA_HEADER_INDEX as u64);
    c.konst(
        "NVC6C0_QMDV03_00_RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD",
        qmd::RELEASE0_STRUCTURE_SIZE_SEMAPHORE_ONE_WORD as u64,
    );

    // USERD offsets used by submit.
    assert_eq!(USERD_GP_PUT_OFFSET as u64, c.g.offsets["AmpereAControlGPFifo.GPPut"]);

    // Coverage: every golden entry must have been checked.
    let all: HashMap<String, ()> =
        c.g.sizes
            .keys()
            .map(|k| format!("size {k}"))
            .chain(c.g.offsets.keys().map(|k| format!("offset {k}")))
            .chain(c.g.consts.keys().map(|k| format!("const {k}")))
            .chain(c.g.fields.keys().map(|k| format!("field {k}")))
            .map(|k| (k, ()))
            .collect();
    let mut unchecked: Vec<_> = all.keys().filter(|k| !c.seen.contains(*k)).cloned().collect();
    unchecked.sort();
    assert!(c.errors.is_empty(), "{abi:?} ABI mismatches:\n{}", c.errors.join("\n"));
    assert!(unchecked.is_empty(), "{abi:?} golden entries not checked:\n{}", unchecked.join("\n"));
}

#[test]
fn ioctl_request_encoding() {
    // _IOWR('F', NV_ESC_RM_ALLOC, sizeof(NVOS21_PARAMETERS)) as the Linux kernel computes it.
    assert_eq!(nv_ioctl_request(NV_ESC_RM_ALLOC, 32), 0xc020_462b);
    assert_eq!(nv_ioctl_request(NV_ESC_RM_CONTROL, 32), 0xc020_462a);
    assert_eq!(nv_ioctl_request(NV_ESC_CHECK_VERSION_STR, 72), 0xc048_46d2);
    assert_eq!(nv_ioctl_request(NV_ESC_RM_MAP_MEMORY, 56), 0xc038_464e);
}

#[test]
fn status_names() {
    use gpu_compute::rm::status::*;
    assert_eq!(describe(NV_OK).unwrap().0, "NV_OK");
    assert_eq!(describe(NV_ERR_NO_MEMORY).unwrap().0, "NV_ERR_NO_MEMORY");
    assert_eq!(NV_ERR_INVALID_ARGUMENT, 0x1f);
    let e = gpu_compute::Error::Rm { op: "x", status: NV_ERR_INVALID_CLASS };
    assert!(e.to_string().contains("NV_ERR_INVALID_CLASS"));
}
