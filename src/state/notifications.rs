use anyhow;

use chrono::{DateTime, Local};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::state::menu_item;
use crate::state::state::State;
use crate::{
    AppWindow, NotificationUi, ScreenMenuItem, UiState,
    config::config,
    database,
    error::HandleError,
    state::state::state,
    thread_manager,
    types::{
        material::MaterialType,
        notification::{Notification, NotificationEvent, repair_notifications},
    },
    ui,
};

impl State for NotificationState {
    fn sync_ui(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let notifications = database::from_sql_map(
            "SELECT n.*, COALESCE(c.course_title, NULLIF(n.course_title, ''), 'Unknown course') AS display_course
             FROM notifications n LEFT JOIN courses c ON n.course_id = c.course_id
             ORDER BY julianday(n.created) DESC, n.seq LIMIT ?1".to_owned(), &[&self.notification_limit], |row| {
                Ok((serde_rusqlite::from_row::<Notification>(row)?,
                    row.get::<_, String>("display_course")?))
            })?;
        let models = notifications
            .iter()
            .map(|(n, course)| {
                Ok(crate::Notification {
                    id: n.id()?.into(),
                    unread: n.is_unread,
                    title: (&n.title).into(),
                    subtitle: (&n.subtitle).into(),
                    course: course.into(),
                    course_id: (&n.course_id).into(),
                    material_type: n
                        .material_type
                        .map(MaterialType::as_str)
                        .unwrap_or_default()
                        .into(),
                    resource_id: (&n.resource_id).into(),
                    n_type: match (n.event, n.material_type) {
                        (NotificationEvent::GradeUpdated, _) => crate::NotificationType::NewGrade,
                        (_, Some(MaterialType::Assignment | MaterialType::Assessment)) => {
                            crate::NotificationType::NewAssignment
                        }
                        (_, Some(MaterialType::Document)) => crate::NotificationType::NewDocument,
                        (_, Some(MaterialType::Link)) => crate::NotificationType::NewLink,
                        _ => crate::NotificationType::Unknown,
                    },
                    icon_color: match n.event {
                        NotificationEvent::GradeUpdated => {
                            ui::grade_color(ui, &n.course_id, &n.resource_id)
                        }
                        _ => match n.material_type {
                            Some(MaterialType::Assignment | MaterialType::Assessment) => {
                                ui.global::<UiState>().get_theme().colors.progress_9
                            }
                            Some(MaterialType::Link) => {
                                ui.global::<UiState>().get_theme().colors.secondary_strong
                            }
                            _ => ui.global::<UiState>().get_theme().colors.primary_hover,
                        },
                    },
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let global = ui.global::<crate::NotificationUi>();
        let selected_id = global.get_selected_notification().id;
        global.set_selected_notification(
            models
                .iter()
                .find(|n| n.id == selected_id)
                .cloned()
                .unwrap_or_default(),
        );
        global.set_unread_count(models.iter().filter(|n| n.unread).count() as i32);
        global.set_temp_notifs(ModelRc::new(VecModel::from(Vec::new())));
        global.set_notifications(ModelRc::new(VecModel::from(models)));
        self.sync_sidebar(ui)?;
        Ok(())
    }
    fn menu_items(&self, ui: &AppWindow) -> Vec<ScreenMenuItem> {
        let notification_ui = ui.global::<NotificationUi>();
        let selected = notification_ui.get_selected_notification();
        let enabled = !selected.id.is_empty();
        vec![
            menu_item("Mark all as read", &["A"], true),
            menu_item("View item", &["V"], notification_ui.get_can_open_selected()),
            menu_item(
                "Open in browser",
                &["O"],
                notification_ui.get_can_open_browser_selected(),
            ),
            menu_item("Mark as read", &["D"], enabled),
            menu_item("Unselect item", &["Escape"], enabled),
        ]
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct NotificationState {
    pub last_fast_sync: DateTime<Local>,
    pub last_slow_sync: DateTime<Local>,
    #[serde(skip)]
    is_fast_syncing: bool,
    #[serde(skip)]
    is_slow_syncing: bool,
    #[serde(skip, default = "default_notification_limit")]
    notification_limit: i32,
}

fn default_notification_limit() -> i32 {
    25
}

impl NotificationState {
    pub fn init(&mut self) {
        match Self::load() {
            Ok(saved) => {
                *self = saved;
                log::debug!(
                    "Last synced load: fast: {} slow: {}",
                    self.last_fast_sync,
                    self.last_slow_sync,
                );
            }
            Err(err) => {
                ui::show_error(format!("Loading notification sync state failed: {err}"))
            }
        }
    }

    pub fn check_notifications(&mut self) {
        if Local::now() - self.last_fast_sync >= config().refresh_duration {
            self.start_fast_sync();
        }
        if Local::now() - self.last_slow_sync >= config().submission_refresh_duration {
            self.start_slow_sync();
        }
    }

    fn start_fast_sync(&mut self) {
        if self.is_fast_syncing || crate::account::active_account().is_err() {
            return;
        }
        self.is_fast_syncing = true;
        log::debug!("Calling fast sync");
        if let Err(err) = thread_manager::spawn_thread("sync notifications", Self::fast_sync) {
            self.is_fast_syncing = false;
            ui::show_error(format!("Starting notification sync failed: {err}"));
        }
    }

    fn start_slow_sync(&mut self) {
        if self.is_slow_syncing || crate::account::active_account().is_err() {
            return;
        }
        log::info!("Calling slow sync");
        self.is_slow_syncing = true;
        if let Err(err) = thread_manager::spawn_thread("sync submissions", Self::slow_sync) {
            self.is_slow_syncing = false;
            ui::show_error(format!("Starting submission sync failed: {err}"));
        }
    }

    fn fast_sync() {
        let result = crate::account::active_account().and_then(|account| account.fast_sync());
        if let Err(err) = repair_notifications() {
            ui::show_error(format!("Repairing notifications failed: {err}"));
        }
        {
            let notif = &mut state().notif;
            notif.is_fast_syncing = false;
            notif.last_fast_sync = Local::now();
            match notif.save_state() {
                Ok(_) => log::debug!("Saved notification sync state"),
                Err(save_err) => ui::show_error(format!(
                    "Saving notification sync state failed: {save_err}"
                )),
            }
            match result {
                Ok(_) => log::debug!("Notification sync success"),
                Err(err) => ui::show_error(format!("Notification sync failed: {err}")),
            }
        }
        ui::sync_ui();
    }

    fn slow_sync() {
        let result = crate::account::active_account().and_then(|account| account.slow_sync());
        {
            let notif = &mut state().notif;
            notif.is_slow_syncing = false;
            notif.last_slow_sync = Local::now();
            if let Err(err) = &result {
                ui::show_error(format!("Submission sync failed: {err}"));
            }
        }
        ui::sync_ui();
    }

    pub fn init_ui(&self, ui: &AppWindow) {
        let global = ui.global::<crate::NotificationUi>();
        global.on_opened(|| {
            {
                let notif = &mut state().notif;
                notif.notification_limit = 20;
            }
            ui::sync_ui();
        });
        global.on_load_more(|| {
            {
                let notif = &mut state().notif;
                notif.notification_limit += 20;
            }
            ui::sync_ui();
        });
        global.on_closed(ui::sync_ui);
        global.on_mark_all_as_read(|| {
            if let Err(err) =
                database::execute("UPDATE notifications SET is_unread = 0".to_owned(), &[])
            {
                ui::show_error(format!("Marking notifications read failed: {err}"));
            }
            ui::sync_ui();
        });
        global.on_set_read(|id, read| {
            if let Err(err) = database::execute(
                "UPDATE notifications SET is_unread = ? WHERE id = ?".to_owned(),
                &[&read, &id.as_str()],
            ) {
                ui::show_error(format!("Marking notification failed: {err}"));
            }
            ui::sync_ui();
        });
        global.on_open_browser(|course, kind, id| {
            match crate::state::materials::browser_url(course.as_str(), kind.as_str(), id.as_str())
            {
                Ok(url) => crate::state::attachment_view::open_browser(&url),
                Err(err) => {
                    ui::show_error(format!("Opening notification in browser failed: {err}"))
                }
            }
        });
        self.sync_sidebar(ui).handle_err("Sync sidebar failed").ok();
    }

    pub fn sync_sidebar(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let notifications =
            database::from_sql::<Notification>("SELECT * FROM notifications".into(), &[])?;
        ui.global::<crate::NotificationUi>()
            .set_unread_count(notifications.iter().filter(|n| n.is_unread).count() as i32);
        Ok(())
    }

    pub fn save_state(&self) -> anyhow::Result<()> {
        let connection = database::connection()?;
        self.save_state_on(&connection)
    }

    pub(crate) fn save_state_on(&self, connection: &Connection) -> anyhow::Result<()> {
        connection.execute("INSERT INTO sync_state (key, data) VALUES ('notifications', ?) ON CONFLICT(key) DO UPDATE SET data = excluded.data",
            params![serde_json::to_string(self)?])?;
        ui::run_on_ui_thread(|ui| {
            state()
                .notif
                .sync_sidebar(&ui)
                .handle_err("Syncing sidebar failed")
                .ok();
        });
        Ok(())
    }

    pub fn load() -> anyhow::Result<Self> {
        let values = database::from_sql_map(
            "SELECT data FROM sync_state WHERE key = 'notifications'".to_owned(),
            &[],
            |row| {
                let data: String = row.get(0)?;
                Ok(serde_json::from_str(&data)?)
            },
        )?;
        Ok(values.into_iter().next().unwrap_or_default())
    }
}

/// Starts the periodic sync timers at the configured intervals. The intervals are
/// read once here, so changing the config requires restarting the app.
pub fn spawn_sync_timers() -> anyhow::Result<(slint::Timer, slint::Timer)> {
    let slow_interval = config().submission_refresh_duration.to_std()?;

    let fast = slint::Timer::default();
    fast.start(
        slint::TimerMode::Repeated,
        slow_interval, /* slow interval is intentional */
        || {
            state().notif.start_fast_sync();
        },
    );

    let slow = slint::Timer::default();
    slow.start(slint::TimerMode::Repeated, slow_interval, || {
        state().notif.start_slow_sync();
    });

    Ok((fast, slow))
}
