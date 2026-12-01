//! Colours for Glimmer's two looks, matching the Mac and iPhone app:
//! "Glimmer" (dark, the default) and "Light".

use crate::canvas::hex;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Glimmer,
    Light,
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub look: Look,
    /// Desktop behind everything (shown around floating windows).
    pub desk: u32,
    /// Main reading surface.
    pub bg: u32,
    pub sidebar: u32,
    pub sidebar_sel: u32,
    pub sidebar_line: u32,
    /// Raised card.
    pub card: u32,
    pub inset: u32,
    pub line: u32,
    /// Warm gold hairline used on Community cards and seasonal notes.
    pub warm_line: u32,
    pub ink: u32,
    pub ink2: u32,
    pub ink3: u32,
    /// Prominent button fill and its text.
    pub accent: u32,
    pub on_accent: u32,
    /// Secondary pill fill and hover.
    pub pill: u32,
    pub pill_hover: u32,
    pub vote: u32,
    pub link: u32,
    pub good: u32,
    pub good_bg: u32,
    pub gold: u32,
    pub shadow: u32,
    pub scrim: u32,
    // Sidebar icon tints.
    pub t_blue: u32,
    pub t_brown: u32,
    pub t_red: u32,
    pub t_purple: u32,
    pub t_green: u32,
    pub t_gold: u32,
}

pub const LIGHT: Theme = Theme {
    look: Look::Light,
    desk: hex(0xd9d6cf),
    bg: hex(0xf8f8f9),
    sidebar: hex(0xececec),
    sidebar_sel: hex(0xdcdcdc),
    sidebar_line: hex(0xd6d6d6),
    card: hex(0xffffff),
    inset: hex(0xeaeaea),
    line: hex(0xdedede),
    warm_line: hex(0xdccba4),
    ink: hex(0x111111),
    ink2: hex(0x6b6b6b),
    ink3: hex(0x9a9a9a),
    accent: hex(0x1d1e20),
    on_accent: hex(0xffffff),
    pill: hex(0xefedea),
    pill_hover: hex(0xe3e0db),
    vote: hex(0xf1ebe1),
    link: hex(0x3f6a96),
    good: hex(0x3d7a4a),
    good_bg: hex(0xe7f1e6),
    gold: hex(0x9a6b12),
    shadow: hex(0x000000),
    scrim: hex(0x000000),
    t_blue: hex(0x41628a),
    t_brown: hex(0x8b5a1f),
    t_red: hex(0xc4553d),
    t_purple: hex(0x5d4f97),
    t_green: hex(0x3f7d4c),
    t_gold: hex(0xa47414),
};

pub const DARK: Theme = Theme {
    look: Look::Glimmer,
    desk: hex(0x050505),
    bg: hex(0x101010),
    sidebar: hex(0x171717),
    sidebar_sel: hex(0x2a2a2a),
    sidebar_line: hex(0x262626),
    card: hex(0x1a1a1a),
    inset: hex(0x1c1c1c),
    line: hex(0x2c2c2c),
    warm_line: hex(0x5a4a2a),
    ink: hex(0xffffff),
    ink2: hex(0xa3a3a3),
    ink3: hex(0x6f6f6f),
    accent: hex(0xffffff),
    on_accent: hex(0x000000),
    pill: hex(0x242424),
    pill_hover: hex(0x303030),
    vote: hex(0x2a2620),
    link: hex(0x9cc1e8),
    good: hex(0x8fd39a),
    good_bg: hex(0x1d2b1f),
    gold: hex(0xffc85c),
    shadow: hex(0x000000),
    scrim: hex(0x000000),
    t_blue: hex(0x8fb2dc),
    t_brown: hex(0xd9a35f),
    t_red: hex(0xee8a72),
    t_purple: hex(0xb1a4ec),
    t_green: hex(0x8fd39a),
    t_gold: hex(0xffc85c),
};
