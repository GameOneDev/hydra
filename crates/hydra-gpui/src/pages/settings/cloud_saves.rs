//! Fork: the Cloud Save Manager category (v4's settings "Cloud saves"):
//! every cloud save the self-hosted server keeps, by game. A game's
//! current cloud save can be deleted; an older version the server kept can
//! be restored or deleted; a legacy (v1) backup can be restored to this
//! device (`hydra_cloud_save::legacy_restore`), unpinned or deleted. Shown only while a server is set (the engine,
//! `hydra_cloud_save::manager`, sends nothing to official Hydra).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, WeakEntity, div,
    prelude::*, px,
};
use hydra_cloud_save::Ctx;
use hydra_cloud_save::legacy_restore;
use hydra_cloud_save::manager::{self, LocalRestore, ManagedArtifact, ManagedSnapshot};
use hydra_cloud_save::model::GameId;
use serde_json::Value;

use super::SettingsPage;
use crate::app::{tr, tr_count, tr_with};
use crate::components::modal::{self, Confirm};
use crate::components::{ButtonTheme, button, toast};
use crate::emulation_saves::{format_bytes, format_date};
use crate::theme::{self, hex};
use crate::ui_thread;

fn t(key: &str) -> SharedString {
    tr(&format!("settings.{key}"))
}

/// One game's saves.
#[derive(Clone)]
struct Group {
    title: String,
    snapshots: Vec<ManagedSnapshot>,
    backups: Vec<ManagedArtifact>,
}

#[derive(Default)]
pub struct Panel {
    /// The server the list came from (a new server reloads it).
    url: Option<String>,
    /// The server had answered its first probe when the list loaded (its
    /// first answer reloads it).
    capabilities: bool,
    loading: bool,
    /// Ignores a load that a newer one replaced.
    generation: u64,
    error: Option<String>,
    groups: Vec<Group>,
    /// Entries with an action running.
    busy: HashSet<String>,
    _status: Option<gpui::Subscription>,
}

type Loaded = Result<Vec<Group>, String>;

fn engine() -> Result<Arc<Ctx>, String> {
    hydra_cloud_save::ctx::try_ctx().ok_or_else(|| "cloud saves aren't ready".to_string())
}

/// The game's library title, else the server's name for it, else its id.
fn title(ctx: &Ctx, game: &GameId, server_name: Option<&str>) -> String {
    ctx.cloud_save_game(game)
        .and_then(|g| g.get("title").and_then(Value::as_str).map(str::to_string))
        .filter(|t| !t.is_empty())
        .or_else(|| server_name.map(str::to_string))
        .unwrap_or_else(|| format!("{}:{}", game.shop, game.object_id))
}

/// By game: the server's name for it (the first one given), its saves.
type Groups = BTreeMap<(String, String), (Option<String>, Group)>;

fn slot<'a>(groups: &'a mut Groups, game: &GameId, name: Option<&String>) -> &'a mut Group {
    let slot = groups
        .entry((game.shop.clone(), game.object_id.clone()))
        .or_insert_with(|| {
            (
                None,
                Group {
                    title: String::new(),
                    snapshots: Vec::new(),
                    backups: Vec::new(),
                },
            )
        });
    if slot.0.is_none() {
        slot.0 = name.cloned();
    }
    &mut slot.1
}

/// Worker: both lists, grouped by game (A to Z), current save first, then
/// the kept versions newest first, then the v1 backups newest first.
fn load() -> Loaded {
    let ctx = engine()?;
    let snapshots = manager::list_all(&ctx).map_err(|e| e.to_string())?;
    let backups = manager::list_legacy(&ctx).map_err(|e| e.to_string())?;
    let mut groups: Groups = BTreeMap::new();
    for snapshot in snapshots {
        slot(&mut groups, &snapshot.game, snapshot.game_name.as_ref())
            .snapshots
            .push(snapshot);
    }
    for backup in backups {
        slot(&mut groups, &backup.game, backup.game_name.as_ref())
            .backups
            .push(backup);
    }
    let mut list: Vec<Group> = groups
        .into_iter()
        .map(|((shop, object_id), (name, mut group))| {
            group.title = title(&ctx, &GameId::new(&shop, &object_id), name.as_deref());
            group
                .snapshots
                .sort_by(|a, b| (a.retained, b.version).cmp(&(b.retained, a.version)));
            group
                .backups
                .sort_by(|a, b| b.created_at.cmp(&a.created_at));
            group
        })
        .collect();
    list.sort_by_key(|g| g.title.to_lowercase());
    Ok(list)
}

