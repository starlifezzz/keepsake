//! Retro plum/rose theme: palette, egui visuals/style and shared frames/buttons.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Vec2};

/// Deepest background (window).
pub const BG: Color32 = Color32::from_rgb(0x17, 0x10, 0x18);
/// Top bar, side bars and status bar.
pub const PANEL: Color32 = Color32::from_rgb(0x22, 0x18, 0x25);
/// Card background (backups, manual games).
pub const CARD: Color32 = Color32::from_rgb(0x2c, 0x20, 0x33);
/// Idle control (button) background.
pub const CONTROL: Color32 = Color32::from_rgb(0x3b, 0x2c, 0x45);
/// Hovered control background.
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(0x4e, 0x3a, 0x5c);
/// Active/pressed control background.
pub const CONTROL_ACTIVE: Color32 = Color32::from_rgb(0x64, 0x4b, 0x76);
/// Borders and separators.
pub const BORDER: Color32 = Color32::from_rgb(0x5a, 0x46, 0x68);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xe9, 0xdd, 0xe6);
/// Secondary/weak text.
pub const MUTED: Color32 = Color32::from_rgb(0xa3, 0x93, 0xad);
/// Cream keycap accent (primary buttons, titles).
pub const CREAM: Color32 = Color32::from_rgb(0xe8, 0xdc, 0xcb);
/// Ink text on cream/rose fills.
pub const INK: Color32 = Color32::from_rgb(0x2b, 0x20, 0x30);
/// Rose accent (selection, danger fill).
pub const ROSE: Color32 = Color32::from_rgb(0xd2, 0x56, 0x7f);
/// Bright rose (selection stroke, links).
pub const ROSE_BRIGHT: Color32 = Color32::from_rgb(0xef, 0x7a, 0x9d);
/// Error text.
pub const ERROR: Color32 = Color32::from_rgb(0xff, 0x4f, 0x6d);
/// Warning text.
pub const WARN: Color32 = Color32::from_rgb(0xe6, 0xc0, 0x7a);
/// Text input background.
pub const INPUT_BG: Color32 = Color32::from_rgb(0x1c, 0x13, 0x1f);
/// Terminal screen background (settings tab).
pub const SCREEN: Color32 = Color32::from_rgb(0x12, 0x0c, 0x14);
/// CRT phosphor blue-violet (terminal prompts and paths).
pub const CRT: Color32 = Color32::from_rgb(0x9a, 0x8f, 0xe0);

const RADIUS: u8 = 4;
const CARD_RADIUS: u8 = 6;
const WINDOW_RADIUS: u8 = 8;

/// Installs the retro dark theme (palette, spacing and monospace typography).
pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let visuals = retro_visuals();
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.window_margin = Margin::same(14);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.indent = 14.0;
        style.spacing.interact_size.y = 26.0;
        style.text_styles.insert(egui::TextStyle::Heading, font(22.0));
        style.text_styles.insert(egui::TextStyle::Body, font(14.0));
        style.text_styles.insert(egui::TextStyle::Button, font(14.0));
        style.text_styles.insert(egui::TextStyle::Small, font(12.0));
        style.text_styles.insert(egui::TextStyle::Monospace, font(13.0));
    });
}

fn font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Monospace)
}

/// Seconds since startup, used to drive the theme animations.
pub fn time(ctx: &egui::Context) -> f32 {
    ctx.input(|input| input.time) as f32
}

fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(mix(from.r(), to.r()), mix(from.g(), to.g()), mix(from.b(), to.b()))
}

/// Smooth sine blend between two palette colors.
fn wave_color(a: Color32, b: Color32, t: f32, phase: f32) -> Color32 {
    let s = 0.5 - 0.5 * (t * 1.2 + phase).cos();
    lerp_color(a, b, s)
}

/// Cream <-> bright-rose shimmer for titles and headings.
pub fn pulse_cream_rose(t: f32, phase: f32) -> Color32 {
    wave_color(CREAM, ROSE_BRIGHT, t, phase)
}

/// Bright-rose <-> CRT-violet shimmer for prompts and accents.
pub fn pulse_rose_crt(t: f32, phase: f32) -> Color32 {
    wave_color(ROSE_BRIGHT, CRT, t, phase)
}

fn retro_visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::dark();
    visuals.dark_mode = true;
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = CornerRadius::same(WINDOW_RADIUS);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = PANEL;
    visuals.table.stripe_fill = Some(CARD);
    visuals.selection = egui::style::Selection { bg_fill: ROSE, stroke: Stroke::new(1.0, ROSE_BRIGHT) };
    visuals.hyperlink_color = ROSE_BRIGHT;
    visuals.error_fg_color = ERROR;
    visuals.warn_fg_color = WARN;

    let radius = CornerRadius::same(RADIUS);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = CARD;
    widgets.noninteractive.weak_bg_fill = CARD;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.noninteractive.corner_radius = radius;
    widgets.noninteractive.expansion = 0.0;

    widgets.inactive.bg_fill = CONTROL;
    widgets.inactive.weak_bg_fill = CONTROL;
    widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.inactive.corner_radius = radius;
    widgets.inactive.expansion = 0.0;

    widgets.hovered.bg_fill = CONTROL_HOVER;
    widgets.hovered.weak_bg_fill = CONTROL_HOVER;
    widgets.hovered.bg_stroke = Stroke::new(1.0, ROSE);
    widgets.hovered.fg_stroke = Stroke::new(1.0, CREAM);
    widgets.hovered.corner_radius = radius;
    widgets.hovered.expansion = 1.0;

    widgets.active.bg_fill = CONTROL_ACTIVE;
    widgets.active.weak_bg_fill = CONTROL_ACTIVE;
    widgets.active.bg_stroke = Stroke::new(1.0, ROSE_BRIGHT);
    widgets.active.fg_stroke = Stroke::new(1.0, CREAM);
    widgets.active.corner_radius = radius;
    widgets.active.expansion = 0.0;

    widgets.open.bg_fill = CONTROL_HOVER;
    widgets.open.weak_bg_fill = CONTROL_HOVER;
    widgets.open.bg_stroke = Stroke::new(1.0, BORDER);
    widgets.open.fg_stroke = Stroke::new(1.0, TEXT);
    widgets.open.corner_radius = radius;
    widgets.open.expansion = 0.0;

    visuals
}

