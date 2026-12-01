//! xHCI host controller: bring-up, TRB rings, commands, control and
//! interrupt transfers, root ports.
//!
//! Everything runs by polling the event ring through `handle_events`, which
//! only moves completions into queues (`cmd_done`, `xfers`, `port_changes`);
//! it never starts new work, so an MSI-X handler can call it later as is.
//! Waiting callers (commands, control transfers) spin on `handle_events`
//! and pick their own completion out of those queues.

use crate::drivers::hal::{self, Dma, PciDevice};
use crate::log;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

// TRB types.
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const CMD_ENABLE_SLOT: u32 = 9;
const CMD_DISABLE_SLOT: u32 = 10;
const CMD_ADDRESS_DEVICE: u32 = 11;
const CMD_CONFIGURE_EP: u32 = 12;
const CMD_EVALUATE_CTX: u32 = 13;
const CMD_RESET_EP: u32 = 14;
const CMD_STOP_EP: u32 = 15;
const CMD_SET_TR_DEQ: u32 = 16;
const EVT_TRANSFER: u32 = 32;
const EVT_CMD_DONE: u32 = 33;
const EVT_PORT: u32 = 34;
const EVT_HOST: u32 = 37;

// TRB control bits.
const C_ISP: u32 = 1 << 2;
const C_IOC: u32 = 1 << 5;
const C_IDT: u32 = 1 << 6;

// Completion codes.
pub const CC_SUCCESS: u8 = 1;
pub const CC_STALL: u8 = 6;
pub const CC_SHORT: u8 = 13;
pub const CC_TIMEOUT: u8 = 0xff;

// PORTSC bits.
pub const PS_CCS: u32 = 1 << 0;
pub const PS_PED: u32 = 1 << 1;
const PS_PR: u32 = 1 << 4;
const PS_PP: u32 = 1 << 9;
pub const PS_CSC: u32 = 1 << 17;
const PS_PRC: u32 = 1 << 21;
const PS_WRC: u32 = 1 << 19;
const PS_WPR: u32 = 1 << 31;
const PS_CHANGES: u32 = 0x7f << 17;
/// Bits that keep their value when written back (everything else is either
/// read-only, write-1-to-clear, or a command we must not repeat).
const PS_KEEP: u32 = (0xf << 5) | PS_PP | (3 << 14) | (7 << 25);

const RING_TRBS: usize = 256;

/// A producer ring (command ring or a transfer ring): one 4 KiB segment
/// whose last TRB links back to the start and toggles the cycle bit.
pub struct Ring {
    pub dma: Dma,
    enq: usize,
    cycle: u32,
}

impl Ring {
    pub fn new(dma: Dma) -> Ring {
        Ring { dma, enq: 0, cycle: 1 }
    }

    fn write(&self, i: usize, p: u64, s: u32, c: u32) {
        let t = unsafe { self.dma.as_ptr::<u32>().add(i * 4) };
        unsafe {
            core::ptr::write_volatile(t, p as u32);
            core::ptr::write_volatile(t.add(1), (p >> 32) as u32);
            core::ptr::write_volatile(t.add(2), s);
        }
        // The cycle bit hands the TRB to the controller: write it last.
        hal::fence();
        unsafe { core::ptr::write_volatile(t.add(3), (c & !1) | self.cycle) };
        hal::fence();
    }

    /// Queue one TRB; returns its device address (what events point at).
    pub fn push(&mut self, p: u64, s: u32, c: u32) -> u64 {
        let i = self.enq;
        self.write(i, p, s, c);
        self.enq += 1;
        if self.enq == RING_TRBS - 1 {
            // Link TRB: back to the start, toggle cycle.
            self.write(self.enq, self.dma.phys, 0, TRB_LINK << 10 | 1 << 1);
            self.enq = 0;
            self.cycle ^= 1;
        }
        self.dma.phys + (i * 16) as u64
    }

    /// The enqueue pointer with the cycle state, for Set TR Dequeue Pointer.
    pub fn deq_ptr(&self) -> u64 {
        self.dma.phys + (self.enq * 16) as u64 | self.cycle as u64
    }
}

