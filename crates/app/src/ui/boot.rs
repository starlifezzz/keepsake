//! CRT boot screen shown for a moment when the app starts.

use std::time::Duration;

use eframe::egui::{self, Align2, Color32, FontId, Rect, Stroke};

use crate::ui::{strings, theme};

/// How long the boot screen stays before the main UI appears.
pub const BOOT_DURATION: f32 = 2.2;
/// The boot screen can be skipped after this much time.
pub const SKIP_MIN_ELAPSED: f32 = 0.2;

const POWER_ON_END: f32 = 0.32;
const CONTENT_START: f32 = 0.20;
const CONTENT_END: f32 = 0.45;
const LINES_START: f32 = 0.35;
const LINES_END: f32 = 1.55;
const WARNING_CLEAR: f32 = 1.50;
const FADE_START: f32 = 1.85;

const BOOT_SCREEN: Color32 = Color32::from_rgb(0x35, 0x22, 0x49);
const BEZEL: Color32 = Color32::from_rgb(0x22, 0x14, 0x2a);
const POWER_RED: Color32 = Color32::from_rgb(0xff, 0x4f, 0x6d);

/// Terminal lines printed while the CRT warms up.
pub const BOOT_LINES: [&str; 4] =
    ["> mount vault ....... OK", "> scan libraries .... OK", "> sync manifest ..... OK", "> learn save paths .. OK"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningPhase {
    Active,
    Cleared,
}

/// Everything the boot renderer derives from elapsed time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BootFrame {
    pub elapsed: f32,
    /// 0..1 CRT power-on vertical expansion.
    pub power: f32,
    /// 0..1 screen content fade in.
    pub content: f32,
    /// Number of [`BOOT_LINES`] printed so far.
    pub lines: usize,
    pub warning: WarningPhase,
    /// 0..1 loading bar.
    pub progress: f32,
    /// 0..1 fade back to the app background.
    pub fade: f32,
    pub finished: bool,
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t) * (1.0 - t)
}

/// Pure timing function of the boot screen.
pub fn frame_at(elapsed: f32, skip: bool) -> BootFrame {
    let elapsed = elapsed.max(0.0);
    let power = ease_out(elapsed / POWER_ON_END);
    let content = ((elapsed - CONTENT_START) / (CONTENT_END - CONTENT_START)).clamp(0.0, 1.0);
    let line_span = (elapsed - LINES_START).max(0.0) / (LINES_END - LINES_START);
    let lines = ((line_span.clamp(0.0, 1.0) * BOOT_LINES.len() as f32) as usize).min(BOOT_LINES.len());
    let warning = if elapsed < WARNING_CLEAR { WarningPhase::Active } else { WarningPhase::Cleared };
    let progress = ease_out(elapsed / LINES_END);
    let fade = ((elapsed - FADE_START) / (BOOT_DURATION - FADE_START)).clamp(0.0, 1.0);
    let finished = elapsed >= BOOT_DURATION || (skip && elapsed >= SKIP_MIN_ELAPSED);
    BootFrame { elapsed, power, content, lines, warning, progress, fade, finished }
}

fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn text(painter: &egui::Painter, pos: egui::Pos2, anchor: Align2, content: &str, size: f32, color: Color32) {
    let _ = painter.text(pos, anchor, content, FontId::new(size, egui::FontFamily::Monospace), color);
}

