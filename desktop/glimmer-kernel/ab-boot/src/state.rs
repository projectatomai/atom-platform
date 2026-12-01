//! A/B boot state, shared by the boot chooser (`ab-boot`) and the kernel
//! (`drivers::update`), which include this same file.
//!
//! The state lives in one non-volatile UEFI variable, `GlimmerBoot`, under
//! Glimmer's vendor GUID, so both the chooser (before the kernel) and the
//! running kernel (through UEFI runtime services) can read and write it
//! without a filesystem. The chooser also sets a volatile variable,
//! `GlimmerSlot`, telling the kernel which slot it is and whether it is on
//! trial.
//!
//! Lifecycle of an update:
//! 1. The running kernel writes the new image to the other slot's file and
//!    calls `State::stage(other)`: that slot is now on trial with
//!    `TRIAL_TRIES` boots.
//! 2. On each boot the chooser calls `State::choose()`. A trial slot is
//!    booted while it has tries left; each try is used up *before* booting,
//!    so a hang, crash or watchdog reset counts as a failed try.
//! 3. A healthy trial kernel calls `State::bless(slot)`: it becomes the good
//!    slot. If the tries run out first, the chooser drops the trial and
//!    boots the good slot again, recording the failure.

pub const VENDOR_GUID: (u32, u16, u16, [u8; 8]) =
    (0x6c1e_9a3f, 0x47d2, 0x4b8e, [0x9a, 0x5b, 0x67, 0x6c, 0x69, 0x6d, 0x6d, 0x72]);
pub const STATE_VAR: &str = "GlimmerBoot";
pub const SLOT_VAR: &str = "GlimmerSlot";
/// Non-volatile, boot-service and runtime access.
pub const NV_ATTR: u32 = 0x7;
/// Volatile, boot-service and runtime access.
pub const VOLATILE_ATTR: u32 = 0x6;

pub const TRIAL_TRIES: u8 = 2;
pub const NONE: u8 = 0xff;
const MAGIC: [u8; 4] = *b"GLAB";
const VERSION: u8 = 1;
pub const LEN: usize = 16;

/// Slot index: 0 = A, 1 = B.
pub fn slot_name(s: u8) -> char {
    match s {
        0 => 'A',
        1 => 'B',
        _ => '-',
    }
}

/// ESP path of a slot's image.
pub fn slot_path(s: u8) -> &'static str {
    if s == 1 { "\\EFI\\GLIMMER\\slot-b.efi" } else { "\\EFI\\GLIMMER\\slot-a.efi" }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct State {
    /// The slot known to boot healthy.
    pub good: u8,
    /// Slot on trial, or NONE.
    pub trial: u8,
    /// Boots the trial slot still gets.
    pub tries: u8,
    /// Last slot whose trial failed, or NONE.
    pub last_failed: u8,
    /// Total boots seen by the chooser (wraps).
    pub boots: u32,
}

impl Default for State {
    fn default() -> State {
        State { good: 0, trial: NONE, tries: 0, last_failed: NONE, boots: 0 }
    }
}

/// What the chooser should do on this boot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Choice {
    /// Slots to try in order; NONE marks an unused entry.
    pub order: [u8; 2],
    /// Whether order[0] is a trial boot.
    pub trial: bool,
}

impl State {
    pub fn encode(&self) -> [u8; LEN] {
        let mut b = [0u8; LEN];
        b[..4].copy_from_slice(&MAGIC);
        b[4] = VERSION;
        b[5] = self.good;
        b[6] = self.trial;
        b[7] = self.tries;
        b[8] = self.last_failed;
        b[9..13].copy_from_slice(&self.boots.to_le_bytes());
        b[15] = checksum(&b[..15]);
        b
    }

    /// Decode; anything malformed gives the default (boot slot A).
    pub fn decode(b: &[u8]) -> State {
        if b.len() < LEN || b[..4] != MAGIC || b[4] != VERSION || checksum(&b[..15]) != b[15] {
            return State::default();
        }
        let ok = |s: u8| if s <= 1 { s } else { NONE };
        let good = if b[5] <= 1 { b[5] } else { 0 };
        let mut trial = ok(b[6]);
        if trial == good {
            trial = NONE;
        }
        State {
            good,
            trial,
            tries: b[7].min(TRIAL_TRIES),
            last_failed: ok(b[8]),
            boots: u32::from_le_bytes([b[9], b[10], b[11], b[12]]),
        }
    }