#[derive(Clone, Copy)]
pub struct XferEvt {
    pub ptr: u64,
    pub code: u8,
    pub residual: u32,
    pub slot: u8,
    pub dci: u8,
}

/// An interrupt IN endpoint with one transfer kept in flight.
pub struct IntEp {
    pub dci: u8,
    pub ring: Ring,
    pub buf: Dma,
    pub len: u16,
    pub mps: u16,
    pub interval: u8,
    pub burst: u8,
    pub mult: u8,
    pub iface: u8,
    pub role: super::Role,
    pub errors: u32,
    /// Last report (keyboards compare against it).
    pub prev: [u8; 8],
}

/// A bulk endpoint (mass storage), driven synchronously by `bulk()`.
pub struct BulkEp {
    pub dci: u8,
    pub ring: Ring,
    pub mps: u16,
    pub burst: u8,
    pub dir_in: bool,
}

/// One USB device the controller has a slot for.
pub struct Device {
    pub slot: u8,
    pub root_port: u8,
    pub route: u32,
    pub tier: u8,
    pub parent: u8,
    pub parent_port: u8,
    pub speed: u8,
    pub tt_slot: u8,
    pub tt_port: u8,
    pub path: alloc::string::String,
    pub out_ctx: Dma,
    pub in_ctx: Dma,
    pub ep0: Ring,
    pub mps0: u16,
    pub vid: u16,
    pub pid: u16,
    pub class: (u8, u8, u8),
    pub name: alloc::string::String,
    pub eps: Vec<IntEp>,
    pub bulk: Vec<BulkEp>,
    pub max_dci: u8,
    /// Hub fields for the slot context: (ports, TT think time, multi-TT).
    pub hub: Option<(u8, u8, bool)>,
    pub hub_usb3: bool,
}

pub struct Xhci {
    pub pci: PciDevice,
    op: *mut u8,
    rt: *mut u8,
    db: *mut u8,
    pub version: u16,
    pub max_slots: u8,
    pub max_ports: u8,
    csz: usize,
    ac64: bool,
    dcbaa: Dma,
    cmd: Ring,
    evt: Dma,
    evt_deq: usize,
    evt_ccs: u32,
    scratch: Dma,
    /// Major USB revision (2 or 3) and slot type of each root port, from the
    /// Supported Protocol capabilities.
    pub port_major: Vec<u8>,
    port_slot_type: Vec<u8>,
    pub cmd_done: Vec<(u64, u8, u8)>,
    pub xfers: VecDeque<XferEvt>,
    pub port_changes: Vec<u8>,
    pub devs: Vec<Device>,
    warned_high: bool,
    pub halted_logged: bool,
    /// Position in the controller list (mass storage finds us by it).
    pub index: usize,
}

unsafe impl Send for Xhci {}

fn ext_caps(cap: *mut u8, hcc1: u32) -> Vec<(usize, u8)> {
    let mut v = Vec::new();
    let mut off = ((hcc1 >> 16) as usize) << 2;
    while off != 0 && v.len() < 64 {
        let d = hal::r32(cap, off);
        v.push((off, d as u8));
        let next = ((d >> 8) & 0xff) as usize;
        if next == 0 {
            break;
        }
        off += next << 2;
    }
    v
}

/// Intel 7/8/9-series PCHs can route USB 2 ports to EHCI; switch every
/// switchable port to xHCI (what Linux does for these parts).
fn intel_route_ports(d: &PciDevice) {
    const SWITCHABLE: [u16; 5] = [0x1e31, 0x8c31, 0x9c31, 0x8cb1, 0x9cb1];
    if d.vendor != 0x8086 || !SWITCHABLE.contains(&d.device) {
        return;
    }
    let ss = d.read32(0xdc);
    d.write32(0xd8, ss);
    let hs = d.read32(0xd4);
    d.write32(0xd0, hs);
    log!("usb: intel: routed USB3 ports {:#x}, USB2 ports {:#x} to xHCI", ss, hs);
}

