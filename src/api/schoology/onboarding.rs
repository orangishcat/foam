use crate::embedded_webview::EmbeddedWebView;
use std::{cell::RefCell, io, time::Duration};

use slint::{ComponentHandle, winit_030::WinitWindowAccessor};
use wry::{
    Rect, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::{
    AppWindow, OnboardingUi, Screen, UiState, account::Account,
    api::schoology::account::SchoologyAccountConfig, error::HandleError,
};

#[cfg(target_os = "windows")]
use crate::ui;

#[derive(Default)]
struct Onboarding {
    webview: Option<EmbeddedWebView>,
    account: SchoologyAccountConfig,
    url: String,
}

thread_local! { static FLOW: RefCell<Onboarding> = RefCell::default(); }

pub fn init(ui: &AppWindow) {
    super::session::init(ui);
    #[cfg(target_os = "windows")]
    ui.on_focus_onboarding_input(focus_input);
    if crate::account::active_account().is_err() {
        ui.global::<UiState>().set_screen(Screen::Onboarding);
    }
    let weak = ui.as_weak();
    ui.on_update_onboarding_webview(move || {
        if let Some(ui) = weak.upgrade() {
            update(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.global::<OnboardingUi>().on_previous(move || {
        if let Some(ui) = weak.upgrade() {
            let flow = ui.global::<OnboardingUi>();
            if flow.get_busy() {
                return;
            }
            flow.set_step((flow.get_step() - 1).max(0));
            flow.set_error("".into());
            update(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.global::<OnboardingUi>().on_next(move || {
        if let Some(ui) = weak.upgrade()
            && let Err(error) = next(&ui)
        {
            ui.global::<OnboardingUi>()
                .set_error(error.to_string().into());
        }
    });
}

#[cfg(target_os = "windows")]
pub fn focus_input() {
    FLOW.with(|flow| {
        // SetFocus may synchronously deliver events while the flow is updating.
        if let Ok(flow) = flow.try_borrow()
            && let Some(webview) = &flow.webview
            && let Err(error) = webview.focus_parent()
        {
            ui::show_error(format!(
                "Could not return keyboard focus to onboarding input: {error}"
            ));
        }
    });
}

fn update(ui: &AppWindow) {
    let step = ui.global::<OnboardingUi>().get_step();
    let visible =
        ui.global::<UiState>().get_screen() == Screen::Onboarding && (2..=3).contains(&step);
    let bounds = Rect {
        position: LogicalPosition::new(ui.get_onboarding_x() as f64, ui.get_onboarding_y() as f64)
            .into(),
        size: LogicalSize::new(
            ui.get_onboarding_width().max(0.0) as f64,
            ui.get_onboarding_height().max(0.0) as f64,
        )
        .into(),
    };
    let result = FLOW.with(|flow| -> wry::Result<()> {
        let mut flow = flow.borrow_mut();
        #[cfg(target_os = "linux")]
        if crate::platform::webview_diagnostics::enabled() {
            log::info!(target: "foam::webview", "onboarding update: step={step} visible={visible} bounds={bounds:?} exists={}", flow.webview.is_some());
        }
        if visible {
            let url = match step {
                2 => format!("https://{}.schoology.com", flow.account.subdomain),
                3 => format!("https://{}.schoology.com/calendar", flow.account.subdomain),
                _ => "about:blank".into(),
            };
            if flow.webview.is_none() {
                ui.window()
                    .with_winit_window(|window| {
                        flow.webview = Some(super::session::with_context(|context| {
                            let builder = WebViewBuilder::new_with_web_context(context)
                                .with_bounds(bounds);
                            #[cfg(target_os = "linux")]
                            let builder = crate::platform::webview_diagnostics::decorate(
                                builder, &url,
                            );
                            #[cfg(not(target_os = "linux"))]
                            let builder = builder.with_url(&url);
                            EmbeddedWebView::build(builder, window, bounds, true)
                        })?);
                        #[cfg(target_os = "linux")]
                        crate::platform::webview_diagnostics::attach(flow.webview.as_ref().unwrap());
                        Ok::<_, wry::Error>(())
                    })
                    .transpose()?;
            } else if flow.url != url {
                #[cfg(target_os = "linux")]
                if crate::platform::webview_diagnostics::enabled() {
                    log::info!(target: "foam::webview", "onboarding navigation: step={step}");
                }
                let webview = flow.webview.as_ref().unwrap();
                #[cfg(target_os = "linux")]
                crate::platform::webview_diagnostics::navigate(webview, &url)?;
                #[cfg(not(target_os = "linux"))]
                webview.load_url(&url)?;
            }
            flow.url = url;
        }
        if let Some(webview) = &flow.webview {
            webview.set_visible(visible)?;
            webview.set_bounds(bounds)?;
        }
        Ok(())
    });
    if let Err(error) = result {
        ui.global::<OnboardingUi>()
            .set_error(format!("Could not open Schoology: {error}").into());
    }
}

fn next(ui: &AppWindow) -> crate::account::RequestResult<()> {
    let fields = ui.global::<OnboardingUi>();
    if fields.get_busy() {
        return Ok(());
    }
    fields.set_error("".into());
    match fields.get_step() {
        0 => fields.set_step(1),
        1 => {
            let subdomain = fields.get_subdomain().trim().to_ascii_lowercase();
            if !valid_subdomain(&subdomain) {
                return Err(io::Error::other(
                    "Enter a subdomain using letters, numbers, and hyphens.",
                )
                .into());
            }
            FLOW.with(|flow| {
                let mut flow = flow.borrow_mut();
                if flow.account.subdomain != subdomain {
                    flow.account = SchoologyAccountConfig {
                        subdomain: subdomain.clone(),
                        ..Default::default()
                    };
                }
            });
            fields.set_subdomain(subdomain.into());
            fields.set_step(2);
        }
        2 => {
            let account = FLOW.with(|flow| -> crate::account::RequestResult<_> {
                let flow = flow.borrow();
                let url = format!("https://{}.schoology.com/", flow.account.subdomain);
                let cookies = flow
                    .webview
                    .as_ref()
                    .ok_or_else(|| io::Error::other("The login panel is not ready."))?
                    .cookies_for_url(&url)?;
                let cookie = cookies
                    .iter()
                    .find(|cookie| {
                        (cookie.name().starts_with("SESS") || cookie.name().starts_with("SSESS"))
                            && !cookie.value().is_empty()
                    })
                    .ok_or_else(|| io::Error::other("Sign in to Schoology before continuing."))?;
                Ok(SchoologyAccountConfig {
                    subdomain: flow.account.subdomain.clone(),
                    cookie_key: cookie.name().into(),
                    cookie_value: cookie.value().into(),
                    ..Default::default()
                })
            })?;
            return worker(
                ui,
                move || {
                    // Validate without the existing cookie jar, which persists refreshed cookies.
                    let response: serde_json::Value = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()?
                        .get(format!(
                            "https://{}.schoology.com/iapi2/site-navigation/notifications",
                            account.subdomain
                        ))
                        .header(
                            reqwest::header::COOKIE,
                            format!("{}={}", account.cookie_key, account.cookie_value),
                        )
                        .header(reqwest::header::ACCEPT, "application/json")
                        .send()?
                        .error_for_status()?
                        .json()?;
                    if !response.get("data").is_some_and(|data| data.is_array()) {
                        return Err(io::Error::other("Schoology did not return authenticated notifications. Please sign in and try again.").into());
                    }
                    let home = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()?
                        .get(format!("https://{}.schoology.com/home", account.subdomain))
                        .header(
                            reqwest::header::COOKIE,
                            format!("{}={}", account.cookie_key, account.cookie_value),
                        )
                        .send()?
                        .error_for_status()?
                        .text()?;
                    let user_id = user_id_from_home(&home).ok_or_else(|| {
                        io::Error::other("Schoology did not show your account. Please sign in and try again.")
                    })?;
                    Ok(SchoologyAccountConfig { user_id, ..account })
                },
                3,
            );
        }
        3 => {
            let mut account = FLOW.with(|flow| flow.borrow().account.clone());
            let url = fields.get_calendar_url().trim().to_owned();
            if !valid_calendar(&url, &account.subdomain) {
                return Err(io::Error::other(
                    "Paste a webcal:// link from this school's /calendar/feed/ical/ export.",
                )
                .into());
            }
            account.calendar_url = url;
            std::fs::create_dir_all(crate::config::config().data_dir().join("plugins"))?;
            account.save()?;
            crate::account::set_accounts(vec![Box::new(account)]);
            ui.global::<UiState>().set_screen(Screen::Dashboard);
            FLOW.with(|flow| *flow.borrow_mut() = Onboarding::default());
            crate::state::state::state().on_focus();
            return Ok(());
        }
        _ => return Ok(()),
    }
    update(ui);
    Ok(())
}

fn worker(
    ui: &AppWindow,
    task: impl FnOnce() -> crate::account::RequestResult<SchoologyAccountConfig> + Send + 'static,
    step: i32,
) -> crate::account::RequestResult<()> {
    let weak = ui.as_weak();
    ui.global::<OnboardingUi>().set_busy(true);
    if let Err(error) = crate::thread_manager::spawn_thread("Schoology onboarding", move || {
        let result = task().handle_err("Could not verify Schoology account").map_err(|_| "Could not verify your Schoology account. Check your login and try again.");
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.global::<OnboardingUi>().set_busy(false);
            match result {
                Ok(account) => {
                    FLOW.with(|flow| flow.borrow_mut().account = account);
                    ui.global::<OnboardingUi>().set_step(step);
                    update(&ui);
                }
                Err(error) => ui.global::<OnboardingUi>().set_error(error.into()),
            }
        });
    }) {
        ui.global::<OnboardingUi>().set_busy(false);
        return Err(error.into());
    }
    Ok(())
}

fn user_id_from_home(body: &str) -> Option<String> {
    let rest = body.split_once("\"userId\":")?.1.trim_start_matches('"');
    let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!id.is_empty()).then_some(id)
}

fn valid_subdomain(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_calendar(value: &str, subdomain: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "webcal"
            && url.host_str() == Some(format!("{subdomain}.schoology.com").as_str())
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url
                .path()
                .strip_prefix("/calendar/feed/ical/")
                .is_some_and(|feed| !feed.is_empty())
    })
}