impl SettingsPage {
    fn cloud_saves_reload(&mut self, cx: &mut Context<Self>) {
        let status = self
            .cloud_saves
            .as_mut()
            .and_then(|p| p._status.take())
            .or_else(|| {
                // a server change redraws (and so reloads) the list
                Some(
                    cx.observe(&crate::services::self_hosted::status(cx), |_, _, cx| {
                        cx.notify()
                    }),
                )
            });
        let panel = self.cloud_saves.get_or_insert_with(Panel::default);
        panel._status = status;
        let url = hydra_core::self_hosted::url();
        if panel.url != url {
            // another server's saves: their actions would reach this one
            panel.groups.clear();
            panel.error = None;
        }
        panel.url = url;
        panel.loading = true;
        panel.generation += 1;
        let generation = panel.generation;
        let weak = cx.entity().downgrade();
        // the server's first answer as the list saw it (its lists wait for it)
        let load = || (load(), hydra_core::self_hosted::has_capabilities());
        ui_thread::spawn(
            "cloud-save-manager-list",
            load,
            move |(loaded, capabilities), cx| {
                let _ = weak.update(cx, |page, cx| {
                    if let Some(panel) = page.cloud_saves.as_mut()
                        && panel.generation == generation
                    {
                        panel.loading = false;
                        panel.capabilities = capabilities;
                        match loaded {
                            Ok(groups) => {
                                panel.groups = groups;
                                panel.error = None;
                            }
                            Err(error) => {
                                log::warn!(
                                    "[Cloud Save] manager: couldn't list the saves: {error}"
                                );
                                panel.groups.clear();
                                panel.error = Some(error);
                            }
                        }
                    }
                    cx.notify();
                });
            },
        );
        cx.notify();
    }

    pub(super) fn cloud_saves_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let url = hydra_core::self_hosted::url();
        let stale = self.cloud_saves.as_ref().is_none_or(|p| {
            !p.loading
                && (p.url != url || p.capabilities != hydra_core::self_hosted::has_capabilities())
        });
        if url.is_some() && stale {
            self.cloud_saves_reload(cx);
        }
        let weak = cx.entity().downgrade();
        let body = |text: SharedString| div().text_color(hex(theme::BODY)).child(text);
        let muted = |text: SharedString| {
            div()
                .text_size(px(12.))
                .text_color(hex(theme::MUTED))
                .child(text)
        };
        let mut column = div()
            .pt(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .map(super::group_box)
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(hex(theme::BODY))
                    .child(t("cloud_save_manager")),
            )
            .child(muted(t("cloud_save_manager_description")));
        let Some(panel) = self.cloud_saves.as_ref().filter(|_| url.is_some()) else {
            return column
                .child(body(t("cloud_saves_needs_server")))
                .into_any_element();
        };
        let count = panel
            .groups
            .iter()
            .map(|g| g.snapshots.len() + g.backups.len())
            .sum::<usize>();
        let size: i64 = panel
            .groups
            .iter()
            .map(|g| {
                g.snapshots.iter().map(|s| s.total_size_bytes).sum::<i64>()
                    + g.backups.iter().map(|b| b.size_bytes).sum::<i64>()
            })
            .sum();
        column = column.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().map(|d| {
                    if panel.loading && panel.groups.is_empty() {
                        d.child(muted(t("loading_cloud_saves")))
                    } else {
                        d.child(muted(tr_count(
                            "settings.cloud_saves_summary",
                            count as f64,
                            &[("size", format_bytes(size as f64).into())],
                        )))
                    }
                }))
                .child(
                    button("cloud-saves-refresh", ButtonTheme::Outline)
                        .disabled(panel.loading)
                        .label(t("refresh_cloud_saves"))
                        .on_click(cx.listener(|page: &mut SettingsPage, _, _, cx| {
                            page.cloud_saves_reload(cx)
                        })),
                ),
        );
        if let Some(error) = &panel.error {
            column = column.child(
                div()
                    .text_size(px(12.))
                    .text_color(hex(theme::DANGER))
                    .child(if error.contains("cloud_save_manager_server_unreachable") {
                        t("cloud_saves_server_unreachable")
                    } else {
                        tr_with(
                            "settings.cloud_saves_load_failed",
                            &[("error", error.as_str().into())],
                        )
                    }),
            );
        } else if !panel.loading && panel.groups.is_empty() {
            column = column.child(muted(t("no_cloud_saves_found")));
        }
        let groups: Vec<AnyElement> = panel
            .groups
            .iter()
            .map(|group| render_group(group, &panel.busy, panel.loading, &weak))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(column)
            .children(groups)
            .into_any_element()
    }
}

