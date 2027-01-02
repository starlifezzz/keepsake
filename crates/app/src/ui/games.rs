//! The "游戏" tab: game list, detail view and custom save locations.

use std::time::Duration;

use eframe::egui;
use keepsake_saves::engine::backup::SavesGame;
use keepsake_saves::engine::list::BackupEntry;
use keepsake_saves::engine::restore::undo::UndoRecord;

use crate::app::{game_key_of, CustomRow, DeleteDialog, GameDetail, KeepsakeApp, RenameDialog, SessionPhase, UndoDialog, ROOT_OPTIONS};
use crate::format;
use crate::ui::strings;
use crate::ui::theme;

enum DetailAction {
    Launch,
    ToggleAutoBackup(bool),
    Backup,
    Refresh,
    SaveCustom,
    Restore(BackupEntry),
    Rename(BackupEntry),
    ToggleLock(BackupEntry),
    Delete(BackupEntry),
    Undo(UndoRecord),
}

impl KeepsakeApp {
    pub fn render_games_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut select: Option<SavesGame> = None;
        egui::Panel::left("games_list").frame(theme::side_frame()).resizable(true).default_size(280.0).min_size(200.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(strings::SEARCH_LABEL);
                ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(strings::SEARCH_HINT).desired_width(140.0));
            });
            if ui.add_enabled(!self.games_loading, egui::Button::new(strings::REFRESH_GAMES)).clicked() {
                self.spawn_games(ctx);
            }
            if self.games_loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(strings::DETAIL_LOADING);
                });
            }
            if let Some(error) = self.games_error.clone() {
                ui.colored_label(ui.visuals().error_fg_color, format!("{}：{error}", strings::GAMES_LOAD_FAILED));
            }
            ui.separator();
            let query = self.search.trim().to_lowercase();
            let selected = self.selected.clone();
            let settings = &self.settings;
            let games = &self.games;
            let loading = self.games_loading;
            egui::ScrollArea::vertical().id_salt("games_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let mut shown = 0usize;
                for game in games {
                    if !query.is_empty() && !game.title.to_lowercase().contains(&query) && !game.app_name.to_lowercase().contains(&query) {
                        continue;
                    }
                    shown += 1;
                    let key = game_key_of(game);
                    let last = settings.last_backup_for(&game.runner, &game.app_name).map(|entry| entry.at.clone()).unwrap_or_default();
                    let text = format!(
                        "{}\n{} · {} {}",
                        game.title,
                        self.game_source_label(game),
                        strings::LAST_BACKUP,
                        format::format_time(&last)
                    );
                    if ui.selectable_label(selected.as_deref() == Some(key.as_str()), text).clicked() {
                        select = Some(game.clone());
                    }
                }
                if shown == 0 && !loading {
                    ui.label(strings::GAMES_EMPTY);
                }
            });
        });
        if let Some(game) = select {
            self.select_game(&game, ctx);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            self.render_detail(ui, ctx);
        });
    }

    fn render_detail(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(game) = self.selected_game() else {
            ui.centered_and_justified(|ui| {
                ui.label(strings::SELECT_GAME_HINT);
            });
            return;
        };
        let key = game_key_of(&game);
        let busy = self.busy.is_some();
        let mut action: Option<DetailAction> = None;
        let mut remove_row: Option<usize> = None;

        ui.label(theme::title(ui.ctx(), game.title.as_str()));
        ui.horizontal(|ui| {
            ui.label(self.game_source_label(&game));
            let id_text = format!("{}:{}", game.runner, game.app_name);
            ui.monospace(id_text.as_str());
            if ui.small_button(strings::COPY).clicked() {
                ctx.copy_text(id_text.clone());
                self.set_info(strings::copied(&id_text));
            }
        });
        let last_backup = self.settings.last_backup_for(&game.runner, &game.app_name).map(|entry| entry.at.clone()).unwrap_or_default();
        let session = self.sessions.get(&key).cloned();
        ui.horizontal_wrapped(|ui| {
            match &session {
                Some(active) => match active.phase {
                    SessionPhase::Launching => {
                        ui.spinner();
                        ui.label(strings::LAUNCHING);
                    }
                    SessionPhase::Running => {
                        let elapsed = active.started_at.map(|at| at.elapsed().as_secs()).unwrap_or(0);
                        ui.colored_label(theme::CREAM, strings::game_running_for(&format::elapsed_clock(elapsed)));
                        ctx.request_repaint_after(Duration::from_secs(1));
                    }
                    SessionPhase::WaitingAfterExit => {
                        ui.spinner();
                        ui.label(strings::SESSION_FINISHING);
                    }
                },
                None => {
                    if ui.add_enabled(!busy, theme::primary_button(ui, strings::LAUNCH_GAME)).clicked() {
                        action = Some(DetailAction::Launch);
                    }
                }
            }
            if ui.add_enabled(!busy, theme::primary_button(ui, strings::BACKUP_NOW)).clicked() {
                action = Some(DetailAction::Backup);
            }
            if ui.button(strings::REFRESH).clicked() {
                action = Some(DetailAction::Refresh);
            }
            ui.label(format!("{}：{}", strings::LAST_BACKUP, format::format_time(&last_backup)));
        });
        let settings_locked = self.settings_error.is_some();
        let mode_off = self.settings.mode() == keepsake_saves::config::SavesMode::Off;
        ui.horizontal(|ui| {
            let mut auto_backup = self.settings.auto_backup_for(&game.runner, &game.app_name);
            let toggle_enabled = !busy && !settings_locked && !mode_off;
            if ui.add_enabled(toggle_enabled, egui::Checkbox::new(&mut auto_backup, strings::GAME_AUTO_BACKUP)).changed() {
                action = Some(DetailAction::ToggleAutoBackup(auto_backup));
            }
            if mode_off {
                ui.weak(strings::GAME_AUTO_BACKUP_OFF_HINT);
            }
        });
        ui.separator();

        if self.detail_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(strings::DETAIL_LOADING);
            });
        }
        let detail = self.detail.as_ref().filter(|detail| detail.key == key).cloned();
        if let Some(detail) = &detail {
            self.render_roots(ui, ctx, detail);
            ui.separator();
            self.render_scan(ui, detail);
            self.render_learned(ui, detail);
            self.render_custom_paths(ui, &detail.key, busy, &mut action, &mut remove_row);
            if let Some(index) = remove_row {
                self.custom_rows.remove(index);
            }
            self.render_backups(ui, detail, busy, &mut action);
            if let Some(record) = &detail.undo {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(strings::undo_available(&format::format_time(&record.created_at)));
                    if ui.add_enabled(!busy, egui::Button::new(strings::UNDO_BUTTON)).clicked() {
                        action = Some(DetailAction::Undo(record.clone()));
                    }
                });
            }
        }

        match action {
            Some(DetailAction::Launch) => self.start_launch(ctx, game.clone()),
            Some(DetailAction::ToggleAutoBackup(enabled)) => self.start_set_auto_backup(ctx, game.clone(), enabled),
            Some(DetailAction::Backup) => self.start_backup(ctx, game.clone()),
            Some(DetailAction::Refresh) => self.select_game(&game, ctx),
            Some(DetailAction::SaveCustom) => self.start_save_custom(ctx, game.clone()),
            Some(DetailAction::Restore(entry)) => self.start_restore_plan(ctx, game.clone(), entry),
            Some(DetailAction::Rename(entry)) => {
                let text = entry.comment.clone();
                self.rename = Some(RenameDialog { key, entry, text });
            }
            Some(DetailAction::ToggleLock(entry)) => self.start_toggle_lock(ctx, key, entry),
            Some(DetailAction::Delete(entry)) => self.delete = Some(DeleteDialog { key, entry }),
            Some(DetailAction::Undo(record)) => self.undo_confirm = Some(UndoDialog { key, record }),
            None => {}
        }
    }

    fn render_roots(&self, ui: &mut egui::Ui, ctx: &egui::Context, detail: &GameDetail) {
        let roots = &detail.roots;
        if roots.install.is_none() && roots.prefix.is_none() && roots.userdata.is_none() {
            ui.label(strings::ROOTS_NONE);
            return;
        }
        egui::Grid::new("roots_grid").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            let rows: [(&str, &Option<String>); 3] = [
                (strings::ROOTS_INSTALL, &roots.install),
                (strings::ROOTS_PREFIX, &roots.prefix),
                (strings::ROOTS_USERDATA, &roots.userdata),
            ];
            for (label, value) in rows {
                if let Some(path) = value {
                    ui.label(label);
                    ui.horizontal(|ui| {
                        ui.monospace(path.as_str());
                        if ui.small_button(strings::COPY).clicked() {
                            ctx.copy_text(path.clone());
                        }
                    });
                    ui.end_row();
                }
            }
        });
    }

    fn render_scan(&self, ui: &mut egui::Ui, detail: &GameDetail) {
        egui::CollapsingHeader::new(format!("{}（{}）", strings::SECTION_SCAN, detail.scan.len())).default_open(true).show(ui, |ui| {
            if detail.scan.is_empty() {
                ui.label(strings::SCAN_EMPTY);
            } else {
                egui::ScrollArea::vertical().id_salt("scan_scroll").max_height(180.0).auto_shrink([false, true]).show(ui, |ui| {
                    for file in &detail.scan {
                        ui.horizontal(|ui| {
                            ui.monospace(format!("{}:{}", file.root, file.rel));
                            ui.weak(file.source.as_str());
                        });
                    }
                });
            }
        });
    }

    fn render_learned(&self, ui: &mut egui::Ui, detail: &GameDetail) {
        egui::CollapsingHeader::new(format!("{}（{}）", strings::SECTION_LEARNED, detail.learned.len())).default_open(true).show(
            ui,
            |ui| {
                if detail.learned.is_empty() {
                    ui.label(strings::LEARNED_EMPTY);
                    return;
                }
                for entry in &detail.learned {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(format!("{}：{}", format::root_label(&entry.root), entry.path));
                        ui.weak(strings::learned_sessions(entry.sessions));
                        let (label, color) = if keepsake_saves::config::SavesSettings::learned_active(entry) {
                            (strings::LEARNED_VERIFIED, theme::CREAM)
                        } else {
                            (strings::LEARNED_PENDING, theme::WARN)
                        };
                        ui.colored_label(color, label);
                    });
                }
            },
        );
    }

    fn render_custom_paths(
        &mut self,
        ui: &mut egui::Ui,
        _key: &str,
        busy: bool,
        action: &mut Option<DetailAction>,
        remove_row: &mut Option<usize>,
    ) {
        egui::CollapsingHeader::new(strings::SECTION_CUSTOM_PATHS).default_open(true).show(ui, |ui| {
            if self.custom_rows.is_empty() {
                ui.label(strings::CUSTOM_PATHS_EMPTY);
            }
            for (index, row) in self.custom_rows.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("custom_root", index)).selected_text(format::root_label(&row.root)).width(110.0).show_ui(
                        ui,
                        |ui| {
                            for option in ROOT_OPTIONS {
                                ui.selectable_value(&mut row.root, option.to_string(), format::root_label(option));
                            }
                        },
                    );
                    ui.add(egui::TextEdit::singleline(&mut row.path).hint_text(strings::PATH_PLACEHOLDER).desired_width(340.0));
                    if ui.small_button(strings::CUSTOM_PATHS_REMOVE).clicked() {
                        *remove_row = Some(index);
                    }
                });
            }
            ui.horizontal(|ui| {
                if ui.button(strings::CUSTOM_PATHS_ADD).clicked() {
                    self.custom_rows.push(CustomRow { root: "home".into(), path: String::new() });
                }
                if ui.add_enabled(!busy, egui::Button::new(strings::CUSTOM_PATHS_SAVE)).clicked() {
                    *action = Some(DetailAction::SaveCustom);
                }
            });
        });
    }

    fn render_backups(&self, ui: &mut egui::Ui, detail: &GameDetail, busy: bool, action: &mut Option<DetailAction>) {
        egui::CollapsingHeader::new(format!("{}（{}）", strings::SECTION_BACKUPS, detail.backups.len())).default_open(true).show(
            ui,
            |ui| {
                if detail.backups.is_empty() {
                    ui.label(strings::BACKUPS_EMPTY);
                    return;
                }
                for entry in &detail.backups {
                    theme::card().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(format::format_time(&entry.when)).color(theme::CREAM).strong());
                            ui.label(egui::RichText::new(format::mode_label(&entry.mode)).color(theme::MUTED));
                            if entry.locked {
                                ui.label(strings::BACKUP_LOCKED);
                            }
                            if entry.read_only() {
                                ui.label(strings::BACKUP_READ_ONLY);
                            }
                            ui.label(strings::backup_entry_summary(entry.files, &format::format_size(entry.bytes)));
                            if !entry.comment.is_empty() {
                                ui.label(format!("（{}）", entry.comment));
                            }
                        });
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!busy, egui::Button::new(strings::BACKUP_ACTION_RESTORE)).clicked() {
                                *action = Some(DetailAction::Restore(entry.clone()));
                            }
                            let editable = !busy && !entry.read_only();
                            if ui.add_enabled(editable, egui::Button::new(strings::BACKUP_ACTION_RENAME)).clicked() {
                                *action = Some(DetailAction::Rename(entry.clone()));
                            }
                            let lock_label = if entry.locked { strings::BACKUP_ACTION_UNLOCK } else { strings::BACKUP_ACTION_LOCK };
                            if ui.add_enabled(editable, egui::Button::new(lock_label)).clicked() {
                                *action = Some(DetailAction::ToggleLock(entry.clone()));
                            }
                            if ui.add_enabled(editable, egui::Button::new(strings::BACKUP_ACTION_DELETE)).clicked() {
                                *action = Some(DetailAction::Delete(entry.clone()));
                            }
                        });
                    });
                }
            },
        );
    }
}
