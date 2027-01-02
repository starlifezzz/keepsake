pub mod boot;
pub mod dialogs;
pub mod games;
pub mod settings;
pub mod strings;
pub mod theme;

use eframe::egui;

use crate::app::{KeepsakeApp, StatusKind, Tab};

impl KeepsakeApp {
    pub fn render_banners(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.settings_error.is_none() && self.manual_error.is_none() {
            return;
        }
        let mut reload = false;
        egui::Panel::top("error_banners").frame(theme::bar_frame()).show(ui, |ui| {
            ui.add_space(4.0);
            let color = ui.visuals().error_fg_color;
            if let Some(error) = &self.settings_error {
                ui.colored_label(color, format!("{}：{error}", strings::SETTINGS_FILE_ERROR));
            }
            if let Some(error) = &self.manual_error {
                ui.colored_label(color, format!("{}：{error}", strings::GAMES_FILE_ERROR));
            }
            if ui.button(strings::RELOAD_FILES).clicked() {
                reload = true;
            }
            ui.add_space(4.0);
        });
        if reload {
            self.spawn_settings_reload(ctx, true);
            self.spawn_manual_list(ctx);
            self.spawn_games(ctx);
        }
    }

    pub fn render_top_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar").frame(theme::bar_frame()).show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(theme::app_title(ui.ctx(), strings::WINDOW_TITLE));
                ui.separator();
                if ui.selectable_label(self.tab == Tab::Games, strings::TAB_GAMES).clicked() {
                    self.tab = Tab::Games;
                }
                if ui.selectable_label(self.tab == Tab::Settings, strings::TAB_SETTINGS).clicked() {
                    self.tab = Tab::Settings;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let manifest_text = if self.manifest_refreshing {
                        strings::MANIFEST_REFRESHING
                    } else if self.manifest_status.cached {
                        strings::MANIFEST_CACHED
                    } else {
                        strings::MANIFEST_MISSING
                    };
                    ui.label(manifest_text);
                    if let Some(busy) = self.busy {
                        ui.label(busy);
                        ui.spinner();
                    }
                });
            });
            ui.add_space(2.0);
        });
    }

    pub fn render_status(&mut self, ui: &mut egui::Ui) {
        let Some(status) = self.status.clone() else { return };
        let mut dismiss = false;
        egui::Panel::bottom("status_bar").frame(theme::bar_frame()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let color = match status.kind {
                    StatusKind::Info => ui.visuals().text_color(),
                    StatusKind::Error => ui.visuals().error_fg_color,
                };
                ui.colored_label(color, status.text.as_str());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(strings::DIALOG_CLOSE).clicked() {
                        dismiss = true;
                    }
                });
            });
        });
        if dismiss {
            self.status = None;
        }
    }
}
