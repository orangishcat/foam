//! macOS specifics: native webview edit actions and keeping Cmd+Q from
//! bypassing the shutdown path.

/// Route standard editing shortcuts to the webview while it owns the keyboard.
///
/// WebKit implements text editing through menu actions, but this app no longer
/// registers native menu accelerators. The local monitor sends the standard
/// editing selectors to the focused webview. It stays out of the way when the
/// Slint view is the first responder; those inputs are handled by the shared
/// shortcut router.
pub fn install_edit_shortcuts() {
    use std::{cell::RefCell, ptr::NonNull};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventType};

    thread_local! {
        static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    }

    MONITOR.with(|monitor| {
        if monitor.borrow().is_some() {
            return;
        }
        // The monitor outlives this call; keep its block alive with the
        // retained monitor object.
        let handler = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            let event = unsafe { event.as_ref() };
            if let NSEventType::KeyDown = unsafe { event.r#type() } {
                if unsafe { edit_action(event) } {
                    return std::ptr::null_mut();
                }
                // While a webview owns the keyboard, app-menu chords other
                // than Quit are consumed so the menu cannot act on them.
                if let Some(false) = unsafe { menu_shortcut(event) } {
                    return std::ptr::null_mut();
                }
            }
            event as *const NSEvent as *mut NSEvent
        });
        let installed = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
        };
        *monitor.borrow_mut() = installed;
    });
}

/// Return the key window's first responder when it is a view inside the Slint
/// content view, i.e. an embedded webview.
unsafe fn focused_webview() -> Option<objc2::rc::Retained<objc2_app_kit::NSView>> {
    use objc2::rc::Retained;
    use objc2::runtime::NSObjectProtocol;
    use objc2_app_kit::{NSApplication, NSView};
    use objc2_foundation::MainThreadMarker;

    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    let window = app.keyWindow()?;
    let responder = window.firstResponder()?;
    let content = window.contentView()?;
    if !responder.is_kind_of::<NSView>() {
        return None;
    }
    // SAFETY: the class check above guarantees this is an NSView.
    let responder = unsafe { Retained::cast::<NSView>(responder) };
    if std::ptr::eq(&*responder, &*content) || !(unsafe { responder.isDescendantOf(&content) }) {
        return None;
    }
    Some(responder)
}

