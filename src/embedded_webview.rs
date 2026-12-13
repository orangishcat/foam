//! Wry child views with platform focus and visibility lifecycle management.
use slint::winit_030::winit::window::Window;
#[cfg(not(target_os = "linux"))]
use slint::winit_030::winit::window::WindowId;
use std::{cell::Cell, ops::Deref, rc::Rc};
use wry::{Rect, WebView, WebViewBuilder};

#[cfg(not(target_os = "linux"))]
struct FocusView {
    parent: WindowId,
    webview: std::rc::Weak<WebView>,
}

#[cfg(not(target_os = "linux"))]
thread_local! {
    static FOCUS_VIEWS: std::cell::RefCell<Vec<FocusView>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Return keyboard focus from any live webviews in `parent` to the Slint
/// window. Native clicks inside a webview focus it without reaching winit;
/// a click on Slint content is the signal to hand focus back.
#[cfg(not(target_os = "linux"))]
pub(crate) fn release_focus(parent: WindowId) {
    let webviews = FOCUS_VIEWS.with(|slot| {
        let mut views = slot.borrow_mut();
        views.retain(|view| view.webview.strong_count() > 0);
        views
            .iter()
            .filter(|view| view.parent == parent)
            .filter_map(|view| view.webview.upgrade())
            .collect::<Vec<_>>()
    });
    for webview in webviews {
        if let Err(error) = webview.focus_parent() {
            log::warn!("Could not return keyboard focus to the app window: {error}");
        }
    }
}

pub(crate) struct EmbeddedWebView {
    // Fields drop in declaration order: unregister before destroying WebKit.
    #[cfg(target_os = "linux")]
    focus: crate::platform::webview_focus::Registration,
    inner: Rc<WebView>,
    visible: Cell<bool>,
}

impl EmbeddedWebView {
    pub fn build(
        builder: WebViewBuilder<'_>,
        parent: &Window,
        bounds: Rect,
        visible: bool,
    ) -> wry::Result<Self> {
        let builder = builder
            .with_bounds(bounds)
            .with_visible(visible)
            .with_focused(false);
        let inner = Rc::new(builder.build_as_child(parent)?);
        // Wry 0.57 records its X11 container after its initial hide call.
        #[cfg(target_os = "linux")]
        if !visible {
            inner.set_visible(false)?;
        }
        #[cfg(target_os = "linux")]
        let focus =
            crate::platform::webview_focus::Registration::new(&inner, parent, bounds, visible)?;
        #[cfg(not(target_os = "linux"))]
        FOCUS_VIEWS.with(|slot| {
            slot.borrow_mut().push(FocusView {
                parent: parent.id(),
                webview: Rc::downgrade(&inner),
            });
        });
        Ok(Self {
            #[cfg(target_os = "linux")]
            focus,
            inner,
            visible: Cell::new(visible),
        })
    }

    pub fn set_visible(&self, visible: bool) -> wry::Result<()> {
        if visible == self.visible.get() {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        if !visible {
            self.focus.set_visible(false);
        }
        self.inner.set_visible(visible)?;
        self.visible.set(visible);
        #[cfg(target_os = "linux")]
        if visible {
            self.focus.set_visible(true);
        }
        Ok(())
    }

    pub fn set_bounds(&self, bounds: Rect) -> wry::Result<()> {
        self.inner.set_bounds(bounds)?;
        #[cfg(target_os = "linux")]
        self.focus.set_bounds(bounds);
        Ok(())
    }

    #[allow(dead_code)]
    pub fn focus(&self) -> wry::Result<()> {
        #[cfg(target_os = "linux")]
        self.focus.focus();
        #[cfg(not(target_os = "linux"))]
        self.inner.focus()?;
        Ok(())
    }
}

impl Deref for EmbeddedWebView {
    type Target = WebView;
    fn deref(&self) -> &WebView {
        &self.inner
    }
}
