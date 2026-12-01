//! A dark Material scheme derived from one accent color. The user picks the accent;
//! surfaces stay the same deep neutral so every accent looks deliberate.

use slint::{Color, ComponentHandle, ModelRc, VecModel};

use crate::{AppWindow, MaterialPalette, MaterialScheme, MaterialSchemes, Swatch};

pub const ACCENTS: [u32; 5] = [0x8B7CFF, 0x3DD6F5, 0xB8F35A, 0xFF8FB8, 0xFFB25C];

fn rgb(hex: u32) -> Color {
    Color::from_rgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// `t` of `a` mixed with `1 - t` of `b`.
fn mix(a: u32, b: u32, t: f32) -> Color {
    let ch = |x: u32, s: u32| ((x >> s) & 0xFF) as f32;
    let m = |s: u32| (ch(a, s) * t + ch(b, s) * (1.0 - t)).round() as u8;
    Color::from_rgb_u8(m(16), m(8), m(0))
}

pub fn scheme(accent: u32) -> MaterialScheme {
    let ink = 0x0B0C10;
    let white = 0xFFFFFF;
    let teal = 0x3DD6F5;
    let grey = 0x9AA1AF;
    MaterialScheme {
        primary: rgb(accent),
        surfaceTint: rgb(accent),
        onPrimary: rgb(ink),
        primaryContainer: mix(accent, 0x07080C, 0.28),
        onPrimaryContainer: mix(accent, white, 0.35),
        secondary: mix(accent, grey, 0.45),
        onSecondary: rgb(ink),
        secondaryContainer: rgb(0x23262F),
        onSecondaryContainer: rgb(0xD5D9E2),
        tertiary: rgb(teal),
        onTertiary: rgb(ink),
        tertiaryContainer: mix(teal, 0x07080C, 0.25),
        onTertiaryContainer: mix(teal, white, 0.35),
        error: rgb(0xFF6B6B),
        onError: rgb(0x2B0B0B),
        errorContainer: rgb(0x3A1416),
        onErrorContainer: rgb(0xFFD6D6),
        background: rgb(0x07080C),
        onBackground: rgb(0xECEEF3),
        surface: rgb(0x0B0C10),
        onSurface: rgb(0xECEEF3),
        surfaceVariant: rgb(0x1D2029),
        onSurfaceVariant: rgb(0x9AA1AF),
        outline: rgb(0x4A5060),
        outlineVariant: rgb(0x262A34),
        shadow: rgb(0x000000),
        scrim: rgb(0x000000),
        inverseSurface: rgb(0xECEEF3),
        inverseOnSurface: rgb(0x16181F),
        inversePrimary: mix(accent, 0x000000, 0.6),
        primaryFixed: mix(accent, white, 0.4),
        onPrimaryFixed: rgb(ink),
        primaryFixedDim: rgb(accent),
        onPrimaryFixedVariant: mix(accent, 0x000000, 0.45),
        secondaryFixed: rgb(0xD5D9E2),
        onSecondaryFixed: rgb(ink),
        secondaryFixedDim: rgb(grey),
        onSecondaryFixedVariant: rgb(0x2A2E39),
        tertiaryFixed: mix(teal, white, 0.4),
        onTertiaryFixed: rgb(ink),
        tertiaryFixedDim: rgb(teal),
        onTertiaryFixedVariant: mix(teal, 0x000000, 0.45),
        surfaceDim: rgb(0x07080C),
        surfaceBright: rgb(0x2A2E39),
        surfaceContainerLowest: rgb(0x050608),
        surfaceContainerLow: rgb(0x101218),
        surfaceContainer: rgb(0x14161C),
        surfaceContainerHigh: rgb(0x1A1D25),
        surfaceContainerHighest: rgb(0x23262F),
    }
}

pub fn apply(ui: &AppWindow, index: usize) {
    let index = index.min(ACCENTS.len() - 1);
    let s = scheme(ACCENTS[index]);
    ui.global::<MaterialPalette>().set_schemes(MaterialSchemes { light: s.clone(), dark: s });
    let swatches: Vec<Swatch> = ACCENTS
        .iter()
        .enumerate()
        .map(|(i, c)| Swatch { color: rgb(*c), selected: i == index })
        .collect();
    ui.set_swatches(ModelRc::new(VecModel::from(swatches)));
}
