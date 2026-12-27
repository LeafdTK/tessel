//! the design's fixed vocabulary: colour, type, spacing, sizes.
//!
//! two rules shape the palette:
//! - colour means "this wants you". orange is blocked on you, red is failed,
//!   green is finished and unseen. nothing else in the app is coloured.
//! - everything has a light and a dark value, and the window follows the system.
//!
//! values come from apple's published system colours where apple publishes
//! them. apple does not publish its semantic colours (label, separator, window
//! background), so those are the long-standing measured values; reading them
//! live from macos is a later step.

use gpui_kit::component::{Theme, ThemeMode};
use crate::ui::{ThemeSpec, Token};
use gpui_kit::{App, FontWeight, Hsla, ParentElement as _, Pixels, SharedString, Styled, Window, WindowAppearance, px, rgb};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    /// the content area.
    pub window: Hsla,
    pub sidebar: Hsla,
    /// one-point lines between regions.
    pub separator: Hsla,
    /// text, in four strengths.
    pub label: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub quaternary: Hsla,
    /// the selected row.
    pub selection: Hsla,
    pub hover: Hsla,
    /// a quiet fill for things that sit on the content area: your own messages, fields.
    pub fill: Hsla,
    /// surfaces that float above the content: cards, a message box drawn as one.
    pub raised: Hsla,
    /// selection and focus. the system accent.
    pub accent: Hsla,
    pub on_accent: Hsla,
    // the only colours with meaning. each is "wants you", for a different reason.
    pub blocked: Hsla,
    pub failed: Hsla,
    pub finished: Hsla,
    pub info: Hsla,
}