impl Xhci {
    pub fn new(pci: PciDevice) -> Result<Xhci, &'static str> {
        let bar = pci.bar(0);
        if bar == 0 {
            return Err("no memory BAR");
        }
        let size = hal::bar_size(&pci, 0).max(0x1000);
        pci.enable();
        let cap = hal::map_mmio(bar, size);
        let caplen = hal::r8(cap, 0) as usize;
        let version = (hal::r32(cap, 0) >> 16) as u16;
        let hcs1 = hal::r32(cap, 4);
        let hcs2 = hal::r32(cap, 8);
        let hcc1 = hal::r32(cap, 0x10);
        let dboff = (hal::r32(cap, 0x14) & !3) as usize;
        let rtsoff = (hal::r32(cap, 0x18) & !0x1f) as usize;
        let op = unsafe { cap.add(caplen) };
        let rt = unsafe { cap.add(rtsoff) };
        let db = unsafe { cap.add(dboff) };
        let max_slots = hcs1 as u8;
        let max_ports = (hcs1 >> 24) as u8;
        let csz = if hcc1 & 1 << 2 != 0 { 64 } else { 32 };
        let ac64 = hcc1 & 1 != 0;
        log!(
            "usb: xHCI {:04x}:{:04x} at {:#x}: version {:x}.{:02x}, {} slots, {} ports, {}-byte contexts, {}",
            pci.vendor, pci.device, bar, version >> 8, version & 0xff, max_slots, max_ports, csz,
            if ac64 { "64-bit DMA" } else { "32-bit DMA only" }
        );

        // BIOS -> OS handoff (USB Legacy Support capability).
        let caps = ext_caps(cap, hcc1);
        if !caps.iter().any(|c| c.1 == 1) {
            log!("usb: handoff: no USB legacy support capability (no firmware owner)");
        }
        for &(off, id) in &caps {
            if id != 1 {
                continue;
            }
            let v = hal::r32(cap, off);
            if v & 1 << 16 != 0 {
                hal::w32(cap, off, v | 1 << 24);
                if hal::wait_until(1000, || hal::r32(cap, off) & 1 << 16 == 0) {
                    log!("usb: handoff: firmware released the controller");
                } else {
                    log!("usb: handoff: firmware did not answer in 1 s, taking it over");
                    hal::w32(cap, off, (hal::r32(cap, off) & !(1 << 16)) | 1 << 24);
                }
            } else {
                hal::w32(cap, off, v | 1 << 24);
                log!("usb: handoff: controller was not firmware-owned");
            }
            // Turn off every SMI source and clear pending SMI status.
            let c = hal::r32(cap, off + 4);
            hal::w32(cap, off + 4, (c & !(1 | 1 << 4 | 7 << 13)) | 7 << 29);
        }
        intel_route_ports(&pci);

        // Halt, then reset.
        if hal::r32(op, 4) & 1 == 0 {
            hal::w32(op, 0, hal::r32(op, 0) & !1);
            if !hal::wait_until(100, || hal::r32(op, 4) & 1 != 0) {
                return Err("controller did not halt");
            }
        }
        hal::wait_until(1000, || hal::r32(op, 4) & 1 << 11 == 0);
        hal::w32(op, 0, 1 << 1);
        hal::sleep_us(1000); // some Intel parts need this before the next read
        if !hal::wait_until(1000, || hal::r32(op, 0) & 1 << 1 == 0 && hal::r32(op, 4) & 1 << 11 == 0) {
            return Err("controller reset timed out");
        }

        let page_bits = hal::r32(op, 8) & 0xffff;
        let page = 4096usize << page_bits.trailing_zeros().min(15);

        // Device context base address array + scratchpad buffers.
        let dcbaa = hal::dma_alloc((max_slots as usize + 1) * 8, 4096);
        let nscratch = ((hcs2 >> 21) & 0x1f) << 5 | (hcs2 >> 27) & 0x1f;
        if nscratch > 0 {
            let arr = hal::dma_alloc(nscratch as usize * 8, 4096);
            for i in 0..nscratch as usize {
                let b = hal::dma_alloc(page, page);
                unsafe { arr.as_ptr::<u64>().add(i).write_volatile(b.phys) };
            }
            unsafe { dcbaa.as_ptr::<u64>().write_volatile(arr.phys) };
        }
        hal::w32(op, 0x38, (hal::r32(op, 0x38) & !0xff) | max_slots as u32);
        hal::w64(op, 0x30, dcbaa.phys);

