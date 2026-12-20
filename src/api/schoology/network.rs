use std::{io, sync::Arc, time::Duration};

use reqwest::{
    blocking::{Client, Response},
    cookie::CookieStore,
    header::{ACCEPT, COOKIE, USER_AGENT as USER_AGENT_HEADER},
};
use serde::de::DeserializeOwned;
use wry::http::HeaderMap;

use crate::{
    account::RequestResult,
    api::schoology::{account::SchoologyAccountConfig, cookies},
};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

impl SchoologyAccountConfig {
    /// Resolve a stored/relative Schoology URL onto the configured school host.
    pub(crate) fn resolve_url(&self, url: &str) -> RequestResult<String> {
        let url = url.trim();
        if self.subdomain.trim().is_empty() && (url.starts_with('/') || url.contains("api.schoology.com"))
        {
            return Err(io::Error::other("Schoology subdomain is not configured").into());
        }
        let host = format!("https://{}.schoology.com", self.subdomain.trim());
        if url.starts_with('/') {
            return Ok(format!("{host}{url}"));
        }
        if url.starts_with("//") {
            return Ok(format!("https:{url}"));
        }
        if let Some(rest) = url.strip_prefix("https://api.schoology.com")
            .or_else(|| url.strip_prefix("http://api.schoology.com"))
        {
            let rest = rest
                .strip_prefix("/v1")
                .filter(|rest| rest.starts_with('/'))
                .unwrap_or(rest);
            let mut parts = rest.split('/').filter(|part| !part.is_empty());
            return match parts.next() {
                Some("sections") => {
                    if let Some(id) = parts.next() {
                        Ok(format!("{host}/course/{id}/materials"))
                    } else {
                        Ok(format!("{host}/courses"))
                    }
                }
                Some("courses") => {
                    if let (Some(course), Some("folder"), Some(folder)) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        Ok(format!("{host}/course/{course}/materials?f={folder}"))
                    } else if let Some(course) = rest
                        .strip_prefix("/courses/")
                        .and_then(|value| value.split('/').next())
                    {
                        Ok(format!("{host}/course/{course}/materials"))
                    } else {
                        Ok(format!("{host}/courses"))
                    }
                }
                _ => Ok(format!("{host}{rest}")),
            };
        }
        Ok(url.to_owned())
    }

    pub fn resource_headers(&self, url: &str) -> RequestResult<HeaderMap> {
        let resolved = self.resolve_url(url)?;
        let request = self.internal_client()?.get(&resolved).build()?;
        let mut headers = request.headers().clone();
        headers.insert(USER_AGENT_HEADER, USER_AGENT.parse()?);
        let jar = self.session_cookies()?;
        if let Some(cookie) = jar.cookies(request.url()) {
            headers.insert(COOKIE, cookie);
        }
        Ok(headers)
    }

    pub fn internal_get_request(
        &self,
        url: &str,
    ) -> RequestResult<reqwest::blocking::RequestBuilder> {
        let resolved = self.resolve_url(url)?;
        let request = self.internal_client()?.get(resolved);
        Ok(request.header(ACCEPT, "text/html,application/xhtml+xml,application/json;q=0.9,*/*;q=0.8"))
    }

    pub(crate) fn new_client() -> RequestResult<Client> {
        Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(Into::into)
    }

    pub(crate) fn new_internal_client(&self) -> RequestResult<Client> {
        let jar = self.session_cookies()?;

        Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .cookie_provider(jar)
            .build()
            .map_err(Into::into)
    }

    fn internal_get_response(&self, route: &str) -> RequestResult<Response> {
        let url = self.resolve_url(route)?;
        let parsed = url.parse()?;
        let jar = self.session_cookies()?;
        let before = jar.cookies(&parsed);
        let mut response = self.internal_get_request(&url)?.send()?;
        if is_login_redirect(&response) {
            super::session::recover(self, &jar, before)?;
            response = self.internal_get_request(&url)?.send()?;
        }
        if is_login_redirect(&response) {
            return Err(io::Error::other("Schoology session is not authenticated").into());
        }
        Ok(response.error_for_status()?)
    }

    pub fn internal_get_text(&self, route: &str) -> RequestResult<String> {
        Ok(self.internal_get_response(route)?.text()?)
    }

    pub fn internal_get_json<T: DeserializeOwned>(&self, route: &str) -> RequestResult<T> {
        let text = self.internal_get_text(route)?;
        log::debug!("response for {route}: {}", &text[..text.len().min(4096)]);
        match serde_json::from_str(&text) {
            Ok(value) => Ok(value),
            Err(error) => {
                // An expired session can be served as a 200 HTML page instead of a login
                // redirect. Treat an unparseable body as a failed request and recover once.
                log::warn!("Schoology returned unparseable JSON for {route}: {error}");
                self.recover_session()?;
                let text = self.internal_get_text(route)?;
                serde_json::from_str(&text).map_err(Into::into)
            }
        }
    }

    /// Sign in again through the hidden webview, unless another worker already refreshed
    /// the session.
    fn recover_session(&self) -> RequestResult<()> {
        let url = self.internal_url("/")?.parse()?;
        let jar = self.session_cookies()?;
        let cookie = jar.cookies(&url);
        super::session::recover(self, &jar, cookie)
    }

    fn internal_client(&self) -> RequestResult<&Client> {
        self.internal_client
            .get_or_init(|| self.new_internal_client())
            .as_ref()
            .map_err(|error| io::Error::other(error.to_string()).into())
    }

    fn session_cookies(&self) -> RequestResult<Arc<cookies::SessionCookies>> {
        self.cookies
            .get_or_init(|| {
                let url = self.internal_url("/")?.parse()?;
                Ok(Arc::new(cookies::SessionCookies::new(url, self)))
            })
            .as_ref()
            .cloned()
            .map_err(|error| io::Error::other(error.to_string()).into())
    }

    fn internal_url(&self, route: &str) -> RequestResult<String> {
        if self.subdomain.trim().is_empty() {
            return Err(io::Error::other("Schoology subdomain is not configured").into());
        }
        Ok(format!(
            "https://{}.schoology.com{route}",
            self.subdomain.trim()
        ))
    }
}

/// A session that has expired is redirected through the school's SSO provider, which ends
/// on another host (such as `login.microsoftonline.com`) even when the response is a 200.
fn is_login_redirect(response: &Response) -> bool {
    response.status() == reqwest::StatusCode::UNAUTHORIZED
        || !is_schoology_host(response.url().host_str().unwrap_or_default())
        || response.url().path().starts_with("/login")
        || response.url().path().starts_with("/users/login")
}

fn is_schoology_host(host: &str) -> bool {
    host == "schoology.com" || host.ends_with(".schoology.com")
}
