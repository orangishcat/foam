use chrono::{DateTime, Local, Utc};
use serde::Serialize;

use crate::{
    api::{
        schoology::{
            RequestResult,
            account::SchoologyAccountConfig,
            types::update::{SchoologyUpdate, UpdatesResponse},
        },
    },
    types::update::Update,
};

const PAGE_LIMIT: usize = 50;
/// Guard against an endpoint that ignores paging and would otherwise loop forever.
const MAX_PAGES: usize = 20;

#[derive(Serialize, oauth::Request)]
struct UpdatesQuery {
    start: usize,
    limit: usize,
}

impl SchoologyAccountConfig {
    /// Fetch the updates feed for every cached course and replace its cached copy.
    pub fn scrape_updates(&self) -> RequestResult<Vec<Update>> {
        let courses = crate::types::course::courses()?;
        let mut all = Vec::new();
        let mut failure = None;
        for course in courses {
            crate::thread_manager::check_cancelled()?;
            match self.course_updates(&course.course_id) {
                Ok(updates) => {
                    crate::types::update::save_updates(&course.course_id, &updates)?;
                    all.extend(updates);
                }
                Err(err) => {
                    log::warn!("Scraping updates for {} failed: {err}", course.course_id);
                    failure = Some(err);
                }
            }
        }
        match failure {
            Some(err) => Err(err),
            None => Ok(all),
        }
    }

    fn course_updates(&self, course_id: &str) -> RequestResult<Vec<Update>> {
        let mut updates = Vec::new();
        let mut start = 0;
        for _ in 0..MAX_PAGES {
            let query = UpdatesQuery {
                start,
                limit: PAGE_LIMIT,
            };
            let page: UpdatesResponse = self.api_get_with_query(
                &format!("https://api.schoology.com/v1/sections/{course_id}/updates"),
                &query,
            )?;
            let page_len = page.update.len();
            updates.extend(
                page.update
                    .into_iter()
                    .map(|update| update.into_update(course_id)),
            );
            if page_len < PAGE_LIMIT {
                break;
            }
            start += page_len;
        }
        Ok(updates)
    }
}

impl SchoologyUpdate {
    fn into_update(self, course_id: &str) -> Update {
        let last_updated = unix_to_local(self.last_updated.0).unwrap_or_default();
        Update {
            id: self.id.0,
            course_id: course_id.to_owned(),
            body: self.body,
            author: if self.display_name.is_empty() {
                self.uid.0
            } else {
                self.display_name
            },
            created: unix_to_local(self.created.0).unwrap_or(last_updated),
            last_updated,
            likes: self.likes.0,
            num_comments: self.num_comments.0,
        }
    }
}

fn unix_to_local(timestamp: i64) -> Option<DateTime<Local>> {
    DateTime::<Utc>::from_timestamp(timestamp, 0).map(|value| value.with_timezone(&Local))
}