/// Paints the boot screen. Returns `true` once the app UI should be shown.
pub fn render(ui: &mut egui::Ui, ctx: &egui::Context, elapsed: f32, skip: bool) -> bool {
    let frame = frame_at(elapsed, skip);
    if frame.finished {
        return true;
    }

    egui::CentralPanel::default().show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(rect, egui::CornerRadius::same(0), theme::BG);

        let scale = (rect.width() / 760.0).clamp(0.85, 1.8);
        // The monitor body fills the window; only a thin bezel borders the tube.
        let bezel = rect.shrink(4.0);
        painter.rect_filled(bezel, egui::CornerRadius::same(16), BEZEL);
        painter.rect_stroke(bezel, egui::CornerRadius::same(16), Stroke::new(1.5, theme::BORDER), egui::StrokeKind::Inside);

        let side = 18.0 * scale;
        let top_margin = 16.0 * scale;
        let bottom_margin = 38.0 * scale;
        let screen_full = Rect::from_min_max(
            egui::pos2(bezel.left() + side, bezel.top() + top_margin),
            egui::pos2(bezel.right() - side, bezel.bottom() - bottom_margin),
        );
        let power = frame.power.max(0.02);
        let screen = Rect::from_center_size(screen_full.center(), egui::vec2(screen_full.width(), (screen_full.height() * power).max(2.0)));
        painter.rect_filled(screen, egui::CornerRadius::same(6), Color32::from_rgb(0x14, 0x0d, 0x1c));
        painter.rect_filled(screen, egui::CornerRadius::same(6), with_alpha(BOOT_SCREEN, 0.35 + 0.65 * frame.content));

        let alpha = frame.content;
        if alpha > 0.01 {
            let t = frame.elapsed;
            let left = screen.left() + 20.0 * scale;
            let right = screen.right() - 20.0 * scale;
            let top = screen.top() + 16.0 * scale;
            let bottom = screen.bottom() - 14.0 * scale;

            // Soft phosphor bloom in the middle of the tube.
            for (radius, glow) in [(0.40, 0.05), (0.30, 0.05), (0.20, 0.06)] {
                painter.circle_filled(screen.center(), screen.width() * radius, with_alpha(theme::ROSE_BRIGHT, glow * alpha));
            }

            text(painter, egui::pos2(left, top), Align2::LEFT_TOP, "AIRLOCK [OK]", 15.0 * scale, with_alpha(theme::CREAM, alpha));
            text(
                painter,
                egui::pos2(left, top + 21.0 * scale),
                Align2::LEFT_TOP,
                "PURGE <-",
                12.0 * scale,
                with_alpha(theme::ROSE_BRIGHT, alpha),
            );
            text(painter, egui::pos2(right, top), Align2::RIGHT_TOP, "SYNC V1.4", 15.0 * scale, with_alpha(theme::CREAM, alpha));

            // Centre status box: warning first, then all clear.
            let warn_center = egui::pos2(screen.center().x, screen.top() + screen.height() * 0.42);
            let box_w = (screen.width() * 0.44).clamp(260.0, 620.0);
            let box_h = (screen.height() * 0.28).clamp(70.0, 200.0);
            let warn_rect = Rect::from_center_size(warn_center, egui::vec2(box_w, box_h));
            let pulse = 0.65 + 0.35 * (t * 6.0).sin().abs();
            match frame.warning {
                WarningPhase::Active => {
                    painter.rect_filled(warn_rect, egui::CornerRadius::same(4), with_alpha(theme::ROSE, 0.22 * alpha * pulse));
                    painter.rect_stroke(
                        warn_rect,
                        egui::CornerRadius::same(4),
                        Stroke::new(1.5, with_alpha(theme::ROSE_BRIGHT, alpha * pulse)),
                        egui::StrokeKind::Inside,
                    );
                    text(
                        painter,
                        warn_center - egui::vec2(0.0, box_h * 0.28),
                        Align2::CENTER_CENTER,
                        "WARNING !",
                        18.0 * scale,
                        with_alpha(theme::CREAM, alpha * pulse),
                    );
                    text(painter, warn_center, Align2::CENTER_CENTER, "UPLINK COMPROMISED", 12.0 * scale, with_alpha(theme::CREAM, alpha));
                    text(
                        painter,
                        warn_center + egui::vec2(0.0, box_h * 0.26),
                        Align2::CENTER_CENTER,
                        "CHECK MEMORY",
                        12.0 * scale,
                        with_alpha(theme::ROSE_BRIGHT, alpha),
                    );
                }
                WarningPhase::Cleared => {
                    painter.rect_filled(warn_rect, egui::CornerRadius::same(4), with_alpha(theme::CRT, 0.16 * alpha));
                    painter.rect_stroke(
                        warn_rect,
                        egui::CornerRadius::same(4),
                        Stroke::new(1.5, with_alpha(theme::CREAM, alpha * 0.7)),
                        egui::StrokeKind::Inside,
                    );
                    text(
                        painter,
                        warn_center - egui::vec2(0.0, box_h * 0.18),
                        Align2::CENTER_CENTER,
                        "UPLINK SECURE",
                        16.0 * scale,
                        with_alpha(theme::CREAM, alpha),
                    );
                    text(
                        painter,
                        warn_center + egui::vec2(0.0, box_h * 0.22),
                        Align2::CENTER_CENTER,
                        "VAULT READY",
                        12.0 * scale,
                        with_alpha(theme::CRT, alpha),
                    );
                }
            }

            let lines_top = screen.top() + screen.height() * 0.64;
            for (index, line) in BOOT_LINES.iter().enumerate() {
                if index >= frame.lines {
                    break;
                }
                let y = lines_top + index as f32 * 17.0 * scale;
                if y > screen.bottom() - 56.0 * scale {
                    break;
                }
                let color = if index + 1 == BOOT_LINES.len() { theme::CREAM } else { theme::CRT };
                text(painter, egui::pos2(left, y), Align2::LEFT_TOP, line, 12.0 * scale, with_alpha(color, alpha));
            }

            // Loading bar above the bottom prompt.
            let bar =
                Rect::from_min_max(egui::pos2(left, screen.bottom() - 34.0 * scale), egui::pos2(right, screen.bottom() - 30.0 * scale));
            painter.rect_filled(bar, egui::CornerRadius::same(2), with_alpha(theme::BORDER, 0.6 * alpha));
            if frame.progress > 0.0 {
                let fill = Rect::from_min_max(bar.min, egui::pos2(bar.left() + bar.width() * frame.progress, bar.max.y));
                painter.rect_filled(fill, egui::CornerRadius::same(2), with_alpha(theme::ROSE_BRIGHT, alpha));
            }

            let cursor_on = (t * 2.0).fract() < 0.5;
            let prompt = if frame.lines >= BOOT_LINES.len() {
                "S:\\>_ Uplink established".to_string()
            } else if cursor_on {
                "S:\\>_".to_string()
            } else {
                "S:\\> ".to_string()
            };
            text(painter, egui::pos2(left, bottom), Align2::LEFT_BOTTOM, &prompt, 12.0 * scale, with_alpha(theme::ROSE_BRIGHT, alpha));
            let sys = if frame.progress >= 1.0 { "SYS READY" } else { "SYS INIT" };
            text(
                painter,
                egui::pos2(right, bottom),
                Align2::RIGHT_BOTTOM,
                sys,
                12.0 * scale,
                with_alpha(theme::CREAM, alpha * (0.65 + 0.35 * (t * 4.0).sin().abs())),
            );

            // CRT scanlines over the tube content.
            let scan = with_alpha(Color32::BLACK, 0.22 * alpha);
            let mut y = screen.top() + 1.0;
            while y < screen.bottom() {
                let scan_bottom = (y + 1.0).min(screen.bottom());
                painter.rect_filled(
                    Rect::from_min_max(egui::pos2(screen.left(), y), egui::pos2(screen.right(), scan_bottom)),
                    egui::CornerRadius::same(0),
                    scan,
                );
                y += 3.0;
            }
        }

        // Screen rim glow.
        painter.rect_stroke(
            screen,
            egui::CornerRadius::same(6),
            Stroke::new(2.0, with_alpha(theme::ROSE_BRIGHT, 0.35 + 0.35 * frame.content)),
            egui::StrokeKind::Inside,
        );

        // Bezel label, skip hint and power LED in the bottom strip.
        let strip_y = bezel.bottom() - bottom_margin * 0.5;
        text(painter, egui::pos2(bezel.left() + side, strip_y), Align2::LEFT_CENTER, "KEEPSAKE CRT-88", 11.0 * scale, theme::MUTED);
        let led = egui::pos2(bezel.right() - side - 6.0, strip_y);
        let led_pulse = 0.55 + 0.45 * (frame.elapsed * 5.0).sin().abs();
        let led_radius = (4.5 * scale).min(8.0);
        painter.circle_filled(led, led_radius * 2.2, with_alpha(POWER_RED, 0.25 * led_pulse));
        painter.circle_filled(led, led_radius, with_alpha(POWER_RED, led_pulse));
        if frame.content > 0.01 {
            text(
                painter,
                egui::pos2(bezel.center().x, strip_y),
                Align2::CENTER_CENTER,
                strings::BOOT_SKIP_HINT,
                12.0 * scale,
                with_alpha(theme::MUTED, frame.content * (1.0 - frame.fade)),
            );
        }

        if frame.fade > 0.001 {
            painter.rect_filled(rect, egui::CornerRadius::same(0), with_alpha(theme::BG, frame.fade));
        }
    });
    theme::crt_overlay(ctx);
    ctx.request_repaint_after(Duration::from_millis(16));
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_starts_empty_and_ends_finished() {
        let start = frame_at(0.0, false);
        assert_eq!(start.power, 0.0);
        assert_eq!(start.content, 0.0);
        assert_eq!(start.lines, 0);
        assert_eq!(start.progress, 0.0);
        assert_eq!(start.fade, 0.0);
        assert!(!start.finished);

        let end = frame_at(BOOT_DURATION, false);
        assert_eq!(end.power, 1.0);
        assert_eq!(end.content, 1.0);
        assert_eq!(end.lines, BOOT_LINES.len());
        assert_eq!(end.warning, WarningPhase::Cleared);
        assert_eq!(end.progress, 1.0);
        assert_eq!(end.fade, 1.0);
        assert!(end.finished);
    }

    #[test]
    fn lines_and_progress_only_move_forward() {
        let mut previous_lines = 0;
        let mut previous_progress = 0.0_f32;
        for step in 0..=44u32 {
            let frame = frame_at(step as f32 * 0.05, false);
            assert!(frame.lines >= previous_lines);
            assert!(frame.progress >= previous_progress);
            previous_lines = frame.lines;
            previous_progress = frame.progress;
        }
        assert_eq!(previous_lines, BOOT_LINES.len());
        assert!(previous_progress > 0.99);
    }

    #[test]
    fn warning_clears_before_the_screen_fades() {
        assert_eq!(frame_at(WARNING_CLEAR - 0.01, false).warning, WarningPhase::Active);
        assert_eq!(frame_at(WARNING_CLEAR, false).warning, WarningPhase::Cleared);
        assert_eq!(frame_at(FADE_START - 0.01, false).fade, 0.0);
        assert!(frame_at(FADE_START + 0.1, false).fade > 0.0);
    }

    #[test]
    fn skip_only_works_after_the_minimum_delay() {
        assert!(!frame_at(0.0, true).finished);
        assert!(!frame_at(SKIP_MIN_ELAPSED - 0.01, true).finished);
        assert!(frame_at(SKIP_MIN_ELAPSED, true).finished);
        assert!(!frame_at(SKIP_MIN_ELAPSED, false).finished);
    }

    #[test]
    fn negative_elapsed_is_treated_as_zero() {
        let frame = frame_at(-1.0, false);
        assert_eq!(frame.elapsed, 0.0);
        assert_eq!(frame.lines, 0);
        assert!(!frame.finished);
    }
}