        let cmd = Ring::new(hal::dma_alloc(4096, 4096));
        hal::w64(op, 0x18, cmd.dma.phys | 1);

        // Event ring, one segment, interrupter 0.
        let evt = hal::dma_alloc(RING_TRBS * 16, 4096);
        let erst = hal::dma_alloc(64, 4096);
        unsafe {
            let e = erst.as_ptr::<u32>();
            e.write_volatile(evt.phys as u32);
            e.add(1).write_volatile((evt.phys >> 32) as u32);
            e.add(2).write_volatile(RING_TRBS as u32);
        }
        let ir = unsafe { rt.add(0x20) };
        hal::w32(ir, 8, 1);
        hal::w64(ir, 0x18, evt.phys);
        hal::w64(ir, 0x10, erst.phys);
        hal::w32(ir, 4, 4000); // 1 ms moderation, for when MSI-X is on
        hal::w32(ir, 0, 1); // clear IP; IE stays off while we poll

        let mut hc = Xhci {
            pci,
            op,
            rt,
            db,
            version,
            max_slots,
            max_ports,
            csz,
            ac64,
            dcbaa,
            cmd,
            evt,
            evt_deq: 0,
            evt_ccs: 1,
            scratch: hal::dma_alloc(4096, 4096),
            port_major: alloc::vec![2; max_ports as usize],
            port_slot_type: alloc::vec![0; max_ports as usize],
            cmd_done: Vec::new(),
            xfers: VecDeque::new(),
            port_changes: Vec::new(),
            devs: Vec::new(),
            warned_high: false,
            halted_logged: false,
            index: 0,
        };
        for &(off, id) in &caps {
            if id != 2 {
                continue;
            }
            let major = (hal::r32(cap, off) >> 24) as u8;
            let minor = (hal::r32(cap, off) >> 16) as u8;
            let d2 = hal::r32(cap, off + 8);
            let first = (d2 & 0xff) as usize;
            let count = ((d2 >> 8) & 0xff) as usize;
            let stype = (hal::r32(cap, off + 12) & 0x1f) as u8;
            if first >= 1 && count >= 1 {
                log!("usb: ports {}-{}: USB {}.{:x}", first, first + count - 1, major, minor >> 4);
            }
            for p in first..first + count {
                if p >= 1 && p <= max_ports as usize {
                    hc.port_major[p - 1] = major;
                    hc.port_slot_type[p - 1] = stype;
                }
            }
        }
        hc.check_dma(&hc.dcbaa.clone());

