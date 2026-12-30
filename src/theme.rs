use gpui_kit::*;

#[derive(Clone, Copy)]
pub struct Theme {
    pub window_chrome: Hsla,
    pub recessed: Hsla,
    pub sidebar: Hsla,
    pub base: Hsla,
    pub surface: Hsla,
    pub elevated: Hsla,
    pub floating_overlay: Hsla,
    pub text: Hsla,
    pub secondary: Hsla,
    pub muted: Hsla,
    pub accent_primary: Hsla,
    pub close_hover: Hsla,
    pub white: Hsla,
    pub black: Hsla,
}
impl Global for Theme {}

impl Default for Theme {
    fn default() -> Self {
        let ink = |hex| Hsla::from(rgb(hex));
        Self {
            window_chrome: ink(OBSIDIAN).opacity(material_alpha(0.84)),
            recessed: ink(0x10131C).opacity(0.88),
            sidebar: ink(0x10131C).opacity(0.74),
            base: ink(0x10131C).opacity(0.55),
            surface: ink(0x171A24),
            elevated: ink(0x171D28).opacity(0.95),
            floating_overlay: ink(0x242733).opacity(0.96),
            text: ink(0xffffff).opacity(0.94),
            secondary: ink(0xffffff).opacity(0.73),
            muted: ink(0xA4ABBE),
            accent_primary: ink(0xFFF0DB),
            white: ink(0xffffff),
            black: ink(0),
            close_hover: ink(0xC42B1C),
        }
    }
}

pub trait GatefoldTheme {
    fn theme(&self) -> Theme;
}
impl GatefoldTheme for App {
    fn theme(&self) -> Theme {
        *self.global::<Theme>()
    }
}

pub const DIVIDER: f32 = 0.06;
pub const CONTROL: f32 = 0.10;
pub const LIP: f32 = 0.12;
pub const HOVER: f32 = 0.20;
pub const DISABLED: f32 = 0.38;
pub const OBSIDIAN: u32 = 0x07080B;
pub const PANEL_RADIUS: f32 = 14.;
pub const HOVER_MS: u64 = 100;
pub const RAIL_MS: u64 = 240;
pub const TITLEBAR_HEIGHT: f32 = 36.;
pub const SEARCH_ROW_HEIGHT: f32 = 48.;
pub const TOP: f32 = TITLEBAR_HEIGHT + SEARCH_ROW_HEIGHT;
pub fn rail_width(vw: f32, open: f32) -> f32 {
    64. + ((vw * 0.163).clamp(196., 272.) - 64.) * open
}
pub fn inset(vw: f32) -> f32 {
    (vw * 0.019).clamp(18., 40.)
}
pub fn pastel(mut accent: Hsla) -> Hsla {
    accent.l = 0.80;
    accent.s = (accent.s + 0.18).min(0.95);
    accent
}
pub const SLEEVE_MS: u64 = 280;
pub const WASH_MS: u64 = 640;
pub const DOCK_HEIGHT: f32 = 68.;
pub const DOCK_BOTTOM: f32 = 16.;
pub const DOCK_ART: f32 = 44.;
pub const DOCK_RADIUS: f32 = DOCK_HEIGHT / 2.;
pub const PRINT_RADIUS: f32 = 12.;
pub const CONTROL_RADIUS: f32 = 8.;
pub const DRAWER: f32 = 304.;
pub const DOCK_LANE: f32 = DOCK_HEIGHT + DOCK_BOTTOM + 10.;
pub const DEFAULT_ACCENT: u32 = 0x9FA8C2;

fn material_alpha(mica: f32) -> f32 {
    if cfg!(target_os = "windows") {
        mica
    } else {
        1.0
    }
}

pub const UI: &str = if cfg!(target_os = "linux") {
    "Noto Sans"
} else {
    "Segoe UI Variable"
};
pub const SERIF: &str = if cfg!(target_os = "linux") {
    "Liberation Serif"
} else {
    "Georgia"
};

pub fn numbers() -> Font {
    static NUMBERS: std::sync::LazyLock<Font> = std::sync::LazyLock::new(|| {
        let mut f = font(if cfg!(target_os = "linux") {
            "DejaVu Sans Mono"
        } else {
            "Cascadia Mono"
        });
        f.features = FontFeatures::new([(FontFeatureTag::expect_valid(*b"tnum"), 1)]);
        f.fallbacks = Some(FontFallbacks(std::sync::Arc::new(vec!["Consolas".into()])));
        f
    });
    NUMBERS.clone()
}

pub fn type_line(size: f32, height: f32, color: Hsla) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(height))
        .text_color(color)
}

pub fn accent_from_rgb(color: [u8; 3]) -> Hsla {
    let mut ink = Hsla::from(Rgba {
        r: color[0] as f32 / 255.,
        g: color[1] as f32 / 255.,
        b: color[2] as f32 / 255.,
        a: 1.,
    });
    ink.s = (ink.s * 1.45).clamp(0.42, 0.95);
    ink.l = 0.63;
    ink
}

pub fn default_accent() -> Hsla {
    let mut ink = Hsla::from(rgb(DEFAULT_ACCENT));
    ink.l = 0.63;
    ink
}

pub fn shadow(color: Hsla, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

impl Theme {
    pub fn halo(self, tint: Hsla) -> Vec<BoxShadow> {
        vec![
            shadow(self.black.opacity(0.36), 4., 8., 0.),
            shadow(tint.opacity(0.52), 5., 18., 1.),
        ]
    }
    pub fn sheen(self, r: f32) -> Div {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(28.))
            .rounded_t(px(r))
            .bg(linear_gradient(
                180.,
                linear_color_stop(self.white.opacity(0.09), 0.),
                linear_color_stop(self.white.opacity(0.), 1.),
            ))
    }
    pub fn glass(self, fill: Hsla, r: f32, light: Option<Hsla>) -> Div {
        let mut shadows = vec![
            shadow(self.black.opacity(0.14), 12., 24., 0.),
            shadow(self.black.opacity(0.18), 3., 6., 0.),
        ];
        if let Some(tint) = light {
            shadows.push(shadow(tint.opacity(0.24), 6., 24., -3.));
        }
        div()
            .relative()
            .rounded(px(r))
            .overflow_hidden()
            .bg(fill)
            .border_1()
            .border_color(self.white.opacity(LIP))
            .shadow(shadows)
            .child(self.sheen(r - 1.))
    }
}