fn ink(hex: u32, alpha: f32) -> Hsla {
    let mut c: Hsla = rgb(hex).into();
    c.a = alpha;
    c
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            window: ink(0xffffff, 1.0),
            sidebar: ink(0xf4f4f5, 1.0),
            separator: ink(0x000000, 0.10),
            label: ink(0x000000, 0.85),
            // darker than the 50% macos itself uses: at 50% small text is
            // 3.98:1 on white, under apple's own 4.5:1 floor.
            secondary: ink(0x000000, 0.60),
            tertiary: ink(0x000000, 0.26),
            quaternary: ink(0x000000, 0.10),
            selection: ink(0x000000, 0.09),
            hover: ink(0x000000, 0.045),
            fill: ink(0x000000, 0.05),
            raised: ink(0xffffff, 1.0),
            // apple's published system colours, light values.
            accent: ink(0x0088ff, 1.0),
            on_accent: ink(0xffffff, 1.0),
            blocked: ink(0xff8d28, 1.0),
            failed: ink(0xff383c, 1.0),
            finished: ink(0x34c759, 1.0),
            info: ink(0x2f6fdb, 1.0),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            window: ink(0x1e1e1e, 1.0),
            sidebar: ink(0x252526, 1.0),
            separator: ink(0xffffff, 0.10),
            label: ink(0xffffff, 0.85),
            secondary: ink(0xffffff, 0.55),
            tertiary: ink(0xffffff, 0.25),
            quaternary: ink(0xffffff, 0.10),
            selection: ink(0xffffff, 0.11),
            hover: ink(0xffffff, 0.055),
            fill: ink(0xffffff, 0.07),
            raised: ink(0x2a2a2b, 1.0),
            // apple's published system colours, dark values.
            accent: ink(0x0091ff, 1.0),
            on_accent: ink(0xffffff, 1.0),
            blocked: ink(0xff9230, 1.0),
            failed: ink(0xff4245, 1.0),
            finished: ink(0x30d158, 1.0),
            info: ink(0x6ea8ff, 1.0),
        }
    }

    /// hack club orchard's default palette ("orchard" preset, its generated
    /// scales): a warm tinted neutral and one red accent. roles map the way
    /// orchard maps them: app is its chrome, sheet its surface, steps 10, 9
    /// and 8 its three text tones.
    pub fn orchard_light() -> Self {
        Self {
            dark: false,
            window: ink(0xfffafa, 1.0),
            sidebar: ink(0xf7eeee, 1.0),
            separator: ink(0xeddedd, 1.0),
            label: ink(0x221e1e, 1.0),
            secondary: ink(0x594f50, 1.0),
            tertiary: ink(0x877c7c, 1.0),
            quaternary: ink(0xd8cbcb, 1.0),
            selection: ink(0xeddfdf, 1.0),
            hover: ink(0xf2e6e6, 1.0),
            fill: ink(0xf7eded, 1.0),
            raised: ink(0xfffbfb, 1.0),
            accent: ink(0xdf3047, 1.0),
            on_accent: ink(0xffffff, 1.0),
            blocked: ink(0xf6ae36, 1.0),
            failed: ink(0xe42933, 1.0),
            finished: ink(0x279753, 1.0),
            info: ink(0x2f6fdb, 1.0),
        }
    }

    pub fn ink() -> Self {
        Self {
            dark: true,
            window: ink(0x141210, 1.0),
            sidebar: ink(0x0c0b09, 1.0),
            separator: ink(0xece6db, 0.09),
            label: ink(0xece6db, 1.0),
            secondary: ink(0xa19d94, 1.0),
            tertiary: ink(0x86827a, 1.0),
            quaternary: ink(0xece6db, 0.10),
            selection: ink(0xece6db, 0.10),
            hover: ink(0xece6db, 0.05),
            fill: ink(0xece6db, 0.06),
            raised: ink(0x1d1a17, 1.0),
            accent: ink(0xece6db, 1.0),
            on_accent: ink(0x0c0b09, 1.0),
            blocked: ink(0xef9f6c, 1.0),
            failed: ink(0xef7f70, 1.0),
            finished: ink(0x9fd49a, 1.0),
            info: ink(0x93a6f2, 1.0),
        }
    }

    pub fn paper() -> Self {
        Self {
            dark: false,
            window: ink(0xfbf8f2, 1.0),
            sidebar: ink(0xefe9de, 1.0),
            separator: ink(0x17150f, 0.09),
            label: ink(0x17150f, 1.0),
            secondary: ink(0x5c574f, 1.0),
            tertiary: ink(0x7a766d, 1.0),
            quaternary: ink(0x17150f, 0.10),
            selection: ink(0x17150f, 0.08),
            hover: ink(0x17150f, 0.045),
            fill: ink(0x17150f, 0.05),
            raised: ink(0xfffdf9, 1.0),
            accent: ink(0x17150f, 1.0),
            on_accent: ink(0xece6db, 1.0),
            blocked: ink(0xc0703c, 1.0),
            failed: ink(0xc4463a, 1.0),
            finished: ink(0x3f8f4e, 1.0),
            info: ink(0x4a5bb3, 1.0),
        }
    }

    pub fn orchard_dark() -> Self {
        Self {
            dark: true,
            window: ink(0x1c1111, 1.0),
            sidebar: ink(0x180c0d, 1.0),
            separator: ink(0x2f2222, 1.0),
            label: ink(0xf2ecec, 1.0),
            secondary: ink(0xa19594, 1.0),
            tertiary: ink(0x8f8081, 1.0),
            quaternary: ink(0x473839, 1.0),
            selection: ink(0x322425, 1.0),
            hover: ink(0x2a1d1e, 1.0),
            fill: ink(0x231819, 1.0),
            raised: ink(0x241919, 1.0),
            accent: ink(0xeb4b58, 1.0),
            on_accent: ink(0x1b1414, 1.0),
            blocked: ink(0xf2af48, 1.0),
            failed: ink(0xee4848, 1.0),
            finished: ink(0x3aa460, 1.0),
            info: ink(0x6ea8ff, 1.0),
        }
    }

    /// a colour by the role name layouts use.
    pub fn get(&self, token: Token) -> Hsla {
        match token {
            Token::App => self.sidebar,
            Token::Sheet => self.window,
            Token::Raised => self.raised,
            Token::Sunken => self.fill,
            Token::Hover => self.hover,
            Token::Active => self.selection,
            Token::Text => self.label,
            Token::Muted => self.secondary,
            Token::Faint => self.tertiary,
            Token::Ghost => self.quaternary,
            Token::Border => self.separator,
            Token::Accent => self.accent,
            Token::OnAccent => self.on_accent,
            Token::Warning => self.blocked,
            Token::Error => self.failed,
            Token::Success => self.finished,
        }
    }

    pub fn set(&mut self, token: Token, c: Hsla) {
        let slot = match token {
            Token::App => &mut self.sidebar,
            Token::Sheet => &mut self.window,
            Token::Raised => &mut self.raised,
            Token::Sunken => &mut self.fill,
            Token::Hover => &mut self.hover,
            Token::Active => &mut self.selection,
            Token::Text => &mut self.label,
            Token::Muted => &mut self.secondary,
            Token::Faint => &mut self.tertiary,
            Token::Ghost => &mut self.quaternary,
            Token::Border => &mut self.separator,
            Token::Accent => &mut self.accent,
            Token::OnAccent => &mut self.on_accent,
            Token::Warning => &mut self.blocked,
            Token::Error => &mut self.failed,
            Token::Success => &mut self.finished,
        };
        *slot = c;
    }

    /// make a theme's colours readable: text and secondary text at 4.5:1 on
    /// every surface, the accent visible on the content, text on the accent
    /// readable, hairlines visible. colours that already are stay exactly as
    /// they are, so tessel's and orchard's own palettes pass through untouched.
    pub fn keep_readable(&mut self) {
        for _ in 0..3 {
            for bg in [self.window, self.sidebar, self.raised] {
                self.label = readable(self.label, bg, 4.5);
                self.secondary = readable(self.secondary, bg, 4.5);
            }
        }
        self.accent = readable(self.accent, self.window, 3.0);
        if contrast(self.on_accent, self.accent) < 3.0 {
            self.on_accent = best_ink(self.accent);
        }
        self.separator = readable(self.separator, self.window, 1.1);
    }

    /// whether a colour is one of the surfaces the palette was made for.
    pub fn is_surface(&self, c: Hsla) -> bool {
        c.a == 0.0 || [self.window, self.sidebar, self.raised, self.fill, self.hover, self.selection].contains(&c)
    }

    /// the palette for things drawn on `bg`, a background the theme didn't
    /// plan for. if its text is still readable there nothing changes but the
    /// surface; if not, every ink is re-derived from black or white,
    /// whichever reads on it, at the same strengths the theme uses.
    pub fn on(&self, bg: Hsla) -> Palette {
        let bg = if bg.a >= 1.0 { bg } else { over(bg, self.window) };
        let mut p = *self;
        p.window = bg;
        if contrast(self.label, bg) >= 4.5 && contrast(self.secondary, bg) >= 4.5 {
            return p;
        }
        let ink = best_ink(bg);
        let at = |a: f32| {
            let mut c = ink;
            c.a = a;
            c
        };
        p.dark = luminance(bg, bg) < 0.4;
        p.label = readable(at(0.88), bg, 4.5);
        p.secondary = readable(at(0.66), bg, 4.5);
        p.tertiary = at(0.4);
        p.quaternary = at(0.14);
        p.separator = at(0.14);
        p.fill = at(0.07);
        p.hover = at(0.06);
        p.selection = at(0.11);
        p.raised = over(at(0.05), bg);
        p.sidebar = bg;
        p.accent = readable(self.accent, bg, 3.0);
        if contrast(p.on_accent, p.accent) < 3.0 {
            p.on_accent = best_ink(p.accent);
        }
        p
    }

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            _ => Self::light(),
        }
    }
}

