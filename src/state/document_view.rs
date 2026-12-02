use std::io;

use crate::wry::{self, Source, ready};
use rusqlite::params;
use slint::{ComponentHandle, Model};

use super::assignment_view::assignment_menu_items;
use super::attachment_view::{self, is_office_document, wry_supported};
use crate::ScreenMenuItem;
use crate::{
    AppWindow, CoursesUi, DocumentUi, Screen, UiState, database, filesystem,
    state::{courses::CourseState, state::State, top_bar::refresh_file_view},
    types::material::Material,
    ui,
};
use anyhow;

#[derive(Clone, Default)]
pub struct DocumentViewerState {}

impl State for DocumentViewerState {
    fn sync_ui(&self, ui: &AppWindow) -> anyhow::Result<()> {
        wry::init(ui);
        Ok(())
    }

    fn menu_items(&self, ui: &AppWindow) -> Vec<ScreenMenuItem> {
        assignment_menu_items(ui)
    }
}

impl DocumentViewerState {
    pub fn open(ui: &AppWindow, course: &str, id: &str) -> anyhow::Result<()> {
        let (parent, material, canon_course_id) = database::from_sql_map(
            "SELECT m.parent_id, m.data, m.course_id
         FROM materials m LEFT JOIN courses c ON c.course_id = m.course_id
         WHERE m.type = 'document' AND m.material_id = ?2
         AND (m.course_id = ?1 OR EXISTS (
             SELECT 1 FROM json_each(c.aliases) WHERE value = ?1
         ))"
            .into(),
            params![course, id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::other("Document no longer exists"))?;
        let Material::Document(document) = serde_json::from_str(&material)? else {
            return Err(io::Error::other("Invalid document data").into());
        };
        let attachment = document
            .attachments
            .files
            .file
            .iter()
            .find(|file| !file.download_path.is_empty());
        let url = attachment
            .map(|file| file.download_path.clone())
            .unwrap_or(document.url);
        if url.trim().is_empty() {
            return Err(io::Error::other("Document has no resource URL").into());
        }
        let extension = attachment
            .map(|file| {
                if !file.extension.is_empty() {
                    file.extension.clone()
                } else {
                    std::path::Path::new(&file.filename)
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .unwrap_or_default()
                        .to_owned()
                }
            })
            .unwrap_or_default();
        let unsupported = attachment.is_some() && !wry_supported(&extension);
        let course_id = canon_course_id.as_str();
        let index = CourseState::ensure_course_tab(ui, course_id, None)?;
        let courses = ui.global::<CoursesUi>();
        courses.set_active_tab(index as i32);
        courses.set_course_id(course_id.into());
        courses.set_folder_id(if parent == CourseState::root_folder(course_id)? {
            "".into()
        } else {
            parent.into()
        });
        let tabs = courses.get_tabs();
        if let Some(mut tab) = tabs.row_data(index) {
            tab.document_id = id.into();
            tab.assignment_id = "".into();
            tabs.set_row_data(index, tab);
        }
        let global = ui.global::<DocumentUi>();
        global.set_id(id.into());
        global.set_title(document.title.into());
        global.set_error("".into());
        global.set_unsupported(unsupported);
        global.set_extension(
            extension
                .trim_start_matches('.')
                .to_ascii_lowercase()
                .into(),
        );
        global.set_is_office_document(is_office_document(&extension));
        global.set_file_ready(false);
        ui.global::<UiState>().set_screen(Screen::Document);
        refresh_file_view(ui);
        let generation = wry::reset();
        if attachment.is_some_and(|file| {
            file.filesize > 0 && file.filesize as u64 > crate::config::config().max_attachment_bytes
        }) {
            ready(ui, generation, Source::Remote(url));
            return Ok(());
        }
        let remote = url.clone();
        let weak = ui.as_weak();
        filesystem::asset_from_url(&url, &extension, move |result| {
            let source = match result {
                Ok(path) => Source::Local(path),
                Err(_) => Source::Remote(remote),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| ready(&ui, generation, source));
        });
        Ok(())
    }

    fn open_local(ui: &AppWindow, reveal: bool) {
        let Some(path) = wry::local_path() else {
            return;
        };
        if let Err(error) = attachment_view::open_path(&path, reveal) {
            ui.global::<DocumentUi>()
                .set_error(format!("Could not open document: {error}").into());
        }
    }

    pub fn init_ui(&self, ui: &AppWindow) {
        wry::init(ui);
        let weak = ui.as_weak();
        ui.global::<DocumentUi>().on_open(move |course, id| {
            if let Some(ui) = weak.upgrade()
                && let Err(error) = Self::open(&ui, &course, &id)
            {
                ui::show_error(format!("Opening document failed: {error}"));
                wry::reset();
                ui.global::<DocumentUi>()
                    .set_error(error.to_string().into());
            }
        });
        let global = ui.global::<DocumentUi>();
        global.on_open_libreoffice_link(|| {
            attachment_view::open_browser("https://www.libreoffice.org/")
        });
        let weak = ui.as_weak();
        global.on_open_external(move || {
            if let Some(ui) = weak.upgrade() {
                Self::open_local(&ui, false);
            }
        });
        let weak = ui.as_weak();
        global.on_reveal_file(move || {
            if let Some(ui) = weak.upgrade() {
                Self::open_local(&ui, true);
            }
        });
    }
}