/// Frame for the top and status bars.
pub fn bar_frame() -> egui::Frame {
    egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(12, 8))
}

/// Frame for the left games sidebar.
pub fn side_frame() -> egui::Frame {
    egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(10, 10))
}

/// Rounded card used for backups and manual game entries.
pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(12))
        .outer_margin(Margin::same(4))
}

/// Cream primary-action button with a slowly shimmering fill and border.
pub fn primary_button(ui: &egui::Ui, text: impl Into<String>) -> egui::Button<'static> {
    let t = time(ui.ctx());
    let fill = wave_color(CREAM, Color32::from_rgb(0xf3, 0xc9, 0xcf), t, 0.0);
    let stroke = pulse_rose_crt(t, 0.8);
    egui::Button::new(egui::RichText::new(text).color(INK).strong())
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(RADIUS))
}

/// Rose destructive-action button.
pub fn danger_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text).color(CREAM).strong())
        .fill(ROSE)
        .stroke(Stroke::new(1.0, ROSE_BRIGHT))
        .corner_radius(CornerRadius::same(RADIUS))
}

/// Terminal-style screen panel used by the settings tab (border shimmers slowly).
pub fn terminal_frame(ctx: &egui::Context) -> egui::Frame {
    let stroke = wave_color(BORDER, ROSE, time(ctx), 0.0);
    egui::Frame::new()
        .fill(SCREEN)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(14))
        .outer_margin(Margin::same(6))
}

/// Terminal section header (`> title` with an animated glow running along the rule).
pub fn section(ui: &mut egui::Ui, title: &str) {
    let t = time(ui.ctx());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(">").color(pulse_rose_crt(t, 0.0)).strong().size(16.0));
        ui.label(egui::RichText::new(title).color(pulse_cream_rose(t, 0.0)).strong().size(16.0));
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 2.0), egui::Sense::hover());
    let painter = ui.painter();
    let base = egui::Rect::from_min_size(rect.left_top(), egui::vec2(rect.width(), 1.0));
    painter.rect_filled(base, CornerRadius::same(0), BORDER);
    let sweep = (t * 0.18).rem_euclid(1.0);
    let center = rect.left() + rect.width() * sweep;
    for (width, alpha) in [(90.0, 40u8), (46.0, 90), (16.0, 170)] {
        let left = (center - width / 2.0).max(rect.left());
        let right = (center + width / 2.0).min(rect.right());
        if right > left {
            let glow = egui::Rect::from_min_max(egui::pos2(left, rect.top()), egui::pos2(right, rect.top() + 2.0));
            painter.rect_filled(glow, CornerRadius::same(0), Color32::from_rgba_unmultiplied(0xef, 0x7a, 0x9d, alpha));
        }
    }
}

/// Muted field label used inside terminal panels.
pub fn field_label(text: &str) -> egui::RichText {
    egui::RichText::new(text).color(MUTED)
}

/// CRT-colored monospace text for paths and values.
pub fn path_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(CRT).monospace()
}

/// Paints CRT scanlines and a soft vignette over the whole window.
pub fn crt_overlay(ctx: &egui::Context) {
    let rect = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("crt_overlay")));

    // Horizontal scanlines, one thin dark row every 3 points.
    let scan = Color32::from_rgba_unmultiplied(0, 0, 0, 30);
    let period = 3.0;
    let mut y = rect.top();
    while y < rect.bottom() {
        let bottom = (y + 1.0).min(rect.bottom());
        let line = egui::Rect::from_min_max(egui::pos2(rect.left(), y), egui::pos2(rect.right(), bottom));
        painter.rect_filled(line, CornerRadius::same(0), scan);
        y += period;
    }

    // Soft vignette built from nested inner strokes (darker toward the edges).
    for (width, alpha) in [(64.0, 8u8), (40.0, 12), (24.0, 18), (10.0, 30)] {
        painter.rect_stroke(
            rect,
            CornerRadius::same(0),
            Stroke::new(width, Color32::from_rgba_unmultiplied(4, 2, 8, alpha)),
            egui::StrokeKind::Inside,
        );
    }

    // Faint phosphor glow along the top edge of the screen.
    let glow = Color32::from_rgba_unmultiplied(0xef, 0x7a, 0x9d, 14);
    let top_line = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + 2.0));
    painter.rect_filled(top_line, CornerRadius::same(0), glow);

    // Keep the shimmer animations running (~30 fps).
    ctx.request_repaint_after(std::time::Duration::from_millis(33));
}

/// Cream heading text used for the app title and selected game title.
pub fn title(ctx: &egui::Context, text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(pulse_cream_rose(time(ctx), 1.2)).strong().size(22.0)
}

/// Window title text in the top bar, shimmering between cream and bright rose.
pub fn app_title(ctx: &egui::Context, text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(pulse_cream_rose(time(ctx), 0.0)).strong().size(18.0)
}
