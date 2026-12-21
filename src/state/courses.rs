use crate::state::state::State;
use crate::{
    AppWindow, CourseItem, CourseTab, CoursesUi, MaterialItem,
    Screen::{self},
    ScreenMenuItem, UiState, database,
    error::HandleError,
    filesystem,
    state::{state::menu_item, top_bar::refresh_file_view},
    thread_manager,
    types::course::Course,
    ui::{self},
};
use anyhow;
use rusqlite::params;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{
    collections::HashSet,
    io,
    sync::{LazyLock, Mutex},
};

static REFRESHING_FOLDERS: LazyLock<Mutex<HashSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

struct FolderRefreshGuard((String, String));

impl Drop for FolderRefreshGuard {
    fn drop(&mut self) {
        REFRESHING_FOLDERS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.0);
    }
}

impl State for CourseState {
    fn sync_ui(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let courses = database::from_sql::<Course>(
        "SELECT * FROM courses ORDER BY course_order, course_title COLLATE NATURAL_ORDER, section_title COLLATE NATURAL_ORDER"
            .to_owned(),
        &[],
    )?;
        let items = courses
            .iter()
            .map(|course| CourseItem {
                id: (&course.course_id).into(),
                title: (&course.course_title).into(),
                section: (&course.section_title).into(),
                code: (&course.section_code).into(),
                period: course.period.clone().unwrap_or("".to_string()).into(),
                hidden: course.hidden,
                icon: Default::default(),
            })
            .collect::<Vec<_>>();
        let global = ui.global::<CoursesUi>();
        let selected_id = global.get_selected_course().id;
        let selected = items
            .iter()
            .find(|item| item.id == selected_id)
            .cloned()
            .unwrap_or_default();
        global.set_period_character_count(
            items
                .iter()
                .map(|item| item.period.chars().count() as i32)
                .max()
                .unwrap_or(0)
                .max(1),
        );
        global.set_courses(ModelRc::new(VecModel::from(items)));
        global.set_selected_course(selected);
        refresh_file_view(ui);
        for course in courses.into_iter() {
            Self::course_item_image(course.course_id, course.logo_img_src);
        }
        Ok(())
    }
    fn menu_items(&self, ui: &AppWindow) -> Vec<ScreenMenuItem> {
        let global = ui.global::<CoursesUi>();
        let show_hidden = global.get_show_hidden();
        let selected = global.get_selected_course();
        let has_selection = !selected.id.is_empty();
        let courses = global.get_courses();
        let selected_index = (0..courses.row_count()).find(|&index| {
            courses
                .row_data(index)
                .is_some_and(|course| course.id == selected.id)
        });
        let visible = |index: usize| {
            courses
                .row_data(index)
                .is_some_and(|course| show_hidden || !course.hidden)
        };
        let can_move_up = selected_index
            .is_some_and(|index| (0..index).any(|index| visible(index)));
        let can_move_down = selected_index.is_some_and(|index| {
            ((index + 1)..courses.row_count()).any(|index| visible(index))
        });
        vec![
            menu_item(
                if show_hidden {
                    "Hide hidden courses"
                } else {
                    "Show hidden courses"
                },
                &["H"],
                true,
            ),
            menu_item("Refresh courses", &["Control", "R"], true),
            menu_item("View course", &["V"], has_selection),
            menu_item(
                if selected.hidden {
                    "Show course"
                } else {
                    "Hide course"
                },
                &["D"],
                has_selection,
            ),
            menu_item("Move course up", &["Shift", "UpArrow"], has_selection && can_move_up),
            menu_item(
                "Move course down",
                &["Shift", "DownArrow"],
                has_selection && can_move_down,
            ),
            menu_item("Unselect course", &["Escape"], has_selection),
        ]
    }
}

#[derive(Clone, Default)]
pub struct CourseState {}

impl CourseState {
    fn reorder_course(ui: &AppWindow, from: i32, to: i32) {
        let global = ui.global::<CoursesUi>();
        let model = global.get_courses();
        let mut items: Vec<CourseItem> = (0..model.row_count())
            .filter_map(|index| model.row_data(index))
            .collect();
        if from < 0 || from as usize >= items.len() {
            return;
        }
        let target = to.clamp(0, items.len() as i32 - 1) as usize;
        if from as usize == target {
            return;
        }
        let item = items.remove(from as usize);
        items.insert(target, item);
        database::bulk_execute(
            "UPDATE courses SET course_order = ? WHERE course_id = ?".to_owned(),
            items
                .iter()
                .enumerate()
                .map(|(order, item)| (order as i64, item.id.to_string()))
                .collect(),
        )
        .inspect(|_| log::debug!("Reordered course {from} to {to}"))
        .handle_err("Saving course order failed")
        .ok();
        global.set_courses(ModelRc::new(VecModel::from(items)));
    }