        // Run.
        hal::w32(op, 0, hal::r32(op, 0) | 1);
        if !hal::wait_until(100, || hal::r32(op, 4) & 1 == 0) {
            return Err("controller did not start");
        }
        if hcc1 & 1 << 3 != 0 {
            for p in 1..=max_ports {
                let v = hc.portsc(p);
                if v & PS_PP == 0 {
                    hc.set_portsc(p, (v & PS_KEEP) | PS_PP);
                }
            }
            hal::sleep_us(20_000);
        }
        Ok(hc)
    }

    fn check_dma(&mut self, d: &Dma) {
        if !self.ac64 && d.phys + d.len as u64 > 1 << 32 && !self.warned_high {
            self.warned_high = true;
            log!("usb: WARNING controller has 32-bit DMA but memory is at {:#x}", d.phys);
        }
    }

    /// A zeroed 4 KiB DMA page.
    pub fn page(&mut self) -> Dma {
        let d = hal::dma_alloc(4096, 4096);
        self.check_dma(&d);
        d
    }

    pub fn running(&self) -> bool {
        hal::r32(self.op, 4) & (1 | 1 << 12) == 0
    }

    pub fn usbsts(&self) -> u32 {
        hal::r32(self.op, 4)
    }

    // ------------------------------------------------------------ events

    /// Drain the event ring into the completion queues. Safe to call from
    /// anywhere (later: the MSI-X handler); it never issues new work.
    pub fn handle_events(&mut self) {
        let mut n = 0;
        loop {
            let t = unsafe { self.evt.as_ptr::<u32>().add(self.evt_deq * 4) };
            let d3 = unsafe { t.add(3).read_volatile() };
            if d3 & 1 != self.evt_ccs {
                break;
            }
            hal::fence();
            let (d0, d1, d2) = unsafe { (t.read_volatile(), t.add(1).read_volatile(), t.add(2).read_volatile()) };
            let ptr = d0 as u64 | (d1 as u64) << 32;
            let code = (d2 >> 24) as u8;
            match (d3 >> 10) & 0x3f {
                EVT_TRANSFER => self.xfers.push_back(XferEvt {
                    ptr,
                    code,
                    residual: d2 & 0xff_ffff,
                    slot: (d3 >> 24) as u8,
                    dci: ((d3 >> 16) & 0x1f) as u8,
                }),
                EVT_CMD_DONE => self.cmd_done.push((ptr, code, (d3 >> 24) as u8)),
                EVT_PORT => {
                    let p = (d0 >> 24) as u8;
                    if !self.port_changes.contains(&p) {
                        self.port_changes.push(p);
                    }
                }
                EVT_HOST => log!("usb: host controller event, code {}", code),
                _ => {}
            }
            self.evt_deq += 1;
            if self.evt_deq == RING_TRBS {
                self.evt_deq = 0;
                self.evt_ccs ^= 1;
            }
            n += 1;
        }
        if n > 0 {
            let ir = unsafe { self.rt.add(0x20) };
            hal::w64(ir, 0x18, (self.evt.phys + (self.evt_deq * 16) as u64) | 1 << 3);
        }
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, p: u64, s: u32, c: u32) -> Result<u8, u8> {
        let ptr = self.cmd.push(p, s, c);
        hal::w32(self.db, 0, 0);
        let end = hal::now_ms() + 3000;
        loop {
            self.handle_events();
            if let Some(i) = self.cmd_done.iter().position(|e| e.0 == ptr) {
                let (_, code, slot) = self.cmd_done[i];
                self.cmd_done.clear();
                return if code == CC_SUCCESS { Ok(slot) } else { Err(code) };
            }
            if hal::now_ms() > end {
                return Err(CC_TIMEOUT);
            }
            core::hint::spin_loop();
        }
    }

    pub fn enable_slot(&mut self, port: u8) -> Result<u8, u8> {
        let st = self.port_slot_type.get(port as usize - 1).copied().unwrap_or(0) as u32;
        self.command(0, 0, CMD_ENABLE_SLOT << 10 | st << 16)
    }

    pub fn disable_slot(&mut self, slot: u8) {
        let _ = self.command(0, 0, CMD_DISABLE_SLOT << 10 | (slot as u32) << 24);
        unsafe { self.dcbaa.as_ptr::<u64>().add(slot as usize).write_volatile(0) };
    }

    fn ctx(&self, d: &Dma, idx: usize) -> *mut u32 {
        unsafe { d.virt.add(idx * self.csz) as *mut u32 }
    }

    /// Write the slot context (input context index 1) for `d`.
    fn fill_slot(&self, d: &Device, entries: u8) {
        let s = self.ctx(&d.in_ctx, 1);
        let (ports, ttt, mtt) = d.hub.unwrap_or((0, 0, false));
        unsafe {
            s.write_volatile(
                d.route & 0xf_ffff
                    | (d.speed as u32) << 20
                    | (mtt as u32) << 25
                    | (d.hub.is_some() as u32) << 26
                    | (entries as u32) << 27,
            );
            s.add(1).write_volatile((d.root_port as u32) << 16 | (ports as u32) << 24);
            s.add(2).write_volatile(d.tt_slot as u32 | (d.tt_port as u32) << 8 | (ttt as u32) << 16);
            s.add(3).write_volatile(0);
        }
    }

    fn fill_ep0(&self, d: &Device, ring_ptr: u64) {
        let e = self.ctx(&d.in_ctx, 2);
        unsafe {
            e.write_volatile(0);
            e.add(1).write_volatile(3 << 1 | 4 << 3 | (d.mps0 as u32) << 16);
            e.add(2).write_volatile(ring_ptr as u32);
            e.add(3).write_volatile((ring_ptr >> 32) as u32);
            e.add(4).write_volatile(8);
        }
    }

    pub fn dev_index(&self, slot: u8) -> Option<usize> {
        self.devs.iter().position(|d| d.slot == slot)
    }

    pub fn dev(&mut self, slot: u8) -> Option<&mut Device> {
        self.devs.iter_mut().find(|d| d.slot == slot)
    }

    /// Address Device for a freshly added device (DCBAA entry, slot and EP0 context).
    pub fn address_device(&mut self, slot: u8) -> Result<(), u8> {
        let i = self.dev_index(slot).ok_or(0u8)?;
        let d = &self.devs[i];
        d.in_ctx.slice().fill(0);
        unsafe {
            self.dcbaa.as_ptr::<u64>().add(slot as usize).write_volatile(d.out_ctx.phys);
            let icc = self.ctx(&d.in_ctx, 0);
            icc.add(1).write_volatile(0b11); // A0 slot, A1 EP0
        }
        self.fill_slot(d, 1);
        self.fill_ep0(d, d.ep0.dma.phys | 1);
        let p = d.in_ctx.phys;
        self.command(p, 0, CMD_ADDRESS_DEVICE << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// Tell the controller EP0's real max packet size.
    pub fn set_mps0(&mut self, slot: u8, mps: u16) -> Result<(), u8> {
        let i = self.dev_index(slot).ok_or(0u8)?;
        self.devs[i].mps0 = mps;
        let d = &self.devs[i];
        d.in_ctx.slice().fill(0);
        unsafe { self.ctx(&d.in_ctx, 0).add(1).write_volatile(0b10) };
        self.fill_ep0(d, d.ep0.deq_ptr());
        let p = d.in_ctx.phys;
        self.command(p, 0, CMD_EVALUATE_CTX << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// Configure Endpoint: add every interrupt endpoint in `d.eps` and update
    /// the slot context (context entries, hub fields).
    pub fn configure_endpoints(&mut self, slot: u8) -> Result<(), u8> {
        let i = self.dev_index(slot).ok_or(0u8)?;
        let d = &self.devs[i];
        d.in_ctx.slice().fill(0);
        let mut add = 1u32;
        for ep in &d.eps {
            add |= 1 << ep.dci;
            let e = self.ctx(&d.in_ctx, 1 + ep.dci as usize);
            let esit = ep.mps as u32 * (ep.burst as u32 + 1) * (ep.mult as u32 + 1);
            let deq = ep.ring.deq_ptr();
            unsafe {
                e.write_volatile((ep.mult as u32) << 8 | (ep.interval as u32) << 16 | (esit >> 16) << 24);
                e.add(1).write_volatile(3 << 1 | 7 << 3 | (ep.burst as u32) << 8 | (ep.mps as u32) << 16);
                e.add(2).write_volatile(deq as u32);
                e.add(3).write_volatile((deq >> 32) as u32);
                e.add(4).write_volatile(ep.mps.min(1024) as u32 | (esit & 0xffff) << 16);
            }
        }
        for ep in &d.bulk {
            add |= 1 << ep.dci;
            let e = self.ctx(&d.in_ctx, 1 + ep.dci as usize);
            let deq = ep.ring.deq_ptr();
            let ty = if ep.dir_in { 6 } else { 2 };
            unsafe {
                e.write_volatile(0);
                e.add(1).write_volatile(3 << 1 | ty << 3 | (ep.burst as u32) << 8 | (ep.mps as u32) << 16);
                e.add(2).write_volatile(deq as u32);
                e.add(3).write_volatile((deq >> 32) as u32);
                e.add(4).write_volatile(3072);
            }
        }
        unsafe { self.ctx(&d.in_ctx, 0).add(1).write_volatile(add) };
        self.fill_slot(d, d.max_dci.max(1));
        let p = d.in_ctx.phys;
        self.command(p, 0, CMD_CONFIGURE_EP << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// One bulk transfer of up to 64 KiB at `phys` (which must not cross a
    /// 64 KiB boundary) on endpoint `dci`. Returns the bytes moved, or the
    /// completion code (the endpoint is recovered on error).
    pub fn bulk(&mut self, slot: u8, dci: u8, phys: u64, len: u32, timeout_ms: u64) -> Result<usize, u8> {
        let i = self.dev_index(slot).ok_or(0u8)?;
        let ep = self.devs[i].bulk.iter_mut().find(|e| e.dci == dci).ok_or(0u8)?;
        let ptr = ep.ring.push(phys, len, TRB_NORMAL << 10 | C_IOC | C_ISP);
        self.doorbell(slot, dci);
        let end = hal::now_ms() + timeout_ms;
        let mut got: Option<usize> = None;
        loop {
            self.handle_events();
            while let Some(k) = self.xfers.iter().position(|e| e.slot == slot && e.dci == dci) {
                let e = self.xfers.remove(k).unwrap();
                match e.code {
                    CC_SUCCESS | CC_SHORT => {
                        let n = (len as usize).saturating_sub(e.residual as usize);
                        if e.ptr == ptr {
                            return Ok(n);
                        }
                        got = Some(n);
                    }
                    c => {
                        self.recover_ep(slot, dci);
                        return Err(c);
                    }
                }
            }
            if let Some(n) = got {
                return Ok(n);
            }
            if hal::now_ms() > end {
                self.recover_ep(slot, dci);
                return Err(CC_TIMEOUT);
            }
            core::hint::spin_loop();
        }
    }

    /// Update only the slot context (hub fields) with Configure Endpoint.
    pub fn update_slot(&mut self, slot: u8) -> Result<(), u8> {
        let i = self.dev_index(slot).ok_or(0u8)?;
        let d = &self.devs[i];
        d.in_ctx.slice().fill(0);
        unsafe { self.ctx(&d.in_ctx, 0).add(1).write_volatile(1) };
        self.fill_slot(d, d.max_dci.max(1));
        let p = d.in_ctx.phys;
        self.command(p, 0, CMD_CONFIGURE_EP << 10 | (slot as u32) << 24).map(|_| ())
    }

    fn ep_state(&self, slot: u8, dci: u8) -> u32 {
        match self.devs.iter().find(|d| d.slot == slot) {
            Some(d) => unsafe { self.ctx(&d.out_ctx, dci as usize).read_volatile() & 7 },
            None => 0,
        }
    }

    fn ring_deq(&mut self, slot: u8, dci: u8) -> Option<u64> {
        let d = self.devs.iter().find(|d| d.slot == slot)?;
        if dci == 1 {
            return Some(d.ep0.deq_ptr());
        }
        d.eps.iter().find(|e| e.dci == dci).map(|e| e.ring.deq_ptr()).or_else(|| d.bulk.iter().find(|e| e.dci == dci).map(|e| e.ring.deq_ptr()))
    }

    /// Bring a halted (stall, error) or stuck endpoint back: Reset Endpoint
    /// or Stop Endpoint, then move its dequeue pointer past whatever was queued.
    pub fn recover_ep(&mut self, slot: u8, dci: u8) {
        let st = self.ep_state(slot, dci);
        let c = (slot as u32) << 24 | (dci as u32) << 16;
        if st == 2 {
            let _ = self.command(0, 0, CMD_RESET_EP << 10 | c);
        } else if st == 1 {
            let _ = self.command(0, 0, CMD_STOP_EP << 10 | c);
        }
        if let Some(p) = self.ring_deq(slot, dci) {
            if let Err(e) = self.command(p, 0, CMD_SET_TR_DEQ << 10 | c) {
                log!("usb: slot {} ep {}: set dequeue failed ({})", slot, dci, e);
            }
        }
        // Drop stale events from the old transfers.
        self.xfers.retain(|e| !(e.slot == slot && e.dci == dci));
    }

    fn doorbell(&self, slot: u8, target: u8) {
        hal::fence();
        hal::w32(self.db, slot as usize * 4, target as u32);
    }

    // ------------------------------------------------------------ transfers

    /// A control transfer on EP0. Returns the bytes read for IN requests.
    pub fn control(&mut self, slot: u8, rt: u8, req: u8, val: u16, idx: u16, len: u16, out: &[u8]) -> Result<Vec<u8>, u8> {
        let len = len.min(4096);
        let din = rt & 0x80 != 0;
        if !din && len > 0 {
            self.scratch.slice()[..out.len().min(len as usize)].copy_from_slice(&out[..out.len().min(len as usize)]);
        }
        let buf = self.scratch.phys;
        let i = self.dev_index(slot).ok_or(0u8)?;
        let setup = rt as u64 | (req as u64) << 8 | (val as u64) << 16 | (idx as u64) << 32 | (len as u64) << 48;
        let trt = if len == 0 { 0 } else if din { 3 } else { 2 };
        let ring = &mut self.devs[i].ep0;
        ring.push(setup, 8, TRB_SETUP << 10 | C_IDT | trt << 16);
        if len > 0 {
            ring.push(buf, len as u32, TRB_DATA << 10 | (din as u32) << 16 | if din { C_ISP } else { 0 });
        }
        let status_in = len == 0 || !din;
        let st = ring.push(0, 0, TRB_STATUS << 10 | C_IOC | (status_in as u32) << 16);
        self.doorbell(slot, 1);

        let mut got = len as usize;
        let end = hal::now_ms() + 1000;
        loop {
            self.handle_events();
            while let Some(k) = self.xfers.iter().position(|e| e.slot == slot && e.dci == 1) {
                let e = self.xfers.remove(k).unwrap();
                match e.code {
                    CC_SHORT => got = (len as usize).saturating_sub(e.residual as usize),
                    CC_SUCCESS if e.ptr == st => {
                        return Ok(if din { self.scratch.slice()[..got].to_vec() } else { Vec::new() });
                    }
                    CC_SUCCESS => {}
                    c => {
                        self.recover_ep(slot, 1);
                        return Err(c);
                    }
                }
            }
            if hal::now_ms() > end {
                self.recover_ep(slot, 1);
                return Err(CC_TIMEOUT);
            }
            core::hint::spin_loop();
        }
    }

    /// (Re)queue the transfer on interrupt endpoint `k` of `slot`.
    pub fn queue_int(&mut self, slot: u8, k: usize) {
        let Some(d) = self.devs.iter_mut().find(|d| d.slot == slot) else { return };
        let Some(ep) = d.eps.get_mut(k) else { return };
        ep.ring.push(ep.buf.phys, ep.len as u32, TRB_NORMAL << 10 | C_IOC | C_ISP);
        let dci = ep.dci;
        self.doorbell(slot, dci);
    }

    // ------------------------------------------------------------ root ports

    pub fn portsc(&self, p: u8) -> u32 {
        hal::r32(self.op, 0x400 + (p as usize - 1) * 0x10)
    }

    fn set_portsc(&self, p: u8, v: u32) {
        hal::w32(self.op, 0x400 + (p as usize - 1) * 0x10, v);
    }

    /// Clear the port's change bits; returns PORTSC as it was.
    pub fn ack_port(&self, p: u8) -> u32 {
        let v = self.portsc(p);
        self.set_portsc(p, (v & PS_KEEP) | (v & PS_CHANGES));
        v
    }

    pub fn is_usb3(&self, p: u8) -> bool {
        self.port_major.get(p as usize - 1).copied().unwrap_or(2) >= 3
    }

    /// Reset a connected root port until it is enabled. Returns the speed ID.
    pub fn reset_port(&self, p: u8) -> Option<u8> {
        let v = self.portsc(p);
        if v & PS_CCS == 0 {
            return None;
        }
        if self.is_usb3(p) {
            // USB 3 ports enable themselves after link training; warm-reset
            // only if that did not happen.
            if !hal::wait_until(200, || self.portsc(p) & PS_PED != 0) {
                self.set_portsc(p, (self.portsc(p) & PS_KEEP) | PS_WPR);
                hal::wait_until(500, || self.portsc(p) & (PS_PRC | PS_WRC) != 0);
            }
        } else {
            self.set_portsc(p, (v & PS_KEEP) | PS_PR);
            hal::wait_until(500, || self.portsc(p) & PS_PRC != 0);
        }
        hal::sleep_us(10_000); // reset recovery
        let v = self.ack_port(p);
        if v & PS_PED == 0 || v & PS_CCS == 0 {
            return None;
        }
        Some(((v >> 10) & 0xf) as u8)
    }
}
