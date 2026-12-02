//! Pushbuffer method offsets and fields for the classes we drive.
//!
//! Sources: `clc56f.h` (AMPERE_CHANNEL_GPFIFO_A host methods), `clc6c0.h` /
//! `clc9c0.h` (compute; ADA_COMPUTE_A shares the NVC6C0 method layout for
//! everything used here), `clc7b5.h` (AMPERE_DMA_COPY_B), `clc361.h`
//! (usermode doorbell). Fields are `(hi, lo)`.

// ---- host (subchannel independent) methods, NVC56F ---------------------------
pub const NVC56F_SET_OBJECT: u32 = 0x0000;
pub const NVC56F_NON_STALL_INTERRUPT: u32 = 0x0020;
pub const NVC56F_SEM_ADDR_LO: u32 = 0x005c;
pub const NVC56F_SEM_ADDR_HI: u32 = 0x0060;
pub const NVC56F_SEM_PAYLOAD_LO: u32 = 0x0064;
pub const NVC56F_SEM_PAYLOAD_HI: u32 = 0x0068;
pub const NVC56F_SEM_EXECUTE: u32 = 0x006c;
pub const NVC56F_WFI: u32 = 0x0078;
pub const NVC56F_SEM_ADDR_LO_OFFSET: (u32, u32) = (31, 2);
pub const NVC56F_SEM_ADDR_HI_OFFSET: (u32, u32) = (7, 0);
pub const NVC56F_SEM_EXECUTE_OPERATION: (u32, u32) = (2, 0);
pub const NVC56F_SEM_EXECUTE_OPERATION_ACQUIRE: u32 = 0;
pub const NVC56F_SEM_EXECUTE_OPERATION_RELEASE: u32 = 1;
pub const NVC56F_SEM_EXECUTE_OPERATION_ACQ_CIRC_GEQ: u32 = 3;
pub const NVC56F_SEM_EXECUTE_ACQUIRE_SWITCH_TSG: (u32, u32) = (12, 12);
pub const NVC56F_SEM_EXECUTE_RELEASE_WFI: (u32, u32) = (20, 20);
pub const NVC56F_SEM_EXECUTE_RELEASE_WFI_EN: u32 = 1;
pub const NVC56F_SEM_EXECUTE_PAYLOAD_SIZE: (u32, u32) = (24, 24);
pub const NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_32BIT: u32 = 0;
pub const NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT: u32 = 1;
pub const NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP: (u32, u32) = (25, 25);
pub const NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP_DIS: u32 = 0;

// ---- compute, NVC6C0 / NVC9C0 ------------------------------------------------
pub const NVC6C0_SET_OBJECT: u32 = 0x0000;
pub const NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_A: u32 = 0x02a0;
pub const NVC6C0_SET_SHADER_SHARED_MEMORY_WINDOW_B: u32 = 0x02a4;
pub const NVC6C0_WAIT_FOR_IDLE: u32 = 0x0110;
pub const NVC6C0_SEND_PCAS_A: u32 = 0x02b4;
pub const NVC6C0_SEND_SIGNALING_PCAS2_B: u32 = 0x02c0;
pub const NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_INVALIDATE_COPY_SCHEDULE: u32 = 3;
pub const NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_PREFETCH_SCHEDULE: u32 = 9;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_A: u32 = 0x02e4;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_B: u32 = 0x02e8;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_NON_THROTTLED_C: u32 = 0x02ec;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_A: u32 = 0x0790;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_B: u32 = 0x0794;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_A: u32 = 0x07b0;
pub const NVC6C0_SET_SHADER_LOCAL_MEMORY_WINDOW_B: u32 = 0x07b4;
pub const NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI: u32 = 0x1698;
pub const NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_INSTRUCTION: (u32, u32) = (0, 0);
pub const NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_GLOBAL_DATA: (u32, u32) = (4, 4);
pub const NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_CONSTANT: (u32, u32) = (12, 12);

// ---- copy engine, NVC7B5 -----------------------------------------------------
pub const NVC7B5_SET_SEMAPHORE_A: u32 = 0x0240;
pub const NVC7B5_SET_SEMAPHORE_B: u32 = 0x0244;
pub const NVC7B5_SET_SEMAPHORE_PAYLOAD: u32 = 0x0248;
pub const NVC7B5_LAUNCH_DMA: u32 = 0x0300;
pub const NVC7B5_OFFSET_IN_UPPER: u32 = 0x0400;
pub const NVC7B5_OFFSET_IN_LOWER: u32 = 0x0404;
pub const NVC7B5_OFFSET_OUT_UPPER: u32 = 0x0408;
pub const NVC7B5_OFFSET_OUT_LOWER: u32 = 0x040c;
pub const NVC7B5_LINE_LENGTH_IN: u32 = 0x0418;
pub const NVC7B5_LINE_COUNT: u32 = 0x041c;
pub const NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE: (u32, u32) = (1, 0);
pub const NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE_NON_PIPELINED: u32 = 2;
pub const NVC7B5_LAUNCH_DMA_FLUSH_ENABLE: (u32, u32) = (2, 2);
pub const NVC7B5_LAUNCH_DMA_FLUSH_ENABLE_TRUE: u32 = 1;
pub const NVC7B5_LAUNCH_DMA_SEMAPHORE_TYPE: (u32, u32) = (4, 3);
pub const NVC7B5_LAUNCH_DMA_SEMAPHORE_TYPE_RELEASE_ONE_WORD_SEMAPHORE: u32 = 1;
pub const NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT: (u32, u32) = (7, 7);
pub const NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT_PITCH: u32 = 1;
pub const NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT: (u32, u32) = (8, 8);
pub const NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT_PITCH: u32 = 1;
pub const NVC7B5_LAUNCH_DMA_MULTI_LINE_ENABLE: (u32, u32) = (9, 9);
pub const NVC7B5_LAUNCH_DMA_REMAP_ENABLE: (u32, u32) = (10, 10);

// ---- usermode doorbell, NVC361 -----------------------------------------------
pub const NVC361_NV_USERMODE__SIZE: usize = 0x10000;
/// Write a channel's work-submit token here to tell the host it has new GPFIFO entries.
pub const NVC361_NOTIFY_CHANNEL_PENDING: usize = 0x90;