fn badge(text: SharedString, color: u32) -> gpui::Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(hex(color))
        .text_size(px(11.))
        .text_color(hex(color))
        .child(text)
}

fn details(parts: Vec<String>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .text_color(hex(theme::MUTED))
        .child(SharedString::from(
            parts
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        ))
}

fn row(head: gpui::Div, info: gpui::Div, actions: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(6.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(head)
                .child(info),
        )
        .child(div().flex().flex_none().gap(px(8.)).children(actions))
        .into_any_element()
}

/// `loading`: the actions wait for the list (it may be another server's).
fn render_group(
    group: &Group,
    busy: &HashSet<String>,
    loading: bool,
    page: &WeakEntity<SettingsPage>,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::new();
    for snapshot in &group.snapshots {
        let busy = loading || busy.contains(&snapshot.id);
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(hex(theme::BODY))
            .child(if snapshot.retained {
                tr_with(
                    "settings.cloud_save_v2_retained_entry",
                    &[("version", snapshot.version.into())],
                )
            } else {
                t("cloud_save_v2_entry")
            })
            .child(if snapshot.retained {
                badge(t("cloud_save_v2_kept_badge"), theme::MUTED)
            } else {
                badge(t("cloud_save_v2_badge"), theme::SUCCESS)
            });
        let info = details(vec![
            format_date(Some(&snapshot.created_at)),
            format_bytes(snapshot.total_size_bytes as f64),
            tr_count(
                "settings.cloud_save_v2_file_count",
                snapshot.file_count as f64,
                &[],
            )
            .to_string(),
            snapshot.hostname.clone().unwrap_or_default(),
        ]);
        let mut actions = Vec::new();
        if snapshot.retained {
            actions.push(action(
                format!("cloud-restore-{}", snapshot.id),
                t("restore_kept_version"),
                ButtonTheme::Outline,
                busy,
                page,
                Action::Restore(snapshot.game.clone(), snapshot.id.clone()),
            ));
            actions.push(action(
                format!("cloud-delete-kept-{}", snapshot.id),
                t("delete_kept_version"),
                ButtonTheme::Danger,
                busy,
                page,
                Action::DeleteKept(snapshot.id.clone()),
            ));
        } else {
            actions.push(action(
                format!("cloud-delete-current-{}", snapshot.id),
                t("delete_cloud_save"),
                ButtonTheme::Danger,
                busy,
                page,
                Action::DeleteCurrent(snapshot.game.clone(), snapshot.id.clone()),
            ));
        }
        rows.push(row(head, info, actions));
    }
    for backup in &group.backups {
        let busy = loading || busy.contains(&backup.id);
        let label = backup
            .label
            .clone()
            .map(SharedString::from)
            .unwrap_or_else(|| {
                tr_with(
                    "settings.backup_from",
                    &[("date", format_date(Some(&backup.created_at)).into())],
                )
            });
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(hex(theme::BODY))
            .child(label)
            .child(badge(t("legacy_backup_badge"), theme::MUTED))
            .when(backup.frozen, |d| {
                d.child(badge(t("frozen_backup"), theme::WARNING))
            });
        let info = details(vec![
            // (the label is the date when there is none)
            if backup.label.is_some() {
                format_date(Some(&backup.created_at))
            } else {
                String::new()
            },
            format_bytes(backup.size_bytes as f64),
            backup.hostname.clone().unwrap_or_default(),
        ]);
        let mut actions = vec![action(
            format!("cloud-restore-backup-{}", backup.id),
            t("restore_backup"),
            ButtonTheme::Outline,
            busy,
            page,
            Action::RestoreBackup(backup.game.clone(), backup.id.clone()),
        )];
        if backup.frozen {
            actions.push(action(
                format!("cloud-unpin-{}", backup.id),
                t("unpin_backup"),
                ButtonTheme::Outline,
                busy,
                page,
                Action::Unpin(backup.id.clone()),
            ));
        }
        actions.push(action(
            format!("cloud-delete-backup-{}", backup.id),
            t("delete_backup"),
            ButtonTheme::Danger,
            busy,
            page,
            Action::DeleteBackup(backup.id.clone(), backup.frozen),
        ));
        rows.push(row(head, info, actions));
    }
    div()
        .pt(px(12.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .map(super::group_box)
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(hex(theme::BODY))
                .child(SharedString::from(group.title.clone())),
        )
        .children(rows)
        .into_any_element()
}

#[derive(Clone)]
enum Action {
    DeleteCurrent(GameId, String),
    DeleteKept(String),
    Restore(GameId, String),
    DeleteBackup(String, bool),
    Unpin(String),
    RestoreBackup(GameId, String),
}

impl Action {
    fn entry(&self) -> &str {
        match self {
            Action::DeleteCurrent(_, id)
            | Action::DeleteKept(id)
            | Action::Restore(_, id)
            | Action::DeleteBackup(id, _)
            | Action::Unpin(id)
            | Action::RestoreBackup(_, id) => id,
        }
    }
}

fn action(
    id: String,
    label: SharedString,
    theme: ButtonTheme,
    busy: bool,
    page: &WeakEntity<SettingsPage>,
    what: Action,
) -> AnyElement {
    let page = page.clone();
    button(SharedString::from(id), theme)
        .disabled(busy)
        .label(label)
        .on_click(move |_, _, cx| ask(what.clone(), page.clone(), cx))
        .into_any_element()
}

/// The confirmation, then the action.
fn ask(what: Action, page: WeakEntity<SettingsPage>, cx: &mut App) {
    let (title, description, label, danger) = match &what {
        Action::DeleteCurrent(..) => (
            "delete_cloud_save",
            "delete_cloud_save_confirmation",
            "delete_cloud_save",
            true,
        ),
        Action::DeleteKept(_) => (
            "delete_kept_version",
            "delete_kept_version_confirmation",
            "delete_kept_version",
            true,
        ),
        Action::Restore(..) => (
            "restore_kept_version_title",
            "restore_kept_version_confirmation",
            "restore_kept_version",
            false,
        ),
        Action::DeleteBackup(_, pinned) => (
            "delete_backup",
            if *pinned {
                "delete_pinned_backup_confirmation"
            } else {
                "delete_backup_confirmation"
            },
            "delete_backup",
            true,
        ),
        Action::RestoreBackup(..) => (
            "restore_backup_title",
            "restore_backup_confirmation",
            "restore_backup",
            true,
        ),
        // unpinning loses nothing
        Action::Unpin(_) => return run(what, page, cx),
    };
    modal::confirm(
        Confirm::new(
            t(title),
            t(description),
            t(label),
            t("cancel"),
            danger,
            move |_, cx| run(what, page, cx),
        ),
        cx,
    );
}

/// What an action did, for its toast.
enum Done {
    Deleted,
    Restored(LocalRestore),
    Unpinned,
    BackupRestored(legacy_restore::Restored),
}

fn run(what: Action, page: WeakEntity<SettingsPage>, cx: &mut App) {
    let entry = what.entry().to_string();
    let _ = page.update(cx, |page, cx| {
        if let Some(panel) = page.cloud_saves.as_mut() {
            panel.busy.insert(entry.clone());
        }
        cx.notify();
    });
    let task = what.clone();
    ui_thread::spawn(
        "cloud-save-manager-action",
        move || -> Result<Done, String> {
            let ctx = engine()?;
            let result = match &task {
                Action::DeleteCurrent(game, _) => {
                    manager::delete_current(&ctx, game).map(|_| Done::Deleted)
                }
                Action::DeleteKept(id) => manager::delete_retained(&ctx, id).map(|_| Done::Deleted),
                Action::Restore(game, id) => {
                    manager::restore_retained(&ctx, game, id).map(|o| Done::Restored(o.local))
                }
                Action::DeleteBackup(id, _) => {
                    manager::delete_legacy(&ctx, id).map(|_| Done::Deleted)
                }
                Action::Unpin(id) => manager::unfreeze_legacy(&ctx, id).map(|_| Done::Unpinned),
                Action::RestoreBackup(game, id) => {
                    legacy_restore::restore(&ctx, game, id).map(Done::BackupRestored)
                }
            };
            result.map_err(|e| e.to_string())
        },
        move |result, cx| {
            match (&what, result) {
                (Action::DeleteCurrent(..), Ok(_)) => toast::success(t("cloud_save_deleted"), cx),
                (Action::DeleteKept(_), Ok(_)) => toast::success(t("kept_version_deleted"), cx),
                (Action::DeleteBackup(..), Ok(_)) => toast::success(t("backup_deleted"), cx),
                (_, Ok(Done::Unpinned)) => toast::success(t("backup_unpinned"), cx),
                (_, Ok(Done::BackupRestored(restored))) if restored.skipped > 0 => toast::show(
                    toast::Kind::Warning,
                    t("backup_restored"),
                    Some(tr_count(
                        "settings.backup_restored_skipped",
                        restored.skipped as f64,
                        &[],
                    )),
                    toast::DEFAULT_MS,
                    cx,
                ),
                (_, Ok(Done::BackupRestored(_))) => toast::success(t("backup_restored"), cx),
                (_, Ok(Done::Restored(LocalRestore::Applied))) => {
                    toast::success(t("kept_version_restored"), cx)
                }
                (_, Ok(Done::Restored(LocalRestore::Conflict))) => toast::show(
                    toast::Kind::Warning,
                    t("kept_version_restored_in_cloud"),
                    Some(t("kept_version_restored_conflict_description")),
                    toast::DEFAULT_MS,
                    cx,
                ),
                // the cloud has it either way
                (_, Ok(Done::Restored(_))) => toast::show(
                    toast::Kind::Success,
                    t("kept_version_restored_in_cloud"),
                    Some(t("kept_version_restored_pending_description")),
                    toast::DEFAULT_MS,
                    cx,
                ),
                (_, Ok(Done::Deleted)) => toast::success(t("cloud_save_deleted"), cx),
                (Action::RestoreBackup(..), Err(error)) => {
                    log::warn!("[Cloud Save] manager: v1 restore failed: {error}");
                    toast::show(
                        toast::Kind::Error,
                        t("backup_restore_failed"),
                        restore_failure(&error),
                        toast::DEFAULT_MS,
                        cx,
                    );
                }
                (what, Err(error)) => {
                    log::warn!("[Cloud Save] manager: {} failed: {error}", what.entry());
                    toast::error(
                        t(match what {
                            Action::DeleteCurrent(..) => "cloud_save_deletion_failed",
                            Action::DeleteKept(_) => "kept_version_deletion_failed",
                            Action::Restore(..) => "kept_version_restore_failed",
                            Action::DeleteBackup(..) => "backup_deletion_failed",
                            Action::Unpin(_) => "backup_unpin_failed",
                            Action::RestoreBackup(..) => "backup_restore_failed",
                        }),
                        cx,
                    );
                }
            }
            let entry = what.entry().to_string();
            let _ = page.update(cx, |page, cx| {
                if let Some(panel) = page.cloud_saves.as_mut() {
                    panel.busy.remove(&entry);
                }
                page.cloud_saves_reload(cx);
            });
            // the game page's cloud save panel shows the change
            crate::cloud_save::page::refresh_game();
        },
    );
}

/// Why a v1 restore failed, when the user can do something about it.
fn restore_failure(error: &str) -> Option<SharedString> {
    [
        ("cloud_save_game_running", "backup_restore_game_running"),
        (
            "cloud_save_legacy_restore_needs_prefix",
            "backup_restore_needs_prefix",
        ),
        (
            "cloud_save_legacy_restore_not_in_library",
            "backup_restore_not_in_library",
        ),
        (
            "cloud_save_legacy_restore_unsupported_platform",
            "backup_restore_unsupported_platform",
        ),
    ]
    .iter()
    .find(|(code, _)| error.contains(code))
    .map(|(_, key)| t(key))
}
