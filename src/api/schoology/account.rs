use std::sync::{Arc, OnceLock};

use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};

use crate::{
    account::{Account, RequestResult},
    api::schoology::{calendar, cookies},
    config::config,
    database,
    error::HandleError,
    filesystem,
    state::state::state,
    thread_manager::check_cancelled,
    types::{assignment::Assignment, notification, submission},
    ui,
};
use anyhow;

const FOLDER_PROGRESS_PRIORITY: u8 = 0;

pub(super) struct ResetProgress(pub(super) u8, pub(super) ui::ProgressTask);

impl Drop for ResetProgress {
    fn drop(&mut self) {
        ui::publish_progress(0.0, self.0, self.1);
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct SchoologyAccountConfig {
    pub subdomain: String,
    pub user_id: String,
    pub calendar_url: String,
    pub cookie_key: String,
    pub cookie_value: String,
    pub api_key: Option<String>,
    pub api_secret: Option<String>,
    #[serde(skip)]
    pub(super) api_client: Arc<OnceLock<RequestResult<reqwest::blocking::Client>>>,
    #[serde(skip)]
    pub(super) internal_client: Arc<OnceLock<RequestResult<reqwest::blocking::Client>>>,
    #[serde(skip)]
    pub(super) cookies: Arc<OnceLock<RequestResult<Arc<cookies::SessionCookies>>>>,
}

impl Account for SchoologyAccountConfig {
    fn clone_account(&self) -> Box<dyn Account> {
        Box::new(self.clone())
    }

    fn assignment_url(&self, id: &str) -> String {
        format!(
            "https://{}.schoology.com/assignment/{id}",
            self.subdomain.trim()
        )
    }

    fn event_url(&self, id: &str) -> Option<String> {
        calendar::event_url(self.subdomain.trim(), id)
    }

    fn resource_headers(&self, url: &str) -> RequestResult<reqwest::header::HeaderMap> {
        Self::resource_headers(self, url)
    }

    fn load() -> anyhow::Result<Self> {
        // todo: supply the data dir
        filesystem::read_json(&config().data_dir().join("plugins").join("schoology.json"))
    }

    fn save(&self) -> anyhow::Result<()> {
        filesystem::write_json(
            &config().data_dir().join("plugins").join("schoology.json"),
            self,
        )
    }

    fn get_resource(&self, url: &str) -> RequestResult<reqwest::blocking::RequestBuilder> {
        let request = if url.starts_with("https://api.schoology.com") {
            self.api_get_request(url)?
        } else {
            self.internal_get_request(url)?
        };
        Ok(request.header(ACCEPT, "*/*"))
    }

    fn fast_sync(&self) -> anyhow::Result<()> {
        let loaded = database::from_sql_map(
            "SELECT data FROM sync_state WHERE key = 'courses_loaded'".to_owned(),
            &[],
            |row| Ok(row.get::<_, String>(0)?),
        )?;
        if loaded.is_empty() {
            self.scrape_courses()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            database::execute("INSERT INTO sync_state (key, data) VALUES ('courses_loaded', 'true') ON CONFLICT(key) DO NOTHING".to_owned(), &[])?;
        }
        let mut scraped_notifs = self
            .scrape_notifications()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let existing_notifs = notification::notifications()?;
        let last_sync = state().notif.last_fast_sync;
        scraped_notifs.sort_by_key(|n| n.created);
        let mut seen = std::collections::HashSet::new();
        scraped_notifs.retain(|n| seen.insert((n.resource_id.clone(), n.title.clone())));
        let mut pending: Vec<_> = scraped_notifs
            .iter()
            .filter(|n| {
                n.created >= last_sync
                    || !existing_notifs
                        .iter()
                        .any(|old| old.resource_id == n.resource_id)
            })
            .cloned()
            .collect();
        notification::save_notifications(&scraped_notifs)?;
        check_cancelled()?;
        ui::sync_ui();
        let update_result = self.update_notifications(&mut pending);
        for updated in pending {
            if let Some(n) = scraped_notifs
                .iter_mut()
                .find(|n| n.title == updated.title || n.resource_id == updated.resource_id)
            {
                *n = updated;
            }
        }
        match self
            .fetch_calendar()
            .and_then(|(ids, assignments, mut events)| {
                Ok(self.apply_calendar(&ids, &assignments, &mut events)?)
            })
            .handle_err("Calendar sync failed")
        {
            Ok(updated) => log::debug!("Updated {updated} calendar assignments"),
            Err(_) => {}
        }
        match self.scrape_updates().handle_err("Updates sync failed") {
            Ok(updates) => log::debug!("Synced {} course updates", updates.len()),
            Err(_) => {}
        }
        notification::save_notifications(&scraped_notifs)?;
        update_result.map_err(|error| anyhow::anyhow!("{error}"))
    }

    fn refresh_folder(&self, course_id: &str, folder_id: &str) -> anyhow::Result<()> {
        let _reset = ResetProgress(FOLDER_PROGRESS_PRIORITY, ui::ProgressTask::Folder);
        ui::publish_progress(1.0, FOLDER_PROGRESS_PRIORITY, ui::ProgressTask::Folder);
        let folder = self
            .folder(course_id, folder_id)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        crate::types::material::store_refreshed_folder(course_id, &folder)?;
        Ok(())
    }

    fn slow_sync(&self) -> anyhow::Result<()> {
        let check_started = chrono::Local::now();
        (|| -> anyhow::Result<()> {
            let loaded = database::from_sql_map(
                "SELECT data FROM sync_state WHERE key = 'courses_loaded'".to_owned(),
                &[],
                |row| Ok(row.get::<_, String>(0)?),
            )?;
            if loaded.is_empty() {
                return Ok(());
            }
            let mut assignments = database::from_sql::<Assignment>(
                format!(
                    "SELECT * FROM assignments WHERE NOT ({})",
                    include_str!("../../sql/assignment/completed.sql")
                ),
                &[],
            )?;
            self.scrape_submissions(&mut assignments)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            check_cancelled()?;
            submission::update_submissions(&assignments)?;
            {
                let notif = &mut state().notif;
                notif.last_slow_sync = check_started;
                notif.save_state()?;
            }
            ui::sync_ui();
            Ok(())
        })()
    }
}