    pub fn init_ui(&self, ui: &AppWindow) {
        let global = ui.global::<CoursesUi>();
        global.on_drag_data(|index| {
            slint::SharedString::from(format!("foam-course-index:{index}")).into()
        });
        global.on_drag_index(|data| {
            data.plain_text()
                .ok()
                .and_then(|text| {
                    text.strip_prefix("foam-course-index:")
                        .and_then(|index| index.parse().ok())
                })
                .unwrap_or(-1)
        });
        let weak = ui.as_weak();
        global.on_refresh_courses(move || {
            if weak.upgrade().is_some() {
                Self::refresh_courses();
            }
        });
        let weak = ui.as_weak();
        global.on_reorder(move |from, to| {
            let Some(ui) = weak.upgrade() else { return };
            Self::reorder_course(&ui, from, to);
        });
        let weak = ui.as_weak();
        global.on_move_selected_course(move |delta| {
            let Some(ui) = weak.upgrade() else { return };
            let global = ui.global::<CoursesUi>();
            let selected_id = global.get_selected_course().id;
            if selected_id.is_empty() || delta == 0 {
                return;
            }
            let model = global.get_courses();
            let show_hidden = global.get_show_hidden();
            let Some(from) = (0..model.row_count()).find(|&index| {
                model
                    .row_data(index)
                    .is_some_and(|course| course.id == selected_id)
            }) else {
                return;
            };
            let target = if delta < 0 {
                (0..from).rev().find(|&index| {
                    model
                        .row_data(index)
                        .is_some_and(|course| show_hidden || !course.hidden)
                })
            } else {
                ((from + 1)..model.row_count()).find(|&index| {
                    model
                        .row_data(index)
                        .is_some_and(|course| show_hidden || !course.hidden)
                })
            };
            let Some(target) = target else { return };
            Self::reorder_course(&ui, from as i32, target as i32);
        });
        global.on_toggle_hidden(move |id| {
            database::execute(
                "UPDATE courses SET hidden = NOT hidden WHERE course_id = ?".to_owned(),
                params![id.to_string()],
            )
            .inspect(|_| log::debug!("Toggled hidden state for course with id {}", id))
            .handle_err("Toggling course hidden state failed")
            .ok();
            ui::sync_ui();
        });
        let weak = ui.as_weak();
        global.on_set_period(move |id, value| {
            let Some(ui) = weak.upgrade() else {
                return value;
            };
            let model = ui.global::<CoursesUi>().get_courses();
            let Some(index) = (0..model.row_count())
                .find(|&index| model.row_data(index).is_some_and(|item| item.id == id))
            else {
                return value;
            };
            let Some(mut item) = model.row_data(index) else {
                return value;
            };
            let period: String = value.chars().take(15).collect();
            if period != item.period.as_str() {
                match database::execute(
                    "UPDATE courses SET period = ? WHERE course_id = ?".to_owned(),
                    params![period, id.to_string()],
                ) {
                    Ok(_) => {
                        item.period = period.into();
                        model.set_row_data(index, item.clone());
                        ui.global::<CoursesUi>().set_period_character_count(
                            (0..model.row_count())
                                .filter_map(|index| model.row_data(index))
                                .map(|item| item.period.chars().count() as i32)
                                .max()
                                .unwrap_or(0),
                        );
                    }
                    Err(err) => {
                        ui::show_error(format!("Saving course period failed: {err}"))
                    }
                }
            }
            item.period
        });
    }

    pub fn course_title(ui: &AppWindow, id: &str) -> slint::SharedString {
        let courses = ui.global::<CoursesUi>().get_courses();
        (0..courses.row_count())
            .filter_map(|index| courses.row_data(index))
            .find(|course| course.id == id)
            .map(|course| course.title)
            .unwrap_or_else(|| {
                crate::types::course::course(id)
                    .ok()
                    .flatten()
                    .map(|course| course.course_title.into())
                    .unwrap_or_else(|| id.into())
            })
    }

