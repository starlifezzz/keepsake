//! Modal dialogs: restore preview/result, rename, delete, undo and the manual
//! game form.

use eframe::egui;
use keepsake_saves::engine::restore::RestoreStatus;

use crate::app::{KeepsakeApp, RestoreDialog};
use crate::format;
use crate::ui::strings;
use crate::ui::theme;

impl KeepsakeApp {
    pub fn render_dialogs(&mut self, ctx: &egui::Context) {
        self.render_restore_dialog(ctx);
        self.render_restore_result(ctx);
        self.render_rename_dialog(ctx);
        self.render_delete_dialog(ctx);
        self.render_undo_dialog(ctx);
        self.render_manual_form(ctx);
        self.render_manual_delete_dialog(ctx);
    }

    fn render_restore_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.restore.take() else { return };
        let busy = self.busy.is_some();
        match dialog {
            RestoreDialog::Planning { key, game, entry } => {
                let mut cancel = false;
                egui::Modal::new(egui::Id::unique("restore_planning")).show(ctx, |ui| {
                    ui.set_width(360.0);
                    ui.heading(strings::RESTORE_PREVIEW_TITLE);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(strings::PLAN_RUNNING);
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(strings::DIALOG_CANCEL).clicked() {
                            cancel = true;
                        }
                    });
                });
                if !cancel {
                    self.restore = Some(RestoreDialog::Planning { key, game, entry });
                }
            }
            RestoreDialog::Ready { key, game, mut plan, running } => {
                let mut cancel = false;
                let mut confirm = false;
                egui::Modal::new(egui::Id::unique("restore_preview")).show(ctx, |ui| {
                    ui.set_width(640.0);
                    ui.heading(strings::RESTORE_PREVIEW_TITLE);
                    ui.horizontal(|ui| {
                        ui.label(format::format_time(&plan.backup.when));
                        ui.label(format::mode_label(&plan.backup.mode));
                    });
                    if plan.target.missing_prefix() {
                        ui.colored_label(ui.visuals().warn_fg_color, strings::RESTORE_MISSING_PREFIX);
                    }
                    if running {
                        ui.colored_label(ui.visuals().warn_fg_color, strings::RESTORE_GAME_RUNNING);
                    }
                    ui.separator();

                    if !plan.files.is_empty() {
                        ui.strong(strings::RESTORE_FILES_TITLE);
                        egui::ScrollArea::vertical().id_salt("restore_files_scroll").max_height(220.0).auto_shrink([false, true]).show(
                            ui,
                            |ui| {
                                egui::Grid::new("restore_files_grid").num_columns(4).striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
                                    for file in &mut plan.files {
                                        ui.checkbox(&mut file.selected, "");
                                        ui.monospace(file.target.display().to_string());
                                        ui.label(format::restore_status_label(file.status));
                                        ui.label(format::format_size(file.size));
                                        ui.end_row();
                                    }
                                });
                            },
                        );
                    }

                    if !plan.registry.is_empty() {
                        ui.add_space(4.0);
                        ui.strong(strings::RESTORE_REGISTRY_TITLE);
                        egui::ScrollArea::vertical().id_salt("restore_registry_scroll").max_height(140.0).auto_shrink([false, true]).show(
                            ui,
                            |ui| {
                                egui::Grid::new("restore_registry_grid").num_columns(4).striped(true).spacing([10.0, 2.0]).show(ui, |ui| {
                                    for entry in &mut plan.registry {
                                        ui.checkbox(&mut entry.selected, "");
                                        ui.monospace(entry.display.as_str());
                                        ui.label(format::restore_status_label(entry.status));
                                        ui.label(format::format_size(entry.size));
                                        ui.end_row();
                                    }
                                });
                            },
                        );
                    }

                    if !plan.unresolved.is_empty() {
                        ui.add_space(4.0);
                        ui.strong(strings::RESTORE_UNRESOLVED_TITLE);
                        ui.weak(strings::RESTORE_UNRESOLVED_NOTE);
                        for (display, reason) in &plan.unresolved {
                            ui.horizontal(|ui| {
                                ui.monospace(display.as_str());
                                ui.weak(reason.as_str());
                            });
                        }
                    }

                    let mut overwrites = 0usize;
                    let mut new_count = 0usize;
                    let mut unchanged = 0usize;
                    for file in plan.files.iter().filter(|file| file.selected) {
                        match file.status {
                            RestoreStatus::Replaced => overwrites += 1,
                            RestoreStatus::New => new_count += 1,
                            RestoreStatus::Unchanged => unchanged += 1,
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(strings::plan_stats(overwrites, new_count, unchanged));
                    if !plan.has_selection() {
                        ui.colored_label(ui.visuals().error_fg_color, strings::RESTORE_NO_MAPPED_FILES);
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(strings::DIALOG_CANCEL).clicked() {
                            cancel = true;
                        }
                        let can_confirm = !busy && plan.has_selection();
                        if ui.add_enabled(can_confirm, theme::primary_button(ui, strings::RESTORE_CONFIRM)).clicked() {
                            confirm = true;
                        }
                    });
                });
                if confirm {
                    self.start_restore(ctx, key, game, plan);
                } else if !cancel {
                    self.restore = Some(RestoreDialog::Ready { key, game, plan, running });
                }
            }
        }
    }

    fn render_restore_result(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.restore_result.as_ref() else { return };
        let outcome = outcome.clone();
        let mut close = false;
        egui::Modal::new(egui::Id::unique("restore_result")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(strings::RESTORE_DONE);
            ui.label(strings::restore_written(outcome.written));
            if outcome.registry_written > 0 {
                ui.label(strings::restore_registry_written(outcome.registry_written));
            }
            ui.label(strings::restore_unchanged(outcome.unchanged));
            if let Some(path) = &outcome.pre_restore {
                ui.horizontal(|ui| {
                    ui.label(format!("{}：", strings::RESTORE_PRE_RESTORE));
                    ui.monospace(path.as_str());
                });
            }
            if !outcome.failed.is_empty() {
                ui.separator();
                ui.colored_label(ui.visuals().error_fg_color, strings::restore_failed_count(outcome.failed.len()));
                egui::ScrollArea::vertical().id_salt("restore_failed_scroll").max_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (path, error) in &outcome.failed {
                        ui.colored_label(ui.visuals().error_fg_color, format!("{path}：{error}"));
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(strings::DIALOG_CLOSE).clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.restore_result = None;
        }
    }

    fn render_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.rename.as_mut() else { return };
        let busy = self.busy.is_some();
        let mut save = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("rename_dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(strings::RENAME_DIALOG_TITLE);
            let time = format::format_time(&dialog.entry.when);
            ui.weak(time);
            ui.label(strings::RENAME_DIALOG_HINT);
            ui.add(egui::TextEdit::singleline(&mut dialog.text).desired_width(340.0));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::DIALOG_CANCEL).clicked() {
                    cancel = true;
                }
                if ui.add_enabled(!busy, theme::primary_button(ui, strings::RENAME_DIALOG_SAVE)).clicked() {
                    save = true;
                }
            });
        });
        if cancel {
            self.rename = None;
        } else if save {
            if let Some(dialog) = self.rename.take() {
                self.start_rename(ctx, dialog.key, dialog.entry, dialog.text);
            }
        }
    }

    fn render_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.delete.as_ref() else { return };
        let busy = self.busy.is_some();
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("delete_backup_dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(strings::DELETE_DIALOG_TITLE);
            ui.label(strings::delete_backup_confirm(&format::format_time(&dialog.entry.when)));
            if dialog.entry.locked {
                ui.label(strings::BACKUP_LOCKED);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::DIALOG_CANCEL).clicked() {
                    cancel = true;
                }
                if ui.add_enabled(!busy, theme::danger_button(strings::BACKUP_ACTION_DELETE)).clicked() {
                    confirm = true;
                }
            });
        });
        if cancel {
            self.delete = None;
        } else if confirm {
            if let Some(dialog) = self.delete.take() {
                self.start_delete(ctx, dialog.key, dialog.entry);
            }
        }
    }

    fn render_undo_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.undo_confirm.as_ref() else { return };
        let busy = self.busy.is_some();
        let time = format::format_time(&dialog.record.created_at);
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("undo_dialog")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(strings::UNDO_DIALOG_TITLE);
            ui.label(strings::undo_available(&time));
            ui.label(strings::UNDO_DIALOG_NOTE);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::DIALOG_CANCEL).clicked() {
                    cancel = true;
                }
                if ui.add_enabled(!busy, theme::primary_button(ui, strings::UNDO_CONFIRM)).clicked() {
                    confirm = true;
                }
            });
        });
        if cancel {
            self.undo_confirm = None;
        } else if confirm {
            if let Some(dialog) = self.undo_confirm.take() {
                self.start_undo(ctx, dialog.key, dialog.record);
            }
        }
    }

    fn render_manual_form(&mut self, ctx: &egui::Context) {
        let Some(form) = self.manual_form.as_mut() else { return };
        let busy = self.busy.is_some();
        let mut save = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("manual_game_form")).show(ctx, |ui| {
            ui.set_width(440.0);
            let title = if form.editing { strings::MANUAL_FORM_TITLE_EDIT } else { strings::MANUAL_FORM_TITLE_ADD };
            ui.heading(title);
            if form.editing {
                ui.horizontal(|ui| {
                    ui.label("AppID");
                    ui.monospace(form.app_name.as_str());
                });
            }
            egui::Grid::new("manual_form_grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label(strings::MANUAL_FIELD_TITLE);
                ui.add(egui::TextEdit::singleline(&mut form.title).desired_width(300.0));
                ui.end_row();
                ui.label(strings::MANUAL_FIELD_INSTALL);
                ui.add(egui::TextEdit::singleline(&mut form.install_path).desired_width(300.0));
                ui.end_row();
                ui.label(strings::MANUAL_FIELD_EXECUTABLE);
                ui.add(egui::TextEdit::singleline(&mut form.executable).desired_width(300.0));
                ui.end_row();
                ui.label(strings::MANUAL_FIELD_PLATFORM);
                egui::ComboBox::from_id_salt("manual_form_platform")
                    .selected_text(format::platform_label(if form.platform.is_empty() { None } else { Some(form.platform.as_str()) }))
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut form.platform, String::new(), strings::PLATFORM_UNSET);
                        ui.selectable_value(&mut form.platform, "windows".to_string(), strings::PLATFORM_WINDOWS);
                        ui.selectable_value(&mut form.platform, "linux".to_string(), strings::PLATFORM_LINUX);
                    });
                ui.end_row();
                ui.label(strings::MANUAL_FIELD_PREFIX);
                ui.add(egui::TextEdit::singleline(&mut form.wine_prefix).desired_width(300.0));
                ui.end_row();
            });
            if let Some(error) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::MANUAL_CANCEL).clicked() {
                    cancel = true;
                }
                if ui.add_enabled(!busy, theme::primary_button(ui, strings::MANUAL_SAVE)).clicked() {
                    save = true;
                }
            });
        });
        if cancel {
            self.manual_form = None;
        } else if save {
            let Some(form) = self.manual_form.as_ref() else { return };
            if form.title.trim().is_empty() {
                if let Some(open) = self.manual_form.as_mut() {
                    open.error = Some(strings::MANUAL_TITLE_REQUIRED.into());
                }
            } else {
                let editing = form.editing;
                let form = form.clone();
                self.start_manual_save(ctx, form, editing);
            }
        }
    }

    fn render_manual_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(game) = self.manual_delete.as_ref() else { return };
        let busy = self.busy.is_some();
        let title = game.title.clone();
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("manual_delete_dialog")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(strings::MANUAL_DELETE_DIALOG_TITLE);
            ui.label(strings::delete_manual_confirm(&title));
            ui.label(strings::MANUAL_DELETE_KEEP_NOTE);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(strings::DIALOG_CANCEL).clicked() {
                    cancel = true;
                }
                if ui.add_enabled(!busy, theme::danger_button(strings::MANUAL_DELETE)).clicked() {
                    confirm = true;
                }
            });
        });
        if cancel {
            self.manual_delete = None;
        } else if confirm {
            if let Some(game) = self.manual_delete.take() {
                self.start_manual_delete(ctx, game);
            }
        }
    }
}
