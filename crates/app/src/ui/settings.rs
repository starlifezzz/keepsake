//! The "设置" tab: data folder, backup options, manifest and manual games.

use eframe::egui;
use keepsake_host::detail;
use keepsake_host::library::ManualGame;
use keepsake_host::settings as host_settings;
use keepsake_saves::resolver::manifest::MANIFEST_URL;

use crate::app::{KeepsakeApp, ManualForm, StatusKind};
use crate::format;
use crate::ui::strings;

enum SettingsAction {
    Save,
    RefreshManifest,
    AddRestorePath,
    RemoveRestorePath(usize),
    AddManual,
    EditManual(ManualGame),
    DeleteManual(ManualGame),
}

impl KeepsakeApp {
    pub fn render_settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy.is_some();
        let settings_locked = self.settings_error.is_some();
        let mut action: Option<SettingsAction> = None;
        let data_root = self.host.env().data_root.clone();
        let settings_path = host_settings::settings_path(self.host.env());
        let games_path = keepsake_host::library::games_path(self.host.env());
        let effective_path = detail::backup_root_path(self.host.as_ref()).display().to_string();

        egui::ScrollArea::vertical().id_salt("settings_scroll").auto_shrink([false, false]).show(ui, |ui| {
            // Data folder (read-only).
            ui.heading(strings::SETTINGS_DATA_DIR);
            egui::Grid::new("settings_paths_grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for (label, path) in
                    [(strings::SETTINGS_DATA_DIR, &data_root), ("settings.json", &settings_path), ("games.json", &games_path)]
                {
                    ui.label(label);
                    ui.horizontal(|ui| {
                        let text = path.display().to_string();
                        ui.monospace(text.as_str());
                        if ui.small_button(strings::COPY).clicked() {
                            ctx.copy_text(text);
                        }
                    });
                    ui.end_row();
                }
            });

            ui.separator();
            ui.heading(strings::SETTINGS_GROUP_BACKUP);
            ui.add_enabled_ui(!settings_locked, |ui| {
                ui.label(strings::SETTINGS_BACKUP_PATH);
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings_form.backup_path)
                        .hint_text(strings::SETTINGS_BACKUP_DEFAULT_HINT)
                        .desired_width(420.0),
                );
                ui.horizontal(|ui| {
                    ui.label(format!("{}：", strings::SETTINGS_BACKUP_PATH_EFFECTIVE));
                    ui.monospace(effective_path.as_str());
                    if ui.small_button(strings::COPY).clicked() {
                        ctx.copy_text(effective_path.clone());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(strings::SETTINGS_MODE);
                    ui.radio_value(&mut self.settings_form.mode_off, false, strings::SETTINGS_MODE_MANUAL);
                    ui.radio_value(&mut self.settings_form.mode_off, true, strings::SETTINGS_MODE_OFF);
                });
                ui.horizontal(|ui| {
                    ui.label(strings::SETTINGS_KEEP_BACKUPS);
                    ui.add(egui::TextEdit::singleline(&mut self.settings_form.keep_backups).desired_width(80.0));
                });
                ui.horizontal(|ui| {
                    ui.label(strings::SETTINGS_MAX_MB);
                    ui.add(egui::TextEdit::singleline(&mut self.settings_form.max_mb).desired_width(80.0));
                });
                ui.checkbox(&mut self.settings_form.compress_backups, strings::SETTINGS_COMPRESS);

                ui.label(strings::SETTINGS_RESTORE_PATHS);
                ui.weak(strings::SETTINGS_RESTORE_PATHS_HINT);
                let mut remove: Option<usize> = None;
                for (index, path) in self.settings_form.restore_paths.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(path).desired_width(420.0));
                        if ui.small_button(strings::CUSTOM_PATHS_REMOVE).clicked() {
                            remove = Some(index);
                        }
                    });
                }
                if let Some(index) = remove {
                    action = Some(SettingsAction::RemoveRestorePath(index));
                }
                if self.settings_form.restore_paths.is_empty() {
                    ui.weak(strings::SETTINGS_RESTORE_PATHS_EMPTY);
                }
                if ui.button(strings::SETTINGS_RESTORE_PATHS_ADD).clicked() {
                    action = Some(SettingsAction::AddRestorePath);
                }

                ui.add_space(4.0);
                let can_save = !busy && !settings_locked;
                if ui.add_enabled(can_save, egui::Button::new(strings::SETTINGS_SAVE)).clicked() {
                    action = Some(SettingsAction::Save);
                }
            });
            if settings_locked {
                ui.colored_label(ui.visuals().error_fg_color, strings::SETTINGS_FILE_INVALID);
            }

            ui.separator();
            ui.heading(strings::SETTINGS_GROUP_MANIFEST);
            let status = self.manifest_status.clone();
            egui::Grid::new("manifest_grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                ui.label(strings::MANIFEST_GROUP_URL);
                ui.horizontal(|ui| {
                    ui.monospace(MANIFEST_URL);
                    if ui.small_button(strings::COPY).clicked() {
                        ctx.copy_text(MANIFEST_URL.to_string());
                    }
                });
                ui.end_row();
                ui.label(strings::MANIFEST_GROUP_STATUS);
                ui.label(if status.cached { strings::MANIFEST_CACHED } else { strings::MANIFEST_MISSING });
                ui.end_row();
                ui.label(strings::MANIFEST_GROUP_FETCHED);
                match &status.fetched_at {
                    Some(time) => ui.label(format::format_time(&time.to_rfc3339())),
                    None => ui.label(strings::MANIFEST_GROUP_NEVER),
                };
                ui.end_row();
            });
            let can_refresh = !self.manifest_refreshing;
            let refresh_label = if self.manifest_refreshing { strings::MANIFEST_REFRESHING } else { strings::MANIFEST_REFRESH_NOW };
            if ui.add_enabled(can_refresh, egui::Button::new(refresh_label)).clicked() {
                action = Some(SettingsAction::RefreshManifest);
            }
            if let Some(message) = &self.manifest_message {
                let color = match message.kind {
                    StatusKind::Info => ui.visuals().text_color(),
                    StatusKind::Error => ui.visuals().error_fg_color,
                };
                ui.colored_label(color, message.text.as_str());
            }

            ui.separator();
            ui.heading(strings::SETTINGS_GROUP_MANUAL);
            if self.manual_error.is_some() {
                ui.colored_label(ui.visuals().error_fg_color, strings::GAMES_FILE_ERROR);
            }
            if self.manual_games.is_empty() {
                ui.weak(strings::MANUAL_EMPTY);
            }
            for game in self.manual_games.clone() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(game.title.as_str());
                        ui.weak(game.app_name.as_str());
                        ui.label(format::platform_label(game.platform.as_deref()));
                        if let Some(install) = &game.install_path {
                            ui.label(install.as_str());
                        }
                        if let Some(prefix) = &game.wine_prefix {
                            ui.label(format!("{}：{prefix}", strings::ROOTS_PREFIX));
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new(strings::MANUAL_EDIT)).clicked() {
                            action = Some(SettingsAction::EditManual(game.clone()));
                        }
                        if ui.add_enabled(!busy, egui::Button::new(strings::MANUAL_DELETE)).clicked() {
                            action = Some(SettingsAction::DeleteManual(game.clone()));
                        }
                    });
                });
            }
            if ui.add_enabled(!busy, egui::Button::new(strings::MANUAL_ADD)).clicked() {
                action = Some(SettingsAction::AddManual);
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::RELOAD_FILES).clicked() {
                    self.spawn_settings_reload(ctx, true);
                    self.spawn_manual_list(ctx);
                    self.spawn_games(ctx);
                }
            });
        });

        match action {
            Some(SettingsAction::Save) => self.start_save_settings(ctx),
            Some(SettingsAction::RefreshManifest) => self.spawn_manifest_refresh(ctx, true),
            Some(SettingsAction::AddRestorePath) => self.settings_form.restore_paths.push(String::new()),
            Some(SettingsAction::RemoveRestorePath(index)) => {
                if index < self.settings_form.restore_paths.len() {
                    self.settings_form.restore_paths.remove(index);
                }
            }
            Some(SettingsAction::AddManual) => self.manual_form = Some(ManualForm::blank()),
            Some(SettingsAction::EditManual(game)) => self.manual_form = Some(ManualForm::from_manual(&game)),
            Some(SettingsAction::DeleteManual(game)) => self.manual_delete = Some(game),
            None => {}
        }
    }
}