    pub(crate) fn course_tab_image(course: String) {
        (|| -> anyhow::Result<Option<slint::Image>> {
            let Some(url) = database::from_sql_map(
                "SELECT logo_img_src FROM courses WHERE course_id = ?".into(),
                params![course],
                |row| Ok(row.get::<_, String>(0)?),
            )?
            .into_iter()
            .next()
            .filter(|url| !url.trim().is_empty()) else {
                return Ok(None);
            };
            let course_id = course.to_owned();
            filesystem::asset_as_slint_img(&url, "", move |ui, result| match result {
                Ok(img) => {
                    let tabs = ui.global::<CoursesUi>().get_tabs();
                    if let Some(index) = (0..tabs.row_count()).find(|&index| {
                        tabs.row_data(index)
                            .is_some_and(|tab| tab.course_id == course_id)
                    }) && let Some(mut tab) = tabs.row_data(index)
                    {
                        tab.image = img;
                        tabs.set_row_data(index, tab);
                    } else {
                        log::warn!("Failed to set row data: {}", tabs.row_count());
                    }
                }
                Err(err) => {
                    ui::show_error(format!("Failed to load course tab image: {err}"))
                }
            });
            Ok(None)
        })()
        .handle_err("Failed to spawn task")
        .ok();
    }

    fn course_item_image(course_id: String, icon_url: String) {
        filesystem::asset_as_slint_img(&icon_url, "", move |ui, result| match result {
            Ok(img) => {
                let tabs = ui.global::<CoursesUi>().get_courses();
                if let Some(index) = (0..tabs.row_count())
                    .find(|&index| tabs.row_data(index).is_some_and(|tab| tab.id == course_id))
                    && let Some(mut tab) = tabs.row_data(index)
                {
                    tab.icon = img.clone();
                    tabs.set_row_data(index, tab);
                } else {
                    log::warn!("Failed to set row data: {}", tabs.row_count());
                }
                let global = ui.global::<CoursesUi>();
                if global.get_selected_course().id == course_id {
                    let mut selected = global.get_selected_course();
                    selected.icon = img;
                    global.set_selected_course(selected);
                }
            }
            Err(err) => ui::show_error(format!("Failed to load course item image: {err}")),
        });
    }

    pub fn ensure_course_tab(
        ui: &AppWindow,
        course: &str,
        icon: Option<slint::Image>,
    ) -> anyhow::Result<usize> {
        let global = ui.global::<CoursesUi>();
        let tabs = global.get_tabs();
        if let Some(index) = (0..tabs.row_count()).find(|&index| {
            tabs.row_data(index)
                .is_some_and(|tab| tab.course_id == course)
        }) {
            return Ok(index);
        }
        let model = tabs
            .as_any()
            .downcast_ref::<VecModel<CourseTab>>()
            .ok_or_else(|| io::Error::other("Course tabs are unavailable"))?;

        model.push(CourseTab {
            course_id: course.into(),
            title: Self::course_title(ui, course),
            image: icon.unwrap_or_else(|| {
                Self::course_tab_image(course.to_string());
                Default::default()
            }),
            ..Default::default()
        });

        let index = model.row_count() - 1;
        global.set_active_tab(index as i32);
        global.set_course_id(course.into());
        global.set_folder_id("".into());
        refresh_file_view(ui);
        Ok(index)
    }

    pub fn show_assignment(ui: &AppWindow, course: &str, id: &str) -> anyhow::Result<()> {
        let parent = database::from_sql_map(
        "SELECT parent_id FROM materials WHERE course_id = ? AND type = 'assignment' AND material_id = ?".into(),
        params![course, id],
        |row| Ok(row.get::<_, String>(0)?),
    )?
    .into_iter()
    .next()
    .ok_or_else(|| io::Error::other("Assignment material no longer exists"))?;
        let root = Self::root_folder(course)?;
        let index = Self::ensure_course_tab(ui, course, None)?;
        let global = ui.global::<CoursesUi>();
        global.set_active_tab(index as i32);
        global.set_course_id(course.into());
        global.set_folder_id(if parent == root {
            "".into()
        } else {
            parent.into()
        });
        refresh_file_view(ui);
        let tabs = global.get_tabs();
        if let Some(mut tab) = tabs.row_data(index) {
            tab.assignment_id = id.into();
            tab.document_id = "".into();
            tabs.set_row_data(index, tab);
        }

        Ok(())
    }

