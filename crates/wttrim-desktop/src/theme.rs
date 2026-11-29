//! Design tokens from the approved HTML preview (third pass).

use gpui::{Hsla, WindowAppearance, rgb};

#[cfg(target_os = "macos")]
pub const MONO: &str = "Menlo";
#[cfg(target_os = "windows")]
pub const MONO: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const MONO: &str = "DejaVu Sans Mono";

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Hsla,
    pub raise: Hsla,
    pub sink: Hsla,
    pub sel: Hsla,
    pub ink: Hsla,
    pub dim: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub series: [Hsla; 6],
    pub other: Hsla,
    pub live: Hsla,
    pub stale: Hsla,
    pub stop: Hsla,
    pub on_stop: Hsla,
    pub scrim: Hsla,
}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Theme {
    pub fn new(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self {
                bg: c(0x121918),
                raise: c(0x182120),
                sink: c(0x222D2B),
                sel: c(0x22373D),
                ink: c(0xE3ECEA),
                dim: c(0x93A29F),
                accent: c(0x74C6DD),
                on_accent: c(0x06222B),
                series: [
                    c(0x62AEE4),
                    c(0xA994EC),
                    c(0x56C8BC),
                    c(0xEA8CAF),
                    c(0xB5CF6B),
                    c(0xE6A86C),
                ],
                other: c(0x4A5956),
                live: c(0x6FC78A),
                stale: c(0xE3AD52),
                stop: c(0xF07A70),
                on_stop: c(0x2A0705),
                scrim: gpui::hsla(165. / 360., 0.33, 0.035, 0.6),
            },
            _ => Self {
                bg: c(0xEEF1F0),
                raise: c(0xF9FBFA),
                sink: c(0xE1E7E5),
                sel: c(0xD8E5E9),
                ink: c(0x14201E),
                dim: c(0x5A6966),
                accent: c(0x1B6C86),
                on_accent: c(0xFFFFFF),
                series: [
                    c(0x2B7DB8),
                    c(0x7859C4),
                    c(0x1C948A),
                    c(0xC2557E),
                    c(0x5E8F2E),
                    c(0xB86A1F),
                ],
                other: c(0xA9B5B2),
                live: c(0x2B7A44),
                stale: c(0x9A5E0B),
                stop: c(0xB3312A),
                on_stop: c(0xFFFFFF),
                scrim: gpui::hsla(165. / 360., 0.33, 0.035, 0.6),
            },
        }
    }

    pub fn series(&self, index: usize) -> Hsla {
        self.series[index % self.series.len()]
    }
}
