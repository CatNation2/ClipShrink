//! Dark, flat theme with a single blue accent.

use imgui::{Style, StyleColor as C};

pub type Rgba = [f32; 4];

const fn hex(rgb: u32) -> Rgba {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
        1.0,
    ]
}

const fn alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], a]
}

pub const BG: Rgba = hex(0x131518);
pub const SURFACE: Rgba = hex(0x1a1d22);
pub const FRAME: Rgba = hex(0x23272e);
pub const FRAME_HOVER: Rgba = hex(0x2c313a);
pub const FRAME_ACTIVE: Rgba = hex(0x343a45);
pub const BORDER: Rgba = hex(0x2a2f37);
pub const TEXT: Rgba = hex(0xe6e8ec);
pub const TEXT_DIM: Rgba = hex(0x8b929e);

pub const ACCENT: Rgba = hex(0x4c8dff);
pub const ACCENT_HOVER: Rgba = hex(0x6aa0ff);
pub const ACCENT_ACTIVE: Rgba = hex(0x3a76e0);

pub const SUCCESS: Rgba = hex(0x4cc38a);
pub const ERROR: Rgba = hex(0xff6b61);

pub fn apply(style: &mut Style) {
    // Geometry: roomier padding, soft corners, almost no borders.
    style.window_padding = [16.0, 14.0];
    style.frame_padding = [10.0, 6.0];
    style.item_spacing = [8.0, 8.0];
    style.item_inner_spacing = [6.0, 4.0];
    style.indent_spacing = 16.0;
    style.scrollbar_size = 12.0;
    style.grab_min_size = 10.0;

    style.window_rounding = 0.0;
    style.child_rounding = 8.0;
    style.frame_rounding = 6.0;
    style.popup_rounding = 6.0;
    style.scrollbar_rounding = 6.0;
    style.grab_rounding = 6.0;
    style.tab_rounding = 6.0;

    style.window_border_size = 0.0;
    style.child_border_size = 1.0;
    style.popup_border_size = 1.0;
    style.frame_border_size = 0.0;
    style.disabled_alpha = 0.4;

    let colors: &[(C, Rgba)] = &[
        (C::Text, TEXT),
        (C::TextDisabled, TEXT_DIM),
        (C::WindowBg, BG),
        (C::ChildBg, SURFACE),
        (C::PopupBg, SURFACE),
        (C::Border, BORDER),
        (C::BorderShadow, [0.0; 4]),
        (C::FrameBg, FRAME),
        (C::FrameBgHovered, FRAME_HOVER),
        (C::FrameBgActive, FRAME_ACTIVE),
        (C::TitleBg, BG),
        (C::TitleBgActive, BG),
        (C::TitleBgCollapsed, BG),
        (C::MenuBarBg, SURFACE),
        (C::ScrollbarBg, [0.0; 4]),
        (C::ScrollbarGrab, FRAME_HOVER),
        (C::ScrollbarGrabHovered, FRAME_ACTIVE),
        (C::ScrollbarGrabActive, ACCENT),
        (C::CheckMark, ACCENT),
        (C::SliderGrab, ACCENT),
        (C::SliderGrabActive, ACCENT_HOVER),
        (C::Button, FRAME),
        (C::ButtonHovered, FRAME_HOVER),
        (C::ButtonActive, FRAME_ACTIVE),
        (C::Header, alpha(ACCENT, 0.25)),
        (C::HeaderHovered, alpha(ACCENT, 0.35)),
        (C::HeaderActive, alpha(ACCENT, 0.5)),
        (C::Separator, BORDER),
        (C::SeparatorHovered, ACCENT),
        (C::SeparatorActive, ACCENT),
        (C::ResizeGrip, [0.0; 4]),
        (C::ResizeGripHovered, alpha(ACCENT, 0.6)),
        (C::ResizeGripActive, ACCENT),
        (C::PlotHistogram, ACCENT),
        (C::PlotHistogramHovered, ACCENT_HOVER),
        (C::TextSelectedBg, alpha(ACCENT, 0.35)),
        (C::NavHighlight, ACCENT),
        (C::ModalWindowDimBg, [0.0, 0.0, 0.0, 0.5]),
    ];
    for &(slot, color) in colors {
        style[slot] = color;
    }
}

/// Style the next button(s) as the main call to action. Drop the returned tokens to undo.
pub fn primary_button(ui: &imgui::Ui) -> [imgui::ColorStackToken<'_>; 4] {
    [
        ui.push_style_color(C::Button, ACCENT),
        ui.push_style_color(C::ButtonHovered, ACCENT_HOVER),
        ui.push_style_color(C::ButtonActive, ACCENT_ACTIVE),
        ui.push_style_color(C::Text, hex(0xffffff)),
    ]
}
