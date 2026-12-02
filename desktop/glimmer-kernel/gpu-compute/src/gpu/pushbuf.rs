//! Pushbuffer (method stream) encoding and GPFIFO entries, per the
//! `NVC56F_DMA_*` and `NVC56F_GP_ENTRY*` formats in clc56f.h.
//!
//! A method header word is:
//!
//! ```text
//!  31..29  opcode   1 = incrementing, 3 = non-incrementing, 4 = immediate, 5 = increment-once
//!  28..16  count    (or 13-bit immediate data)
//!  15..13  subchannel
//!  11..0   method address >> 2
//! ```

use crate::rm::drf;
use crate::rm::methods::*;
use alloc::vec::Vec;

pub const NVC56F_DMA_INCR_ADDRESS: (u32, u32) = (11, 0);
pub const NVC56F_DMA_INCR_SUBCHANNEL: (u32, u32) = (15, 13);
pub const NVC56F_DMA_INCR_COUNT: (u32, u32) = (28, 16);
pub const NVC56F_DMA_INCR_OPCODE: (u32, u32) = (31, 29);
pub const NVC56F_DMA_INCR_OPCODE_VALUE: u32 = 1;
pub const NVC56F_DMA_NONINCR_OPCODE_VALUE: u32 = 3;
pub const NVC56F_DMA_IMMD_OPCODE_VALUE: u32 = 4;
pub const NVC56F_DMA_ONEINCR_OPCODE_VALUE: u32 = 5;
pub const NVC56F_DMA_IMMD_DATA: (u32, u32) = (28, 16);

pub const NVC56F_GP_ENTRY0_GET: (u32, u32) = (31, 2);
pub const NVC56F_GP_ENTRY1_GET_HI: (u32, u32) = (7, 0);
pub const NVC56F_GP_ENTRY1_LEVEL: (u32, u32) = (9, 9);
pub const NVC56F_GP_ENTRY1_LENGTH: (u32, u32) = (30, 10);
pub const NVC56F_GP_ENTRY1_SYNC: (u32, u32) = (31, 31);

/// Maximum method count in one header (13 bits).
pub const MAX_METHOD_COUNT: usize = (1 << 13) - 1;

/// Subchannel conventions (as tinygrad and the CUDA driver use them).
pub const SUBC_COMPUTE: u32 = 1;
pub const SUBC_COPY: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodKind {
    Incrementing,
    NonIncrementing,
    IncrementOnce,
}

/// Method header for `count` data words starting at method `method` on `subc`.
pub const fn method_header(kind: MethodKind, subc: u32, method: u32, count: u32) -> u32 {
    let op = match kind {
        MethodKind::Incrementing => NVC56F_DMA_INCR_OPCODE_VALUE,
        MethodKind::NonIncrementing => NVC56F_DMA_NONINCR_OPCODE_VALUE,
        MethodKind::IncrementOnce => NVC56F_DMA_ONEINCR_OPCODE_VALUE,
    };
    drf(NVC56F_DMA_INCR_OPCODE, op)
        | drf(NVC56F_DMA_INCR_COUNT, count)
        | drf(NVC56F_DMA_INCR_SUBCHANNEL, subc)
        | drf(NVC56F_DMA_INCR_ADDRESS, method >> 2)
}

/// Immediate-data method (data is 13 bits, no payload word follows).
pub const fn immediate_header(subc: u32, method: u32, data: u32) -> u32 {
    drf(NVC56F_DMA_INCR_OPCODE, NVC56F_DMA_IMMD_OPCODE_VALUE)
        | drf(NVC56F_DMA_IMMD_DATA, data)
        | drf(NVC56F_DMA_INCR_SUBCHANNEL, subc)
        | drf(NVC56F_DMA_INCR_ADDRESS, method >> 2)
}

/// One 64-bit GPFIFO entry pointing at `len_words` words of pushbuffer at GPU VA `addr`.
pub const fn gp_entry(addr: u64, len_words: u32) -> u64 {
    let e0 = (addr as u32) & !0x3; // GET is bits 31:2 of the address, FETCH = unconditional (0)
    let e1 = drf(NVC56F_GP_ENTRY1_GET_HI, (addr >> 32) as u32) | drf(NVC56F_GP_ENTRY1_LENGTH, len_words);
    (e0 as u64) | ((e1 as u64) << 32)
}

#[inline]
pub const fn hi(v: u64) -> u32 {
    (v >> 32) as u32
}
#[inline]
pub const fn lo(v: u64) -> u32 {
    v as u32
}

/// A method stream being built on the CPU.
#[derive(Clone, Debug, Default)]
pub struct PushBuf {
    pub words: Vec<u32>,
}

impl PushBuf {
    pub fn new() -> Self {
        PushBuf { words: Vec::new() }
    }

    /// Incrementing method: `data[i]` goes to `method + 4*i`.
    pub fn incr(&mut self, subc: u32, method: u32, data: &[u32]) -> &mut Self {
        assert!(data.len() <= MAX_METHOD_COUNT);
        self.words.push(method_header(MethodKind::Incrementing, subc, method, data.len() as u32));
        self.words.extend_from_slice(data);
        self
    }

