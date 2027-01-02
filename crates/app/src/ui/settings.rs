//! The "设置" tab: data folder, backup options, manifest and manual games.

use eframe::egui;
use keepsake_host::detail;
use keepsake_host::library::ManualGame;
use keepsake_host::settings as host_settings;
use keepsake_saves::resolver::manifest::MANIFEST_URL;

use crate::app::{KeepsakeApp, ManualForm, StatusKind};
use crate::format;
use crate::ui::strings;
use crate::ui::theme;

enum SettingsAction {
    Save,
    RefreshManifest,
    AddRestorePath,
    RemoveRestorePath(usize),
    AddLibraryRoot,
    RemoveLibraryRoot(usize),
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
            theme::terminal_frame(ctx).show(ui, |ui| {
                ui.set_width(ui.available_width());

                // Data folder (read-only).
                theme::section(ui, strings::SETTINGS_DATA_DIR);
                egui::Grid::new("settings_paths_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    for (label, path) in
                        [(strings::SETTINGS_DATA_DIR, &data_root), ("settings.json", &settings_path), ("games.json", &games_path)]
                    {
                        ui.label(theme::field_label(label));
                        ui.horizontal(|ui| {
                            let text = path.display().to_string();
                            ui.label(theme::path_text(text.clone()));
                            if ui.small_button(strings::COPY).clicked() {
                                ctx.copy_text(text);
                            }
                        });
                        ui.end_row();
                    }
                });

                theme::section(ui, strings::SETTINGS_GROUP_BACKUP);
                ui.add_enabled_ui(!settings_locked, |ui| {
                    ui.label(theme::field_label(strings::SETTINGS_BACKUP_PATH));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_form.backup_path)
                            .hint_text(strings::SETTINGS_BACKUP_DEFAULT_HINT)
                            .desired_width(420.0),
                    );
                    ui.horizontal(|ui| {
                        ui.label(theme::field_label(&format!("{}：", strings::SETTINGS_BACKUP_PATH_EFFECTIVE)));
                        ui.label(theme::path_text(effective_path.clone()));
                        if ui.small_button(strings::COPY).clicked() {
                            ctx.copy_text(effective_path.clone());
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(theme::field_label(strings::SETTINGS_MODE));
                        ui.radio_value(&mut self.settings_form.mode, "auto".to_string(), strings::SETTINGS_MODE_AUTO);
                        ui.radio_value(&mut self.settings_form.mode, "manual".to_string(), strings::SETTINGS_MODE_MANUAL);
                        ui.radio_value(&mut self.settings_form.mode, "off".to_string(), strings::SETTINGS_MODE_OFF);
                    });
                    ui.horizontal(|ui| {
                        ui.label(theme::field_label(strings::SETTINGS_INTERVAL_MINUTES));
                        ui.add(egui::TextEdit::singleline(&mut self.settings_form.interval_minutes).desired_width(80.0));
                    });
                    ui.checkbox(&mut self.settings_form.realtime_learning, strings::SETTINGS_REALTIME_LEARNING);
                    ui.checkbox(&mut self.settings_form.notify_only_on_failure, strings::SETTINGS_NOTIFY_ONLY_ON_FAILURE);
                    ui.horizontal(|ui| {
                        ui.label(theme::field_label(strings::SETTINGS_KEEP_BACKUPS));
                        ui.add(egui::TextEdit::singleline(&mut self.settings_form.keep_backups).desired_width(80.0));
                    });
                    ui.horizontal(|ui| {
                        ui.label(theme::field_label(strings::SETTINGS_MAX_MB));
                        ui.add(egui::TextEdit::singleline(&mut self.settings_form.max_mb).desired_width(80.0));
                    });
                    ui.checkbox(&mut self.settings_form.compress_backups, strings::SETTINGS_COMPRESS);

                    ui.add_space(6.0);
                    theme::section(ui, strings::SETTINGS_RESTORE_PATHS);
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

                    ui.add_space(6.0);
                    theme::section(ui, strings::SETTINGS_LIBRARY_ROOTS);
                    ui.weak(strings::SETTINGS_LIBRARY_ROOTS_HINT);
                    let mut remove_root: Option<usize> = None;
                    for (index, root) in self.settings_form.library_roots.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(root)
                                    .hint_text(strings::SETTINGS_LIBRARY_ROOTS_PLACEHOLDER)
                                    .desired_width(420.0),
                            );
                            if ui.small_button(strings::CUSTOM_PATHS_REMOVE).clicked() {
                                remove_root = Some(index);
                            }
                        });
                    }
                    if let Some(index) = remove_root {
                        action = Some(SettingsAction::RemoveLibraryRoot(index));
                    }
                    if self.settings_form.library_roots.is_empty() {
                        ui.weak(strings::SETTINGS_LIBRARY_ROOTS_EMPTY);
                    }
                    if ui.button(strings::SETTINGS_LIBRARY_ROOTS_ADD).clicked() {
                        action = Some(SettingsAction::AddLibraryRoot);
                    }

                    ui.add_space(4.0);
                    let can_save = !busy && !settings_locked;
                    if ui.add_enabled(can_save, theme::primary_button(ui, strings::SETTINGS_SAVE)).clicked() {
                        action = Some(SettingsAction::Save);
                    }
                });
                if settings_locked {
                    ui.colored_label(ui.visuals().error_fg_color, strings::SETTINGS_FILE_INVALID);
                }

                theme::section(ui, strings::SETTINGS_GROUP_MANIFEST);
                let status = self.manifest_status.clone();
                egui::Grid::new("manifest_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    ui.label(theme::field_label(strings::MANIFEST_GROUP_URL));
                    ui.horizontal(|ui| {
                        ui.label(theme::path_text(MANIFEST_URL));
                        if ui.small_button(strings::COPY).clicked() {
                            ctx.copy_text(MANIFEST_URL.to_string());
                        }
                    });
                    ui.end_row();
                    ui.label(theme::field_label(strings::MANIFEST_GROUP_STATUS));
                    if status.cached {
                        ui.label(egui::RichText::new(strings::MANIFEST_CACHED).color(theme::CREAM));
                    } else {
                        ui.label(egui::RichText::new(strings::MANIFEST_MISSING).color(theme::WARN));
                    }
                    ui.end_row();
                    ui.label(theme::field_label(strings::MANIFEST_GROUP_FETCHED));
                    match &status.fetched_at {
                        Some(time) => ui.label(theme::path_text(format::format_time(&time.to_rfc3339()))),
                        None => ui.label(theme::field_label(strings::MANIFEST_GROUP_NEVER)),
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
                        StatusKind::Info => theme::CRT,
                        StatusKind::Error => ui.visuals().error_fg_color,
                    };
                    ui.colored_label(color, message.text.as_str());
                }

                theme::section(ui, strings::SETTINGS_GROUP_MANUAL);
                if self.manual_error.is_some() {
                    ui.colored_label(ui.visuals().error_fg_color, strings::GAMES_FILE_ERROR);
                }
                if self.manual_games.is_empty() {
                    ui.weak(strings::MANUAL_EMPTY);
                }
                for game in self.manual_games.clone() {
                    theme::card().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(game.title.as_str()).color(theme::CREAM).strong());
                            ui.label(egui::RichText::new(game.app_name.as_str()).color(theme::MUTED));
                            ui.label(egui::RichText::new(format::platform_label(game.platform.as_deref())).color(theme::CRT));
                            if game.discovered {
                                ui.label(egui::RichText::new(strings::MANUAL_DISCOVERED_TAG).color(theme::ROSE_BRIGHT));
                            }
                            if let Some(install) = &game.install_path {
                                ui.label(egui::RichText::new(install.as_str()).color(theme::CRT));
                            }
                            if let Some(prefix) = &game.wine_prefix {
                                ui.label(egui::RichText::new(format!("{}：{prefix}", strings::ROOTS_PREFIX)).color(theme::CRT));
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!busy, egui::Button::new(strings::MANUAL_EDIT)).clicked() {
                                action = Some(SettingsAction::EditManual(game.clone()));
                            }
                            if ui.add_enabled(!busy, theme::danger_button(strings::MANUAL_DELETE)).clicked() {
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
                    ui.label(egui::RichText::new(">").color(theme::ROSE_BRIGHT).strong());
                    if ui.button(strings::RELOAD_FILES).clicked() {
                        self.spawn_settings_reload(ctx, true);
                        self.spawn_manual_list(ctx);
                        self.spawn_games(ctx);
                    }
                });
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
            Some(SettingsAction::AddLibraryRoot) => self.settings_form.library_roots.push(String::new()),
            Some(SettingsAction::RemoveLibraryRoot(index)) => {
                if index < self.settings_form.library_roots.len() {
                    self.settings_form.library_roots.remove(index);
                }
            }
            Some(SettingsAction::AddManual) => self.manual_form = Some(ManualForm::blank()),
            Some(SettingsAction::EditManual(game)) => self.manual_form = Some(ManualForm::from_manual(&game)),
            Some(SettingsAction::DeleteManual(game)) => self.manual_delete = Some(game),
            None => {}
        }
    }
}