    pub fn close_tab(ui: &AppWindow, index: i32) {
        let global = ui.global::<CoursesUi>();
        let tabs = global.get_tabs();
        let Some(model) = tabs.as_any().downcast_ref::<VecModel<CourseTab>>() else {
            return;
        };
        let Ok(row) = usize::try_from(index) else {
            return;
        };
        if row >= model.row_count() {
            return;
        }
        let active = global.get_active_tab();
        let showing_tab = matches!(
            ui.global::<UiState>().get_screen(),
            Screen::Materials | Screen::Assignment | Screen::Document
        );
        ui.global::<UiState>().set_focused_sidebar_item(-1);
        model.remove(row);
        if model.row_count() == 0 {
            global.set_active_tab(-1);
            global.set_course_id("".into());
            global.set_folder_id("".into());
            if showing_tab {
                ui.global::<UiState>().set_screen(Screen::Courses);
            }
        } else if active == index {
            let next = row.min(model.row_count() - 1) as i32;
            if showing_tab {
                Self::select_tab(ui, next);
            } else {
                global.set_active_tab(next);
            }
        } else if active > index {
            global.set_active_tab(active - 1);
        }
    }

    pub fn select_tab(ui: &AppWindow, index: i32) {
        let global = ui.global::<CoursesUi>();
        let Some(tab) = usize::try_from(index)
            .ok()
            .and_then(|index| global.get_tabs().row_data(index))
        else {
            return;
        };
        global.set_active_tab(index);
        global.set_course_id(tab.course_id.clone());
        global.set_folder_id(tab.folder_id);
        global.set_folder_title(tab.folder_title);
        global.set_parent_title(tab.parent_title);
        global.set_browser_error(tab.browser_error);
        global.set_materials(tab.materials);
        global.set_parent_materials(tab.parent_materials);
        if !tab.document_id.is_empty() {
            ui.global::<crate::DocumentUi>()
                .invoke_open(tab.course_id, tab.document_id);
        } else if tab.assignment_id.is_empty() {
            ui.global::<UiState>().set_screen(Screen::Materials);
            Self::refresh_folder_if_stale(ui);
        } else {
            ui.global::<crate::AssignmentUi>()
                .invoke_open(tab.course_id, tab.assignment_id);
        }
    }

    pub fn course_folders(ui: &AppWindow) -> Vec<MaterialItem> {
        let model = ui.global::<CoursesUi>().get_courses();
        (0..model.row_count())
            .filter_map(|index| model.row_data(index))
            .filter(|course| !course.hidden)
            .map(|course| MaterialItem {
                course_id: course.id,
                id: "".into(),
                title: course.title,
                kind: "course".into(),
                icon_color: slint::Color::default(),
            })
            .collect()
    }

    pub fn root_folder(course: &str) -> anyhow::Result<String> {
        Ok(database::from_sql_map(
        "SELECT material_id FROM materials WHERE course_id = ? AND type = 'folder' AND parent_id = ''".into(),
        params![course],
        |row| Ok(row.get::<_, String>(0)?),
    )?.into_iter().next().unwrap_or_else(|| "0".into()))
    }

    fn folder_needs_refresh(course: &str, folder: &str) -> anyhow::Result<bool> {
        let Some(last_updated) = database::from_sql_map(
            "SELECT last_updated FROM materials
             WHERE course_id = ? AND type = 'folder' AND material_id = ?"
                .into(),
            params![course, folder],
            |row| Ok(row.get::<_, Option<String>>(0)?),
        )?
        .into_iter()
        .next()
        .flatten() else {
            return Ok(true);
        };
        let Ok(updated) = chrono::DateTime::parse_from_rfc3339(&last_updated) else {
            return Ok(true);
        };
        Ok(
            chrono::Utc::now().signed_duration_since(updated.with_timezone(&chrono::Utc))
                > chrono::Duration::weeks(1),
        )
    }

