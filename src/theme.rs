//! Catppuccin-Mocha-ish palette (superfile look) and Nerd Font icons.
use ratatui::style::Color;
use std::sync::OnceLock;

pub const BASE: Color = Color::Rgb(0x1e, 0x1e, 0x2e);
pub const MANTLE: Color = Color::Rgb(0x18, 0x18, 0x25);
pub const SURFACE0: Color = Color::Rgb(0x31, 0x32, 0x44);
pub const SURFACE1: Color = Color::Rgb(0x45, 0x47, 0x5a);
pub const OVERLAY0: Color = Color::Rgb(0x6c, 0x70, 0x86);
pub const SUBTEXT: Color = Color::Rgb(0xa6, 0xad, 0xc8);
pub const TEXT: Color = Color::Rgb(0xcd, 0xd6, 0xf4);
pub const LAVENDER: Color = Color::Rgb(0xb4, 0xbe, 0xfe);
pub const BLUE: Color = Color::Rgb(0x89, 0xb4, 0xfa);
pub const SAPPHIRE: Color = Color::Rgb(0x74, 0xc7, 0xec);
pub const TEAL: Color = Color::Rgb(0x94, 0xe2, 0xd5);
pub const GREEN: Color = Color::Rgb(0xa6, 0xe3, 0xa1);
pub const YELLOW: Color = Color::Rgb(0xf9, 0xe2, 0xaf);
pub const PEACH: Color = Color::Rgb(0xfa, 0xb3, 0x87);
pub const RED: Color = Color::Rgb(0xf3, 0x8b, 0xa8);
pub const MAUVE: Color = Color::Rgb(0xcb, 0xa6, 0xf7);

pub fn status_color(s: Option<&str>) -> Color {
    match s.map(|s| s.to_lowercase()).as_deref() {
        Some("todo") => SUBTEXT,
        Some("in progress") => YELLOW,
        Some("done") => GREEN,
        Some("closed") => MAUVE,
        Some(_) => SAPPHIRE,
        None => OVERLAY0,
    }
}

/// Color of a status column by its role (Jira board).
pub fn role_color(r: crate::model::Role) -> Color {
    use crate::model::Role;
    match r {
        Role::Muted => OVERLAY0,
        Role::Active => TEXT,
        Role::Done => DONE_GREEN,
        Role::Closed => SURFACE1,
    }
}

/// A darker, calmer green for finished work.
pub const DONE_GREEN: Color = Color::Rgb(0x5f, 0x9e, 0x6e);

pub fn size_color(s: &str) -> Color {
    match s {
        "S" => GREEN,
        "M" => TEAL,
        "L" => YELLOW,
        "XL" => PEACH,
        _ => RED,
    }
}

/// GitHub label hex color, lifted a bit so dark labels stay readable on the dark background.
/// Color of a GitHub issue type (named colors).
pub fn type_color(name: &str) -> Color {
    match name {
        "RED" => RED,
        "BLUE" => BLUE,
        "GREEN" => GREEN,
        "YELLOW" => YELLOW,
        "ORANGE" => PEACH,
        "PINK" | "PURPLE" => MAUVE,
        _ => SUBTEXT,
    }
}

pub fn label_color(hex: &str) -> Color {
    let p = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("aa"), 16).unwrap_or(0xaa);
    let (r, g, b) = (p(0), p(2), p(4));
    let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    if lum < 110.0 {
        let k = 0.55;
        let lift = |c: u8| (c as f32 + (255.0 - c as f32) * k) as u8;
        Color::Rgb(lift(r), lift(g), lift(b))
    } else {
        Color::Rgb(r, g, b)
    }
}

pub struct Icons {
    pub app: &'static str,
    pub open: &'static str,
    pub closed: &'static str,
    pub pr: &'static str,
    pub draft: &'static str,
    pub milestone: &'static str,
    pub inbox: &'static str,
    pub all: &'static str,
    pub tag: &'static str,
    pub search: &'static str,
    pub status: &'static str,
    pub state: &'static str,
    pub comment: &'static str,
    pub selected: &'static str,
    pub image: &'static str,
    pub warn: &'static str,
    pub copy: &'static str,
}

const NERD: Icons = Icons {
    app: "\u{f09b}",
    open: "\u{f41b}",
    closed: "\u{f41d}",
    pr: "\u{f407}",
    draft: "\u{f448}",
    milestone: "\u{f45d}",
    inbox: "\u{f48d}",
    all: "\u{f0ca}",
    tag: "\u{f412}",
    search: "\u{f422}",
    status: "\u{f0ae}",
    state: "\u{f0b0}",
    comment: "\u{f41f}",
    selected: "●",
    image: "\u{f03e}",
    warn: "\u{f071}",
    copy: "\u{f0c5}",
};

const ASCII: Icons = Icons {
    app: "#",
    open: "o",
    closed: "x",
    pr: "P",
    draft: "~",
    milestone: ">",
    inbox: "*",
    all: "=",
    tag: "@",
    search: "/",
    status: "-",
    state: "-",
    comment: "\"",
    selected: "*",
    image: "[img]",
    warn: "!",
    copy: "[c]",
};

pub fn icons() -> &'static Icons {
    static I: OnceLock<bool> = OnceLock::new();
    if *I.get_or_init(|| std::env::var("GP_NO_ICONS").is_ok()) {
        &ASCII
    } else {
        &NERD
    }
}