    /// Called by the chooser on every boot. Mutates the state (to be saved
    /// before booting) and says which slots to try.
    pub fn choose(&mut self) -> Choice {
        self.boots = self.boots.wrapping_add(1);
        let other = 1 - self.good;
        if self.trial != NONE {
            if self.tries > 0 {
                self.tries -= 1;
                return Choice { order: [self.trial, self.good], trial: true };
            }
            // Out of tries without being blessed: the update failed.
            self.last_failed = self.trial;
            self.trial = NONE;
        }
        // Good slot first; the other slot only as an emergency if the good
        // image itself is missing or refused (it is never on trial then).
        Choice { order: [self.good, if self.last_failed == other { NONE } else { other }], trial: false }
    }

    /// The chooser could not load or start `slot` at all.
    pub fn load_failed(&mut self, slot: u8) {
        if self.trial == slot {
            self.trial = NONE;
            self.tries = 0;
            self.last_failed = slot;
        }
    }

    /// The kernel booted healthy from `slot`.
    pub fn bless(&mut self, slot: u8) -> bool {
        if slot > 1 {
            return false;
        }
        let changed = self.good != slot || self.trial != NONE;
        self.good = slot;
        self.trial = NONE;
        self.tries = 0;
        if self.last_failed == slot {
            self.last_failed = NONE;
        }
        changed
    }

    /// A new image was written to `slot`: put it on trial.
    pub fn stage(&mut self, slot: u8) {
        if slot <= 1 && slot != self.good {
            self.trial = slot;
            self.tries = TRIAL_TRIES;
            if self.last_failed == slot {
                self.last_failed = NONE;
            }
        }
    }
}

/// Volatile per-boot record the chooser leaves for the kernel.
pub fn encode_slot(slot: u8, trial: bool) -> [u8; 2] {
    [slot, trial as u8]
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x5au8, |a, &x| a.rotate_left(1) ^ x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(s: State) -> State {
        State::decode(&s.encode())
    }

    #[test]
    fn fresh_boots_a() {
        let mut s = State::decode(&[]);
        let c = s.choose();
        assert_eq!(c.order[0], 0);
        assert!(!c.trial);
    }

    #[test]
    fn trial_then_bless() {
        let mut s = State::default();
        s.stage(1);
        let mut s = roundtrip(s);
        let c = s.choose();
        assert_eq!(c, Choice { order: [1, 0], trial: true });
        let mut s = roundtrip(s);
        assert!(s.bless(1));
        let mut s = roundtrip(s);
        assert_eq!(s.good, 1);
        assert_eq!(s.choose(), Choice { order: [1, 0], trial: false });
    }

    #[test]
    fn trial_hangs_falls_back() {
        let mut s = State::default();
        s.stage(1);
        for _ in 0..TRIAL_TRIES {
            let c = s.choose();
            assert_eq!(c.order[0], 1);
            s = roundtrip(s); // reset without bless
        }
        let c = s.choose();
        assert_eq!(c.order, [0, NONE]);
        assert_eq!(s.last_failed, 1);
        assert_eq!(s.trial, NONE);
    }

    #[test]
    fn refused_image_drops_trial() {
        let mut s = State::default();
        s.stage(1);
        s.choose();
        s.load_failed(1);
        assert_eq!(s.trial, NONE);
        assert_eq!(s.choose().order[0], 0);
    }

    #[test]
    fn corrupt_state_is_default() {
        let mut b = State { good: 1, ..State::default() }.encode();
        b[5] ^= 1;
        assert_eq!(State::decode(&b), State::default());
    }

    #[test]
    fn cannot_stage_good_slot() {
        let mut s = State::default();
        s.stage(0);
        assert_eq!(s.trial, NONE);
    }
}