/// Apply a Command-key editing shortcut to the focused webview. Returns
/// whether the event was consumed.
unsafe fn edit_action(event: &objc2_app_kit::NSEvent) -> bool {
    use objc2::sel;
    use objc2_app_kit::{NSApplication, NSEventModifierFlags};
    use objc2_foundation::MainThreadMarker;

    let modifiers = unsafe { event.modifierFlags() };
    let command = NSEventModifierFlags::NSEventModifierFlagCommand;
    let shift = NSEventModifierFlags::NSEventModifierFlagShift;
    let conflicting = NSEventModifierFlags::NSEventModifierFlagControl
        | NSEventModifierFlags::NSEventModifierFlagOption;
    if !modifiers.contains(command) || modifiers.intersects(conflicting) {
        return false;
    }
    let Some(characters) = (unsafe { event.charactersIgnoringModifiers() }) else {
        return false;
    };
    let shifted = modifiers.contains(shift);
    let action = match characters.to_string().to_lowercase().as_str() {
        "c" if !shifted => sel!(copy:),
        "x" if !shifted => sel!(cut:),
        "v" if !shifted => sel!(paste:),
        "a" if !shifted => sel!(selectAll:),
        "z" if shifted => sel!(redo:),
        "z" => sel!(undo:),
        _ => return false,
    };
    let Some(responder) = (unsafe { focused_webview() }) else {
        return false;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    unsafe { app.sendAction_to_from(action, Some(&responder), None) }
}

/// If the event matches a native menu key equivalent while a webview owns the
/// keyboard, return whether the item is Quit. Non-quit app-menu chords
/// (Hide, Hide Others, ...) are then consumed so they do not fire the menu.
unsafe fn menu_shortcut(event: &objc2_app_kit::NSEvent) -> Option<bool> {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;

    unsafe { focused_webview() }?;
    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    let menu = unsafe { app.mainMenu() }?;
    unsafe { menu_match(&menu, event) }
}

unsafe fn menu_match(menu: &objc2_app_kit::NSMenu, event: &objc2_app_kit::NSEvent) -> Option<bool> {
    use objc2::sel;
    use objc2_app_kit::NSEventModifierFlags;

    let relevant = NSEventModifierFlags::NSEventModifierFlagCommand
        | NSEventModifierFlags::NSEventModifierFlagShift
        | NSEventModifierFlags::NSEventModifierFlagOption
        | NSEventModifierFlags::NSEventModifierFlagControl;
    let event_modifiers = unsafe { event.modifierFlags() } & relevant;
    let characters = unsafe { event.charactersIgnoringModifiers() }?
        .to_string()
        .to_lowercase();
    unsafe {
        for item in menu.itemArray() {
            if let Some(submenu) = item.submenu() {
                if let Some(quit) = menu_match(&submenu, event) {
                    return Some(quit);
                }
                continue;
            }
            let key = item.keyEquivalent().to_string().to_lowercase();
            if key.is_empty() || key != characters {
                continue;
            }
            if item.keyEquivalentModifierMask() & relevant != event_modifiers {
                continue;
            }
            return Some(matches!(
                item.action(),
                Some(action) if action == sel!(terminate:) || action == sel!(foamQuit:)
            ));
        }
    }
    None
}

pub mod macos_quit {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, sel};
    use objc2_app_kit::{NSApplication, NSMenu};
    use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol};

    declare_class!(
        pub struct QuitTarget;

        unsafe impl ClassType for QuitTarget {
            type Super = NSObject;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "FoamQuitTarget";
        }

        impl DeclaredClass for QuitTarget {}
        unsafe impl NSObjectProtocol for QuitTarget {}

        unsafe impl QuitTarget {
            #[method(foamQuit:)]
            fn quit(&self, _sender: Option<&AnyObject>) {
                if let Err(error) = slint::quit_event_loop() {
                    log::error!("Could not request shutdown: {error}");
                }
            }
        }
    );

    fn redirect_quit(menu: &NSMenu, target: &QuitTarget) -> bool {
        // AppKit objects are accessed on the main thread. The caller retains
        // target throughout the event loop because menu item targets are weak.
        unsafe {
            for item in menu.itemArray() {
                if matches!(item.action(), Some(action) if action == sel!(terminate:) || action == sel!(foamQuit:))
                {
                    item.setTarget(Some(target));
                    item.setAction(Some(sel!(foamQuit:)));
                    return true;
                }
                if let Some(submenu) = item.submenu()
                    && redirect_quit(&submenu, target)
                {
                    return true;
                }
            }
        }
        false
    }

    pub fn new_target() -> Retained<QuitTarget> {
        let mtm = MainThreadMarker::new().expect("must run on the main thread");
        unsafe { msg_send_id![super(mtm.alloc().set_ivars(())), init] }
    }

    pub fn on_focus(target: &Retained<QuitTarget>) {
        let mtm = MainThreadMarker::new().expect("must run on the main thread");
        let callback_target = target.clone();
        // Slint creates/activates its Muda menu while processing window focus.
        // The window-event hook runs before that processing, so defer until
        // the event has propagated. Repeat on focus to handle menu replacement.
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let app = NSApplication::sharedApplication(mtm);
            let installed = unsafe { app.mainMenu() }
                .is_some_and(|menu| redirect_quit(&menu, &callback_target));
            if !installed {
                log::error!("Could not find the native macOS Quit menu item");
            }
        });
    }
}

/// Refresh the Quit-menu redirection on every window focus event. The target
/// is created once and retained for the lifetime of the main thread because
/// menu item targets are weak references.
pub fn on_focus() {
    use std::cell::OnceCell;

    use objc2::rc::Retained;

    thread_local! {
        static TARGET: OnceCell<Retained<macos_quit::QuitTarget>> = const { OnceCell::new() };
    }
    TARGET.with(|target| {
        macos_quit::on_focus(target.get_or_init(macos_quit::new_target));
    });
}