    /// Refresh the folder currently open in the UI when its cached scrape is stale.
    pub fn refresh_folder_if_stale(ui: &AppWindow) {
        let Some((course, folder_id)) = Self::current_folder(ui) else {
            return;
        };
        match Self::folder_needs_refresh(&course, &folder_id) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                ui::show_error(format!("Checking folder freshness failed: {error}"));
                return;
            }
        }
        Self::spawn_folder_refresh(course, folder_id);
    }

    /// Rescrape course metadata from Schoology without touching materials or grades.
    pub fn refresh_courses() {
        let result = thread_manager::spawn_thread("refresh courses", move || {
            match crate::account::active_account().and_then(|account| account.refresh_courses()) {
                Ok(()) => {
                    log::info!("Refreshed courses");
                    ui::sync_ui();
                }
                Err(error) => ui::show_error(format!("Refreshing courses failed: {error}")),
            }
        });
        if let Err(error) = result {
            ui::show_error(format!("Starting course refresh failed: {error}"));
        }
    }

    /// Refresh the active folder of the course open in the UI, regardless of staleness.
    pub fn refresh_active_folder(ui: &AppWindow) {
        let [course, folder] = {
            let cui = ui.global::<CoursesUi>();
            [
                cui.get_course_id().to_string(),
                cui.get_folder_id().to_string(),
            ]
        };
        if course.is_empty() || folder.is_empty() {
            return;
        }
        Self::spawn_folder_refresh(course, folder);
    }

    fn current_folder(ui: &AppWindow) -> Option<(String, String)> {
        let global = ui.global::<CoursesUi>();
        let course = global.get_course_id().to_string();
        if course.is_empty() {
            return None;
        }
        let folder = global.get_folder_id().to_string();
        let folder_id = if folder.is_empty() {
            match Self::root_folder(&course) {
                Ok(folder) => folder,
                Err(error) => {
                    ui::show_error(format!("Resolving course root folder failed: {error}"));
                    return None;
                }
            }
        } else {
            folder
        };
        Some((course, folder_id))
    }

    fn spawn_folder_refresh(course: String, folder_id: String) {
        let key = (course.clone(), folder_id.clone());
        {
            let mut refreshing = REFRESHING_FOLDERS
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !refreshing.insert(key.clone()) {
                return;
            }
        }
        let thread_course = course;
        let thread_folder = folder_id;
        let thread_key = key.clone();
        let result = thread_manager::spawn_thread("refresh folder", move || {
            let _guard = FolderRefreshGuard(thread_key);
            let result = crate::account::active_account()
                .and_then(|account| account.refresh_folder(&thread_course, &thread_folder));
            match result {
                Ok(()) => {
                    log::info!("Refreshed folder {thread_folder} in course {thread_course}");
                    ui::run_on_ui_thread(move |ui| {
                        let global = ui.global::<CoursesUi>();
                        let current_course = global.get_course_id().to_string();
                        let current_folder = global.get_folder_id().to_string();
                        let current_folder = if current_folder.is_empty() {
                            Self::root_folder(&current_course).unwrap_or_default()
                        } else {
                            current_folder
                        };
                        if current_course == thread_course && current_folder == thread_folder {
                            refresh_file_view(&ui);
                        }
                    });
                }
                Err(error) => ui::show_error(format!(
                    "Refreshing folder {thread_folder} in course {thread_course} failed: {error}"
                )),
            }
        });
        if let Err(error) = result {
            REFRESHING_FOLDERS
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&key);
            ui::show_error(format!("Starting folder refresh failed: {error}"));
        }
    }

    pub fn folder_metadata(course: &str, folder: &str) -> anyhow::Result<(String, String)> {
        database::from_sql_map(
        "SELECT title, parent_id FROM materials WHERE course_id = ? AND material_id = ? AND type = 'folder'".into(),
        params![course, folder],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?.into_iter().next().ok_or_else(|| io::Error::other("Folder no longer exists: {folder}").into())
    }

    pub fn children(
        ui: &AppWindow,
        course: &str,
        folder: &str,
    ) -> anyhow::Result<Vec<MaterialItem>> {
        let mut items = database::from_sql_map(
        "SELECT material_id, title, type FROM materials WHERE course_id = ? AND parent_id = ? ORDER BY type != 'folder', title COLLATE NATURAL_ORDER, material_id".into(),
        params![course, folder],
        |row| {
            let id: String = row.get(0)?;
            let title: String = row.get(1)?;
            let kind: String = row.get(2)?;
            Ok(MaterialItem {
                course_id: course.into(),
                id: id.into(),
                title: title.into(),
                kind: kind.into(),
                icon_color: slint::Color::default(),
            })
        },
    )?;
        for item in &mut items {
            if item.kind == "assignment" {
                item.icon_color = ui::grade_color(ui, course, &item.id);
            }
        }
        Ok(items)
    }
}