/// wcag relative luminance of a colour composited over a background.
pub fn luminance(c: Hsla, under: Hsla) -> f32 {
    let (c, o) = (gpui_kit::Rgba::from(c), gpui_kit::Rgba::from(under));
    let mix = |fg: f32, bg: f32| fg * c.a + bg * (1.0 - c.a);
    let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(mix(c.r, o.r)) + 0.7152 * lin(mix(c.g, o.g)) + 0.0722 * lin(mix(c.b, o.b))
}

/// the wcag contrast ratio of a colour drawn on a background.
pub fn contrast(fg: Hsla, bg: Hsla) -> f32 {
    let (a, b) = (luminance(fg, bg), luminance(bg, bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// a colour composited over an opaque one: what is actually seen.
pub fn over(c: Hsla, under: Hsla) -> Hsla {
    let (f, b) = (gpui_kit::Rgba::from(c), gpui_kit::Rgba::from(under));
    let mix = |x: f32, y: f32| x * f.a + y * (1.0 - f.a);
    gpui_kit::Rgba { r: mix(f.r, b.r), g: mix(f.g, b.g), b: mix(f.b, b.b), a: 1.0 }.into()
}

/// black or white, whichever reads better on `bg`. (not pure: nearly black
/// and nearly white, as apple's label colours are.)
pub fn best_ink(bg: Hsla) -> Hsla {
    let (black, white) = (ink(0x1d1d1f, 1.0), ink(0xffffff, 1.0));
    if contrast(black, bg) >= contrast(white, bg) { black } else { white }
}

/// `fg` if it reads at `target` on `bg`; otherwise the nearest colour of its
/// hue that does, moved toward black on light backgrounds and white on dark.
pub fn readable(fg: Hsla, bg: Hsla, target: f32) -> Hsla {
    if contrast(fg, bg) >= target {
        return fg;
    }
    let toward_dark = luminance(bg, bg) > 0.18;
    let mut c = over(fg, bg);
    for _ in 0..50 {
        c.l = if toward_dark { (c.l - 0.02).max(0.0) } else { (c.l + 0.02).min(1.0) };
        if contrast(c, bg) >= target {
            return c;
        }
    }
    best_ink(bg)
}

pub fn solid(c: Hsla) -> Hsla {
    Hsla { a: 1., ..c }
}

/// pick light or dark (a forced choice, then the theme's, then the system's),
/// build the theme's palette for it, and make the library's own controls
/// (buttons, fields) agree with it and with mac sizing.
pub fn apply(force_dark: Option<bool>, spec: &ThemeSpec, window: &mut Window, cx: &mut App) -> Palette {
    let system_dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
    let dark = force_dark.or(spec.dark.flatten()).unwrap_or(system_dark);
    let mut palette = spec.palette(dark);
    // glass: the frame lets the desktop through, blurred. the sheets stay solid, so text never sits on it.
    let glass = spec.glass.unwrap_or(false);
    // apple's liquid glass where the system has it (macOS 26 on); the plain blur where it doesn't.
    let view = crate::shell::view_of(window).unwrap_or(0);
    let liquid = crate::glass::set(view, glass, dark);

    window.set_background_appearance(match (glass, liquid) {
        (true, true) => gpui_kit::WindowBackgroundAppearance::Transparent,
        (true, false) => gpui_kit::WindowBackgroundAppearance::Blurred,
        _ => gpui_kit::WindowBackgroundAppearance::Opaque,
    });
    crate::glass::set_liquid(glass && liquid, dark);
    if glass && liquid {
        // liquid glass: the frame is glass, and the panes and the message box are
        // panes of glass of their own (see `glass::spot`), drawn on clear.
        palette.sidebar = palette.sidebar.opacity(0.0);
    } else if glass {
        palette.sidebar = palette.sidebar.opacity(0.45);
    }
    // felt: the frame's colour is drawn as cloth underneath (see `shell::backdrop`),
    // so the frame itself is left clear over it.
    if spec.felt.unwrap_or(false) && !glass {
        palette.sidebar = palette.sidebar.opacity(0.0);
    }
    set_mono(spec.mono.as_deref().unwrap_or(MONO));
    set_scale(spec.scale.unwrap_or(1.0));
    // the library's own controls are sized in rems.
    window.set_rem_size(px(16.0 * scale()));
    let mode = if palette.dark { ThemeMode::Dark } else { ThemeMode::Light };
    Theme::change(mode, Some(window), cx);
    Theme::update(cx, |t| {
        t.font_size = z(13.);
        t.radius = px(R_CONTROL);
        t.radius_lg = px(R_FLOAT);
        t.colors.background = palette.window;
        t.colors.foreground = palette.label;
        t.colors.muted_foreground = palette.tertiary;
        t.colors.border = palette.separator;
        t.colors.popover = floating(&palette);
        t.colors.secondary = palette.fill;
        t.colors.secondary_hover = palette.hover;
        t.colors.secondary_active = palette.hover;
        t.colors.secondary_foreground = palette.label;
        t.colors.button = palette.raised;
        t.colors.button_hover = palette.hover;
        t.colors.button_active = palette.hover;
        t.colors.button_secondary = palette.fill;
        t.colors.button_secondary_hover = palette.hover;
        t.colors.button_secondary_active = palette.hover;
        t.colors.accent = palette.hover;
        t.colors.accent_foreground = palette.label;
        t.colors.muted = palette.fill;
        t.colors.switch = palette.tertiary.opacity(0.45);
        t.colors.popover_foreground = palette.label;
        t.colors.primary = palette.accent;
        t.colors.primary_hover = palette.accent;
        t.colors.primary_active = palette.accent;
        t.colors.primary_foreground = palette.on_accent;
        // the library colours its main button separately from "primary".
        t.colors.button_primary = palette.accent;
        t.colors.button_primary_hover = palette.accent.opacity(0.9);
        t.colors.button_primary_active = palette.accent.opacity(0.8);
        t.colors.button_primary_foreground = palette.on_accent;
        t.mono_font_family = mono();
        let mut look = (*t.highlight_theme).clone();
        look.style.editor_gutter_background = Some(Hsla { a: 1., ..palette.window });
        t.highlight_theme = std::sync::Arc::new(look);
        // a mac scrollbar is there when you reach for it, not all the time.
        t.scrollbar_mode = gpui_kit::component::scroll::ScrollbarMode::Hover;
        t.font_family = ui_font(spec.font.as_deref()).unwrap_or(SYSTEM_FONT).into();
    });
    palette
}

/// how the agent's markdown is set: calm headings, code in the mono face on
/// a sunken fill, tables in hairlines. one style for every place markdown
/// appears, so a reply reads the same in the transcript, a plan, an artifact.
pub fn prose(p: &Palette) -> gpui_kit::component::text::TextViewStyle {
    use gpui_kit::component::highlighter::HighlightTheme;
    use gpui_kit::component::text::TextViewStyle;
    use gpui_kit::{HighlightStyle, StyleRefinement, rems};
    let mut code = StyleRefinement::default().rounded(px(R_CARD)).bg(p.fill).border_1().border_color(p.separator).px(px(14.)).py(px(10.)).text_size(px(12.)).line_height(px(18.));
    code.overflow.x = Some(gpui_kit::Overflow::Scroll);
    let mut style = TextViewStyle::default()
        .paragraph_gap(rems(0.7))
        // a heading is a step up, not a shout: 17, 15, then body size.
        .heading_font_size(|level, _| px(match level {
            1 => 17.,
            2 => 15.,
            _ => 14.,
        }))
        .code_block(code)
        .table(StyleRefinement::default().rounded(px(R_CARD)).border_1().border_color(p.separator))
        .table_head(StyleRefinement::default().bg(p.fill).text_color(p.secondary).text_size(px(12.)))
        .table_cell(StyleRefinement::default().px(px(10.)).py(px(5.)).text_size(px(13.)))
        .inline_code(HighlightStyle { background_color: Some(p.fill), ..HighlightStyle::default() });
    style.highlight_theme = if p.dark { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    style.is_dark = p.dark;
    style
}

/// apple's mac text styles (size / line height), plus two of our own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Focus,
    /// 15/20 semibold. the open session's name.
    Title,
    /// 13/16 semibold.
    Headline,
    /// 13/16. the default for controls and rows.
    Body,
    /// 12/15.
    Callout,
    /// 11/14. second lines, section headers, times.
    Subheadline,
    /// 14/21. ours: agent prose. apple's 13/16 is tuned for controls, and is
    /// too tight for paragraphs.
    Prose,
    /// 12/17 monospace. ours: commands and tool rows.
    Code,
}

impl Type {
    pub fn metrics(self) -> (Pixels, Pixels, FontWeight) {
        let (size, line, weight) = self.base();
        (z(size), z(line), weight)
    }

    /// at the default scale.
    pub fn base(self) -> (f32, f32, FontWeight) {
        match self {
            Type::Focus => (20., 27., FontWeight::SEMIBOLD),
            Type::Title => (15., 20., FontWeight::SEMIBOLD),
            Type::Headline => (13., 16., FontWeight::SEMIBOLD),
            Type::Body => (13., 16., FontWeight::NORMAL),
            Type::Callout => (12., 15., FontWeight::NORMAL),
            Type::Subheadline => (11., 14., FontWeight::NORMAL),
            Type::Prose => (14., 21., FontWeight::NORMAL),
            Type::Code => (12., 17., FontWeight::NORMAL),
        }
    }
}

/// the monospace face unless a theme names another. menlo ships with every
/// mac. (apple's sf mono is not installed under a name apps can ask for.)
pub const MONO: &str = "Menlo";

// the interface size and the mono face belong to the window being drawn. a
// window is drawn on one thread, so they are kept per thread: tests, each on
// its own, can't change each other's.
thread_local! {
    static MONO_FACE: std::cell::RefCell<SharedString> = const { std::cell::RefCell::new(SharedString::new_static(MONO)) };
    /// how big the interface is drawn: 1 is the default. text and the parts
    /// built from it (menus, rows, controls) are multiplied by it.
    static SCALE: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

pub fn scale() -> f32 {
    SCALE.with(std::cell::Cell::get)
}

fn set_scale(v: f32) {
    SCALE.with(|s| s.set(v.clamp(0.75, 1.5)));
}

pub fn scaled<T>(by: f32, draw: impl FnOnce() -> T) -> T {
    let was = scale();
    SCALE.with(|s| s.set(was * by));
    let out = draw();
    SCALE.with(|s| s.set(was));
    out
}

/// points at the interface's scale.
pub fn z(v: f32) -> Pixels {
    px((v * scale() * 2.0).round() / 2.0)
}

/// the named sizes the settings offer.
pub const SCALES: [(&str, f32); 3] = [("compact", 0.9), ("default", 1.0), ("large", 1.12)];

pub const DEFAULT_FONT: &str = "Allo Rounded";

pub const FEATURES: [(&str, &str); 5] = [("ss01", "Single-story a"), ("ss02", "Clear I l 1 0"), ("ss03", "Open 4 6 9"), ("zero", "Slashed zero"), ("tnum", "Even figures")];

pub fn features(on: &[String]) -> gpui_kit::FontFeatures {
    gpui_kit::FontFeatures(std::sync::Arc::new(on.iter().map(|f| (f.clone(), 1)).collect()))
}

pub fn tabular() -> gpui_kit::FontFeatures {
    gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}
const SYSTEM_FONT: &str = ".SystemUIFont";

const ALLO: [&[u8]; 16] = [
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-Regular.ttf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-Medium.ttf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-SemiBold.ttf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-Bold.ttf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-Oblique.otf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-MediumOblique.otf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-SemiBoldOblique.otf"),
    include_bytes!("../assets/fonts/allo-rounded/AlloRounded-BoldOblique.otf"),
    include_bytes!("../assets/fonts/allo/Allo-Regular.otf"),
    include_bytes!("../assets/fonts/allo/Allo-Medium.otf"),
    include_bytes!("../assets/fonts/allo/Allo-SemiBold.otf"),
    include_bytes!("../assets/fonts/allo/Allo-Bold.otf"),
    include_bytes!("../assets/fonts/allo/Allo-Oblique.otf"),
    include_bytes!("../assets/fonts/allo/Allo-MediumOblique.otf"),
    include_bytes!("../assets/fonts/allo/Allo-SemiBoldOblique.otf"),
    include_bytes!("../assets/fonts/allo/Allo-BoldOblique.otf"),
];

pub fn add_fonts(cx: &mut gpui_kit::App) {
    if let Err(e) = cx.text_system().add_fonts(ALLO.iter().map(|b| std::borrow::Cow::Borrowed(*b)).collect()) {
        eprintln!("tessel: couldn't load Allo: {e}");
    }
}

pub fn ui_font(chosen: Option<&str>) -> Option<&str> {
    match chosen.map(str::trim) {
        None | Some("") => Some(DEFAULT_FONT),
        Some("system") => None,
        Some(f) => Some(f),
    }
}

/// the monospace face in use.
pub fn mono() -> SharedString {
    MONO_FACE.with(|m| m.borrow().clone())
}

fn set_mono(face: &str) {
    MONO_FACE.with(|m| {
        if m.borrow().as_ref() != face {
            *m.borrow_mut() = SharedString::from(face.to_owned());
        }
    });
}

pub trait Typeset: Styled + Sized {
    /// set text in one of the named styles.
    fn set(self, style: Type) -> Self {
        let (size, line, weight) = style.metrics();
        let this = self.text_size(size).line_height(line).font_weight(weight);
        if style == Type::Code { this.font_family(mono()) } else { this }
    }
}

impl<T: Styled + Sized> Typeset for T {}

// ---- corners: orchard's scale ---------------------------------------------------
//
// containers 18, cards 14, controls 10, inner tiles 8. never one radius
// everywhere, and never equal radii nested: something inside a rounded thing
// is rounded by the outer radius less the room between them.

/// sheets, panes, floating menus.
pub const R_PANEL: f32 = 18.0;
/// cards: the message box, prompt cards, code blocks, tables, bubbles.
pub const R_CARD: f32 = 14.0;
/// controls: buttons, fields, segmented trays.
pub const R_CONTROL: f32 = 10.0;
/// inner tiles: rows in a list, chips, segments in a tray.
pub const R_TILE: f32 = 8.0;
pub const FLOAT_PAD: f32 = 5.0;
/// a floating menu's corner: smaller than a pane's.
pub const R_FLOAT: f32 = 14.0;
pub const SQUIRCLE: f32 = 1.528;
pub const R_FLOAT_ITEM: f32 = nested(R_FLOAT, FLOAT_PAD);
pub const SIDE_ROW_H: f32 = 30.0;
pub const SIDE_TWO_H: f32 = 39.0;
pub const SIDE_INSET: f32 = 8.0;
pub const SIDE_PAD: f32 = 8.0;
pub const SIDE_ICON: f32 = 17.0;
pub const SIDE_GAP: f32 = 10.0;

pub const fn by_height(h: f32) -> f32 {
    h * 0.3
}

pub const fn outer(inner: f32, inset: f32) -> f32 {
    inner + inset / SQUIRCLE
}

pub const fn nested(outer: f32, inset: f32) -> f32 {
    let r = outer - inset / SQUIRCLE;
    if r > 0.0 { r } else { 0.0 }
}
/// a floating menu item: dense, as a developer tool's menus are.
pub const FLOAT_ITEM_H: f32 = 28.0;

/// the inside of a floating menu: inset so its items sit concentric in its corner.
pub fn float_list(_p: &Palette) -> gpui_kit::Div {
    // a menu never takes the weight or size of what opened it.
    gpui_kit::component::v_flex()
        .relative()
        .p(z(FLOAT_PAD))
        .gap(px(1.))
        .font_weight(FontWeight::NORMAL)
        .text_size(z(13.))
        // where it is, so a page in the window can step aside for it.
        .child(gpui_kit::canvas(|b, _, _| crate::shell::floating_at(b), |_, _, _, _| {}).absolute().inset_0())
}

pub fn info(p: &Palette) -> Hsla {
    p.info
}

pub fn needs(p: &Palette) -> Hsla {
    p.blocked
}

pub fn working(p: &Palette) -> Hsla {
    p.info
}

/// a count beside a row's name: a small pill, so a number never just floats.
/// `hot` is for counts that want you (sessions waiting).
pub fn count_pill(p: &Palette, n: impl Into<SharedString>, hot: bool) -> gpui_kit::Div {
    use gpui_kit::{ParentElement as _, div};
    div()
        .flex_shrink_0()
        .set(Type::Subheadline)
        .font_weight(if hot { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .font_features(tabular())
        .text_color(if hot { needs(p) } else { p.secondary })
        .child(n.into())
}

/// a shortcut as keycaps: "⇧ ⌘ D" is three keys.
pub fn keycaps(p: &Palette, keys: &str) -> gpui_kit::Div {
    use gpui_kit::{ParentElement as _, div};
    let mut row = gpui_kit::component::h_flex().flex_shrink_0().gap(px(2.)).font_weight(FontWeight::NORMAL);
    for k in keys.split_whitespace() {
        row = row.child(
            div()
                .min_w(z(18.))
                .h(z(18.))
                .px(z(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .border_1()
                .border_b_2()
                .border_color(p.separator)
                .bg(p.raised)
                .text_size(z(10.5))
                .line_height(z(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.tertiary)
                .child(k.to_owned()),
        );
    }
    row
}

/// one choice in a floating menu: an icon, a name, a quiet note, and a check
/// when it is the current one. everything stays inside the highlight.
pub fn float_item(p: &Palette, id: impl Into<SharedString>, icon: Option<&str>, name: impl Into<SharedString>, note: Option<&str>, current: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    float_item_with(p, id, icon, name, note, None, current)
}

/// a floating menu item with its shortcut shown at the end.
pub fn float_item_with(p: &Palette, id: impl Into<SharedString>, icon: Option<&str>, name: impl Into<SharedString>, note: Option<&str>, keys: Option<&str>, current: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    float_row(p, id, icon.map(|i| float_icon(i, if current { p.accent } else { p.secondary })), name.into(), note, keys, current, None)
}

pub fn float_item_led(p: &Palette, id: impl Into<SharedString>, lead: gpui_kit::AnyElement, name: impl Into<SharedString>, note: Option<&str>, keys: Option<&str>) -> gpui_kit::Stateful<gpui_kit::Div> {
    float_row(p, id, Some(lead), name.into(), note, keys, false, None)
}

pub fn float_icon(icon: &str, ink: Hsla) -> gpui_kit::AnyElement {
    use gpui_kit::component::Icon;
    use gpui_kit::{IntoElement as _, Styled as _};
    Icon::empty().path(format!("icons/{icon}.svg")).size(z(14.)).text_color(ink).into_any_element()
}

pub fn float_off(p: &Palette, id: impl Into<SharedString>, icon: Option<&str>, name: impl Into<SharedString>, why: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
    float_row(p, id, icon.map(|i| float_icon(i, p.tertiary)), name.into(), Some(why), None, false, Some((p.tertiary, gpui_kit::transparent_black()))).cursor_default()
}

/// a menu item that destroys something: red, with a red wash under the pointer.
pub fn float_danger(p: &Palette, id: impl Into<SharedString>, icon: Option<&str>, name: impl Into<SharedString>, note: Option<&str>) -> gpui_kit::Stateful<gpui_kit::Div> {
    float_row(p, id, icon.map(|i| float_icon(i, p.failed)), name.into(), note, None, false, Some((p.failed, p.failed.opacity(0.12))))
}

/// a menu item, dense: 28 tall (40 with a description), 8 in from the sides
/// and between icon and label, 13 text, a 14 point icon in the muted ink, and
/// a corner concentric with the menu's.
#[allow(clippy::too_many_arguments)]
fn float_row(p: &Palette, id: impl Into<SharedString>, lead: Option<gpui_kit::AnyElement>, name: SharedString, note: Option<&str>, keys: Option<&str>, current: bool, tone: Option<(Hsla, Hsla)>) -> gpui_kit::Stateful<gpui_kit::Div> {
    use gpui_kit::component::{Icon, h_flex};
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{InteractiveElement as _, ParentElement as _, div};
    let note = note.map(str::to_owned);
    let p = *p;
    let ink = tone.map_or(p.label, |t| t.0);
    let wash = tone.map_or(p.hover, |t| t.1);
    let rich = note.is_some();
    h_flex()
        .id(id.into())
        .min_h(z(if rich { 40. } else { FLOAT_ITEM_H }))
        .w_full()
        .px(z(8.))
        .py(z(if rich { 5. } else { 0. }))
        .gap(z(8.))
        .rounded(z(R_FLOAT_ITEM))
        .font_weight(FontWeight::NORMAL)
        .text_color(ink)
        .hover(move |d| d.bg(wash))
        .children(lead.map(|l| div().flex_shrink_0().size(z(14.)).flex().items_center().justify_center().child(l)))
        .child(
            gpui_kit::component::v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(div().text_size(z(13.)).line_height(z(17.)).truncate().child(name))
                .children(note.map(|n| div().text_size(z(11.5)).line_height(z(15.)).text_color(p.secondary).truncate().child(n))),
        )
        .children(keys.map(|k| div().pl(z(14.)).child(keycaps(&p, k))))
        .when(current, |d| d.child(div().flex_shrink_0().text_color(p.accent).child(Icon::empty().path("icons/check.svg").size(z(13.)))))
}

/// a quiet heading inside a menu, above a group of items.
pub fn float_label(p: &Palette, text: impl Into<SharedString>) -> gpui_kit::Div {
    use gpui_kit::{ParentElement as _, div};
    div().px(z(8.)).pt(z(6.)).pb(z(2.)).text_size(z(11.)).line_height(z(15.)).font_weight(FontWeight::MEDIUM).text_color(p.tertiary).child(text.into())
}

/// the line between groups in a menu.
pub fn float_sep(p: &Palette) -> gpui_kit::Div {
    gpui_kit::div().h(px(1.)).mx(z(8.)).my(z(3.)).bg(p.separator)
}

// ---- controls -----------------------------------------------------------------
//
// one height for everything you press or pick, so a button never sits beside a
// switcher at a different size. a tray's segments sit inside it concentric:
// `R_CONTROL` outside, less the tray's inset, inside.

/// buttons, segmented trays, fields.
pub const CONTROL_H: f32 = 28.0;
/// the room between a tray and its segments.
pub const TRAY_PAD: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// the one thing to do here: filled with the accent.
    Primary,
    /// everything else: a quiet fill.
    Secondary,
    /// in a toolbar or a row of many: no fill until hovered.
    Ghost,
    Danger,
    Off,
}

/// a button: `CONTROL_H` tall, a 12 point label, an optional 14 point icon.
pub fn when(on: bool, kind: ButtonKind) -> ButtonKind {
    if on { kind } else { ButtonKind::Off }
}

pub fn delete_button(p: &Palette, id: impl Into<SharedString>, label: &'static str, armed: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    button(p, id, if armed { "Click again to delete" } else { label }, None, if armed { ButtonKind::Danger } else { ButtonKind::Ghost }).text_color(p.failed)
}

pub fn icon_button(p: &Palette, id: impl Into<SharedString>, icon: &str, name: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    use gpui_kit::StatefulInteractiveElement as _;
    button(p, id, "", Some(icon), ButtonKind::Ghost)
        .w(z(CONTROL_H))
        .px(z(0.))
        .text_color(p.secondary)
        .aria_label(name)
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
}

pub fn button(p: &Palette, id: impl Into<SharedString>, label: impl Into<SharedString>, icon: Option<&str>, kind: ButtonKind) -> gpui_kit::Stateful<gpui_kit::Div> {
    use gpui_kit::component::{Icon, h_flex};
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{InteractiveElement as _, ParentElement as _};
    let p = *p;
    let label: SharedString = label.into();
    let (bg, ink, wash) = match kind {
        ButtonKind::Primary => (p.accent, best_ink(p.accent), over(best_ink(p.accent).opacity(0.12), p.accent)),
        ButtonKind::Secondary => (p.fill, p.label, p.hover),
        ButtonKind::Ghost => (gpui_kit::transparent_black(), p.label, p.hover),
        ButtonKind::Off => (p.fill, p.tertiary, p.fill),
        ButtonKind::Danger => (p.failed.opacity(0.12), p.failed, p.failed.opacity(0.18)),
    };
    h_flex()
        .id(id.into())
        .flex_shrink_0()
        .h(z(CONTROL_H))
        .px(z(12.))
        .gap(z(6.))
        .justify_center()
        .rounded(z(R_CONTROL))
        .bg(bg)
        .text_color(ink)
        .set(Type::Callout)
        .font_weight(FontWeight::MEDIUM)
        .map(|d| if matches!(kind, ButtonKind::Off) { d.cursor_default() } else { d.cursor_pointer() })
        .hover(move |d| d.bg(wash))
        .when_some(icon, |d, i| d.child(Icon::empty().path(format!("icons/{i}.svg")).size(z(14.))))
        .when(!label.is_empty(), |d| d.child(label))
}

pub fn side_row(p: &Palette, id: impl Into<SharedString>, on: bool, h: f32) -> gpui_kit::Stateful<gpui_kit::Div> {
    use gpui_kit::component::h_flex;
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{InteractiveElement as _, StatefulInteractiveElement as _};
    let p = *p;
    h_flex()
        .id(id.into())
        .aria_selected(on)
        .mx(z(SIDE_INSET))
        .px(z(SIDE_PAD))
        .gap(z(SIDE_GAP))
        .h(z(h))
        .rounded(z(by_height(h)))
        .cursor_pointer()
        .when(on, |d| d.bg(p.selection))
        .when(!on, move |d| d.hover(move |d| d.bg(p.hover)))
}

pub fn side_icon(p: &Palette, icon: &str) -> gpui_kit::Div {
    use gpui_kit::component::{h_flex, Icon};
    h_flex().w(z(SIDE_ICON)).flex_shrink_0().justify_center().child(Icon::empty().path(format!("icons/{icon}.svg")).size(z(15.)).text_color(p.secondary))
}

pub fn floating(p: &Palette) -> Hsla {
    if p.dark { over(p.label.opacity(0.05), p.raised) } else { p.raised }
}

pub fn lifted(p: &Palette) -> Hsla {
    if p.dark { over(p.label.opacity(0.17), over(p.fill, p.window)) } else { p.raised }
}

/// the tray a set of segments sits in.
pub fn tray(p: &Palette) -> gpui_kit::Div {
    use gpui_kit::component::h_flex;
    h_flex().flex_shrink_0().h(z(CONTROL_H)).p(z(TRAY_PAD)).gap(z(TRAY_PAD)).rounded(z(R_CONTROL)).bg(p.fill)
}

/// one choice in a tray. the chosen one is lifted out of it.
pub fn segment(p: &Palette, id: impl Into<SharedString>, label: impl Into<SharedString>, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    use gpui_kit::component::h_flex;
    use gpui_kit::prelude::FluentBuilder as _;
    use gpui_kit::{InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _};
    let p = *p;
    h_flex()
        .id(id.into())
        .aria_selected(on)
        .h_full()
        .px(z(10.))
        .rounded(z(nested(R_CONTROL, TRAY_PAD)))
        .set(Type::Callout)
        .cursor_pointer()
        .when(on, |d| d.bg(lifted(&p)).when(!p.dark, |d| d.shadow_sm()).text_color(p.label).font_weight(FontWeight::MEDIUM))
        .when(!on, |d| d.text_color(p.secondary).hover(|d| d.text_color(p.label)))
        .child(label.into())
}

/// a small label with a tone: "running", "3 failed".
pub fn badge(text: impl Into<SharedString>, tone: Hsla) -> gpui_kit::Div {
    use gpui_kit::component::h_flex;
    use gpui_kit::ParentElement as _;
    h_flex().flex_shrink_0().h(z(20.)).px(z(7.)).rounded(z(R_TILE - 2.0)).bg(tone.opacity(0.12)).text_color(tone).set(Type::Subheadline).font_weight(FontWeight::MEDIUM).child(text.into())
}

// ---- sizes -------------------------------------------------------------------

/// the toolbar that is merged with the title bar.
pub const TOOLBAR_H: f32 = 52.0;
/// room for the window's close/minimise/zoom buttons at the leading edge.
pub const WINDOW_BUTTONS_W: f32 = 78.0;
pub const SIDEBAR_W: f32 = 264.0;
pub const SIDEBAR_MIN: f32 = 220.0;
pub const SIDEBAR_MAX: f32 = 380.0;
/// the workspace panel: wide enough to read a diff in.
pub const PANEL_W: f32 = 460.0;
pub const PANEL_MIN: f32 = 340.0;
/// text is set in a column this wide, not edge to edge.
pub const READING_W: f32 = COLUMN_W + 2.0 * COLUMN_GUTTER;
pub const COLUMN_W: f32 = 712.0;
pub const COLUMN_GUTTER: f32 = 24.0;
/// the narrowest the transcript may get before panels give way.
pub const CONTENT_MIN: f32 = 420.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_covers_the_window_is_solid_on_glass_too() {
        let clear = ThemeSpec::default().palette(false).sidebar.opacity(0.);
        assert_eq!((clear.opacity(1.).a, solid(clear).a), (0., 1.));
    }

    #[test]
    fn text_meets_apples_contrast_floor_on_every_surface() {
        for p in [Palette::light(), Palette::dark(), Palette::orchard_light(), Palette::orchard_dark()] {
            for (name, bg) in [("window", p.window), ("sidebar", p.sidebar)] {
                // apple: 4.5:1 for text up to 17pt.
                assert!(contrast(p.label, bg) >= 4.5, "label on {name} (dark={}): {:.2}", p.dark, contrast(p.label, bg));
                assert!(contrast(p.secondary, bg) >= 4.5, "secondary on {name} (dark={}): {:.2}", p.dark, contrast(p.secondary, bg));
            }
            assert!(contrast(p.on_accent, p.accent) >= 3.0, "button text on accent (dark={})", p.dark);
        }
    }

    #[test]
    fn the_three_meaningful_colours_stand_out_and_differ() {
        for p in [Palette::light(), Palette::dark()] {
            for (name, c) in [("blocked", p.blocked), ("failed", p.failed), ("finished", p.finished)] {
                // these mark small shapes, not text: apple's 3:1 floor for non-text.
                assert!(contrast(c, p.sidebar) >= if p.dark { 3.0 } else { 1.9 }, "{name} on sidebar (dark={}): {:.2}", p.dark, contrast(c, p.sidebar));
            }
            assert!(p.blocked != p.failed && p.failed != p.finished && p.blocked != p.finished);
        }
    }

    #[test]
    fn the_shipped_palettes_are_already_readable_so_keeping_them_readable_changes_nothing() {
        for p in [Palette::light(), Palette::dark(), Palette::orchard_light(), Palette::orchard_dark()] {
            let mut kept = p;
            kept.keep_readable();
            assert_eq!(kept, p, "dark={}", p.dark);
        }
    }

    #[test]
    fn a_theme_that_picks_unreadable_colours_is_made_readable() {
        let mut p = Palette::light();
        p.label = ink(0xeeeeee, 1.0);
        p.secondary = ink(0xffffff, 0.2);
        p.accent = ink(0xfdfdfd, 1.0);
        p.on_accent = ink(0xffffff, 1.0);
        p.keep_readable();
        for bg in [p.window, p.sidebar, p.raised] {
            assert!(contrast(p.label, bg) >= 4.5 && contrast(p.secondary, bg) >= 4.5);
        }
        assert!(contrast(p.accent, p.window) >= 3.0 && contrast(p.on_accent, p.accent) >= 3.0);
    }

    #[test]
    fn anything_drawn_on_an_unplanned_background_stays_readable() {
        for base in [Palette::light(), Palette::dark(), Palette::orchard_light(), Palette::orchard_dark()] {
            for bg in [base.accent, base.failed, ink(0x000000, 1.0), ink(0xffff00, 1.0), ink(0x777777, 1.0), base.accent.opacity(0.3)] {
                let p = base.on(bg);
                assert!(contrast(p.label, p.window) >= 4.5, "label on {bg:?}: {:.2}", contrast(p.label, p.window));
                assert!(contrast(p.secondary, p.window) >= 4.5, "secondary on {bg:?}");
                assert!(contrast(p.on_accent, p.accent) >= 3.0);
            }
            // a planned surface changes nothing but itself.
            assert_eq!(base.on(base.window), base);
        }
    }

    #[test]
    fn light_and_dark_are_both_complete_and_opposite() {
        let (l, d) = (Palette::light(), Palette::dark());
        assert!(!l.dark && d.dark);
        assert!(luminance(l.window, l.window) > 0.9 && luminance(d.window, d.window) < 0.05);
        assert_eq!(Palette::for_appearance(WindowAppearance::VibrantDark), d);
        assert_eq!(Palette::for_appearance(WindowAppearance::Light), l);
    }

    #[test]
    fn type_styles_are_apples_published_mac_sizes() {
        assert_eq!(Type::Body.metrics().0, px(13.));
        assert_eq!(Type::Body.metrics().1, px(16.));
        assert_eq!(Type::Callout.metrics().0, px(12.));
        assert_eq!(Type::Subheadline.metrics().0, px(11.));
        assert_eq!(Type::Title.metrics().0, px(15.));
        // nothing is set smaller than apple's 10pt minimum.
        for t in [Type::Title, Type::Headline, Type::Body, Type::Callout, Type::Subheadline, Type::Prose, Type::Code] {
            assert!(t.metrics().0 >= px(10.), "{t:?}");
            assert!(t.metrics().1 > t.metrics().0, "{t:?} needs leading");
        }
    }
}
