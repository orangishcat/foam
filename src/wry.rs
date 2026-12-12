use crate::embedded_webview::EmbeddedWebView;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

use ::wry::{
    Rect, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};
use slint::{ComponentHandle, winit_030::WinitWindowAccessor};

use crate::{AppWindow, DocumentUi, Screen, UiState, ui};

pub enum Source {
    Local(PathBuf),
    Remote(String),
}

#[derive(Default)]
struct Viewer {
    generation: u64,
    pending: Option<Source>,
    webview: Option<EmbeddedWebView>,
    local_path: Option<PathBuf>,
}

thread_local! {
    static VIEWER: RefCell<Viewer> = RefCell::default();
}

fn clear(viewer: &mut Viewer) {
    viewer.generation += 1;
    viewer.webview = None;
    viewer.pending = None;
    viewer.local_path = None;
}

/// Reset the viewer and invalidate outstanding downloads. Call on the UI thread.
pub fn reset() -> u64 {
    VIEWER.with(|viewer| {
        let mut viewer = viewer.borrow_mut();
        clear(&mut viewer);
        viewer.generation
    })
}

/// Queue a source only if it belongs to the current viewer. Call on the UI thread.
pub fn ready(ui: &AppWindow, generation: u64, source: Source) {
    if ui.global::<DocumentUi>().get_unsupported() {
        return ready_unsupported(ui, generation, source);
    }
    VIEWER.with(|viewer| {
        let mut viewer = viewer.borrow_mut();
        if viewer.generation == generation {
            viewer.pending = Some(source);
        }
    });
    update(ui);
}

fn ready_unsupported(ui: &AppWindow, generation: u64, source: Source) {
    let current = VIEWER.with(|viewer| {
        let mut viewer = viewer.borrow_mut();
        let current = viewer.generation == generation;
        if let (true, Source::Local(path)) = (current, &source) {
            viewer.local_path = Some(path.clone());
        }
        current
    });
    if !current {
        return;
    }
    let global = ui.global::<DocumentUi>();
    match source {
        Source::Local(_) => global.set_file_ready(true),
        Source::Remote(_) => {
            global.set_error("Could not download attachment for external opening.".into())
        }
    }
}

/// Local copy of the current document, if it has been downloaded. Call on the UI thread.
pub fn local_path() -> Option<PathBuf> {
    VIEWER.with(|viewer| viewer.borrow().local_path.clone())
}

pub fn init(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_update_document_webview(move || {
        if let Some(ui) = weak.upgrade() {
            update(&ui);
        }
    });
}

pub(crate) fn file_url(path: &Path) -> anyhow::Result<reqwest::Url> {
    let path = path.canonicalize()?;
    reqwest::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid document file path"))
}

fn update(ui: &AppWindow) {
    if ui.global::<UiState>().get_screen() != Screen::Document {
        // Don't keep a hidden WebKit view (and its processes) alive for a
        // screen nobody is looking at. Opening the document builds a new one.
        VIEWER.with(|viewer| clear(&mut viewer.borrow_mut()));
        return;
    }
    let bounds = Rect {
        position: LogicalPosition::new(ui.get_document_x() as f64, ui.get_document_y() as f64)
            .into(),
        size: LogicalSize::new(
            ui.get_document_width().max(0.0) as f64,
            ui.get_document_height().max(0.0) as f64,
        )
        .into(),
    };
    VIEWER.with(|viewer| {
        let mut viewer = viewer.borrow_mut();
        if let Some(source) = viewer.pending.take() {
            ui.window().with_winit_window(|window| {
                let builder = WebViewBuilder::new().with_bounds(bounds);
                let builder = match source {
                    Source::Remote(url) => {
                        match crate::account::active_account()
                            .map_err(|error| -> crate::api::schoology::RequestError {
                                error.into()
                            })
                            .and_then(|account| account.resource_headers(&url))
                        {
                            Ok(headers) => builder.with_url(url).with_headers(headers),
                            Err(error) => {
                                ui.global::<DocumentUi>().set_error(
                                    format!("Could not authenticate document request: {error}")
                                        .into(),
                                );
                                return;
                            }
                        }
                    }
                    Source::Local(path) => match file_url(&path) {
                        Ok(url) => builder.with_url(url.as_str()),
                        Err(error) => {
                            ui.global::<DocumentUi>().set_error(
                                format!("Could not open cached document: {error}").into(),
                            );
                            return;
                        }
                    },
                };
                match EmbeddedWebView::build(builder, window, bounds, true) {
                    Ok(webview) => viewer.webview = Some(webview),
                    Err(error) => ui
                        .global::<DocumentUi>()
                        .set_error(format!("Could not create document viewer: {error}").into()),
                }
            });
        }
        if let Some(webview) = &viewer.webview
            && let Err(error) = webview.set_bounds(bounds)
        {
            ui::show_error(format!("Updating document viewer failed: {error}"));
        }
    });
}