    /// Non-incrementing method: every word goes to `method`.
    pub fn nonincr(&mut self, subc: u32, method: u32, data: &[u32]) -> &mut Self {
        assert!(data.len() <= MAX_METHOD_COUNT);
        self.words.push(method_header(MethodKind::NonIncrementing, subc, method, data.len() as u32));
        self.words.extend_from_slice(data);
        self
    }

    /// Immediate method (13-bit data packed in the header).
    pub fn immd(&mut self, subc: u32, method: u32, data: u32) -> &mut Self {
        assert!(data < (1 << 13));
        self.words.push(immediate_header(subc, method, data));
        self
    }

    /// Binds `class` to `subc` (`SET_OBJECT`).
    pub fn set_object(&mut self, subc: u32, class: u32) -> &mut Self {
        self.incr(subc, NVC56F_SET_OBJECT, &[class])
    }

    /// Host semaphore release: writes 64-bit `value` to `addr` after all prior work (WFI).
    pub fn sem_release(&mut self, addr: u64, value: u64) -> &mut Self {
        let exec = drf(NVC56F_SEM_EXECUTE_OPERATION, NVC56F_SEM_EXECUTE_OPERATION_RELEASE)
            | drf(NVC56F_SEM_EXECUTE_RELEASE_WFI, NVC56F_SEM_EXECUTE_RELEASE_WFI_EN)
            | drf(NVC56F_SEM_EXECUTE_PAYLOAD_SIZE, NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT)
            | drf(NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP, NVC56F_SEM_EXECUTE_RELEASE_TIMESTAMP_DIS);
        self.incr(0, NVC56F_SEM_ADDR_LO, &[lo(addr), hi(addr), lo(value), hi(value), exec])
    }

    /// Host semaphore acquire: stalls the channel until `*addr >= value` (circular compare, 64-bit).
    pub fn sem_acquire(&mut self, addr: u64, value: u64) -> &mut Self {
        let exec = drf(NVC56F_SEM_EXECUTE_OPERATION, NVC56F_SEM_EXECUTE_OPERATION_ACQ_CIRC_GEQ)
            | drf(NVC56F_SEM_EXECUTE_PAYLOAD_SIZE, NVC56F_SEM_EXECUTE_PAYLOAD_SIZE_64BIT);
        self.incr(0, NVC56F_SEM_ADDR_LO, &[lo(addr), hi(addr), lo(value), hi(value), exec])
    }

    /// Copy engine: linear copy of `len` bytes (split into <= 2 GiB pieces), non-pipelined, flushed.
    pub fn ce_copy(&mut self, subc: u32, dst: u64, src: u64, len: u64) -> &mut Self {
        const STEP: u64 = 1 << 31;
        let mut off = 0;
        while off < len {
            let n = core::cmp::min(STEP, len - off);
            let (s, d) = (src + off, dst + off);
            self.incr(subc, NVC7B5_OFFSET_IN_UPPER, &[hi(s), lo(s), hi(d), lo(d)]);
            self.incr(subc, NVC7B5_LINE_LENGTH_IN, &[n as u32]);
            let launch = drf(NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE, NVC7B5_LAUNCH_DMA_DATA_TRANSFER_TYPE_NON_PIPELINED)
                | drf(NVC7B5_LAUNCH_DMA_FLUSH_ENABLE, NVC7B5_LAUNCH_DMA_FLUSH_ENABLE_TRUE)
                | drf(NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT, NVC7B5_LAUNCH_DMA_SRC_MEMORY_LAYOUT_PITCH)
                | drf(NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT, NVC7B5_LAUNCH_DMA_DST_MEMORY_LAYOUT_PITCH);
            self.incr(subc, NVC7B5_LAUNCH_DMA, &[launch]);
            off += n;
        }
        self
    }

    /// Compute: invalidate instruction, global data and constant caches (no wait-for-idle).
    pub fn invalidate_shader_caches(&mut self, subc: u32) -> &mut Self {
        let v = drf(NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_INSTRUCTION, 1)
            | drf(NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_GLOBAL_DATA, 1)
            | drf(NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI_CONSTANT, 1);
        self.incr(subc, NVC6C0_INVALIDATE_SHADER_CACHES_NO_WFI, &[v])
    }

    /// Compute: stall the compute engine until every launched grid has
    /// finished. Host semaphore WFI alone does not wait for grids, so the
    /// fence after a launch needs this first.
    pub fn compute_wfi(&mut self, subc: u32) -> &mut Self {
        self.incr(subc, NVC6C0_WAIT_FOR_IDLE, &[0])
    }

    /// Compute: launch the QMD at GPU VA `qmd_addr` (256-byte aligned).
    pub fn launch_qmd(&mut self, subc: u32, qmd_addr: u64) -> &mut Self {
        assert!(qmd_addr & 0xff == 0, "QMD must be 256-byte aligned");
        self.incr(subc, NVC6C0_SEND_PCAS_A, &[(qmd_addr >> 8) as u32]);
        self.incr(subc, NVC6C0_SEND_SIGNALING_PCAS2_B, &[NVC6C0_SEND_SIGNALING_PCAS2_B_PCAS_ACTION_PREFETCH_SCHEDULE])
    }

    pub fn len(&self) -> usize {
        self.words.len()
    }
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}
