use slint::{ComponentHandle, ToSharedString};
use std::{sync::Mutex, time::Duration};

use crate::{
    AppWindow, ColorPalette, Theme, UiState, database, state::state::state,
    types::assignment::Assignment,
};

#[derive(Clone, Copy)]
pub enum ProgressTask {
    Calendar,
    Folder,
    Notifications,
    Submissions,
}

impl ProgressTask {
    fn color(self, palette: &ColorPalette) -> slint::Color {
        match self {
            Self::Calendar => palette.overrides.progress_calendar,
            Self::Folder => palette.colors.primary,
            Self::Notifications => palette.overrides.progress_notifications,
            Self::Submissions => palette.overrides.progress_submissions,
        }
    }
}

pub(crate) fn progress_color(ui: &AppWindow, percent: f64) -> slint::Color {
    let theme = ui.global::<Theme>().get_active();
    let level = (((percent / 100.0) * 9.0).floor() as usize).clamp(1, 9);
    match level {
        1 => theme.colors.progress_1,
        2 => theme.colors.progress_2,
        3 => theme.colors.progress_3,
        4 => theme.colors.progress_4,
        5 => theme.colors.progress_5,
        6 => theme.colors.progress_6,
        7 => theme.colors.progress_7,
        8 => theme.colors.progress_8,
        _ => theme.colors.progress_9,
    }
}

fn progress_percent(assignment: &Assignment) -> Option<f64> {
    (assignment.max_points > 0.0)
        .then(|| {
            assignment
                .score
                .map(|score| score / assignment.max_points * 100.0)
        })
        .flatten()
}

pub(crate) fn grade_color(ui: &AppWindow, course: &str, id: &str) -> slint::Color {
    let theme = ui.global::<Theme>().get_active();
    let assignment = database::from_sql::<Assignment>(
        "SELECT * FROM assignments WHERE course_id = ? AND id = ?".to_owned(),
        &[&course, &id],
    )
    .ok()
    .and_then(|rows| rows.into_iter().next());
    match assignment.as_ref().and_then(progress_percent) {
        Some(percent) => progress_color(ui, percent),
        None if assignment.is_some_and(|a| a.is_submitted() && !a.is_scored()) => {
            theme.colors.tertiary
        }
        None => theme.colors.border,
    }
}

pub(super) static WEAK_UI: Mutex<Option<slint::Weak<AppWindow>>> = Mutex::new(None);

#[derive(Default)]
struct ProgressPriority(Option<u8>);

impl ProgressPriority {
    fn accept(&mut self, progress: f32, priority: u8) -> bool {
        if progress == 0.0 && self.0 != Some(priority) {
            return false;
        }
        if self.0.is_some_and(|active| priority > active) {
            return false;
        }
        self.0 = (progress != 0.0).then_some(priority);
        true
    }
}

pub fn publish_progress(progress: f32, priority: u8, task: ProgressTask) {
    static PRIORITY: Mutex<ProgressPriority> = Mutex::new(ProgressPriority(None));
    run_on_ui_thread(move |ui| {
        if PRIORITY
            .lock()
            .expect("progress lock is poisoned")
            .accept(progress, priority)
        {
            let color = task.color(&ui.global::<Theme>().get_active());
            let global = ui.global::<crate::NotificationUi>();
            global.set_progress_color(color);
            global.set_progress(progress);
        }
    });
}

pub fn weak_ui() -> slint::Weak<AppWindow> {
    WEAK_UI
        .lock()
        .expect("ui lock is poisoned")
        .as_ref()
        .expect("ui is not initialized")
        .clone()
}

pub fn strong_ui() -> Option<AppWindow> {
    weak_ui().upgrade()
}

pub fn run_on_ui_thread(func: impl FnOnce(AppWindow) + Send + 'static) {
    weak_ui()
        .upgrade_in_event_loop(func)
        .expect("event loop is not available");
}

pub fn show_error(message: String) {
    log::warn!("{message}");
    let weak_ui = match WEAK_UI.lock() {
        Ok(ui) => match ui.as_ref() {
            Some(ui) => ui.clone(),
            None => return,
        },
        Err(_) => return,
    };
    let msg_clone = message.clone();
    if weak_ui
        .clone()
        .upgrade_in_event_loop(move |ui| {
            ui.global::<UiState>().set_error_message(msg_clone.into());
        })
        .is_err()
    {
        return;
    }
    if weak_ui
        .upgrade_in_event_loop(move |ui| {
            let weak_ui = ui.as_weak();
            slint::Timer::single_shot(Duration::from_secs(15), move || {
                if let Some(ui) = weak_ui.upgrade() {
                    if ui.global::<UiState>().get_error_message() == message.to_shared_string() {
                        ui.global::<UiState>().set_error_message("".into());
                    } else {
                        log::debug!(
                            "different error message: {}, {}",
                            ui.global::<UiState>().get_error_message(),
                            message
                        );
                    }
                } else {
                    log::warn!("UI upgrade failed");
                };
            });
        })
        .is_err()
    {
        return;
    }
}

pub fn sync_ui() {
    let snapshot = state().clone();
    run_on_ui_thread(move |ui| snapshot.sync_ui(&ui));
}
