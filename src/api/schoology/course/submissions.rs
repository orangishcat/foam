use std::sync::LazyLock;

use crate::api::schoology::account::{ResetProgress, SchoologyAccountConfig};
use crate::api::schoology::{RequestResult, html};
use crate::types::assignment::Assignment;
use crate::types::attachment::{AttachmentFiles, Attachments, FileAttachment};
use crate::types::submission::Submission;
use crate::ui;
use regex::Regex;

const SUBMISSION_PROGRESS_PRIORITY: u8 = 2;

/// `/submission/{id}/source/{md5}.{ext}` as written in a docviewer page's script, where
/// each slash is escaped with a varying number of backslashes.
static SUBMISSION_SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"submission\\*/(\d+)\\*/source\\*/([0-9a-fA-F]{32})\.([A-Za-z0-9]+)").unwrap()
});

impl SchoologyAccountConfig {
    /// Populate the configured user's submission revisions for the supplied assignments.
    /// Each revision is listed in the assignment's dropbox panel and opened for its files.
    pub fn scrape_submissions<'a>(
        &self,
        assignments: impl IntoIterator<Item = &'a mut Assignment>,
    ) -> RequestResult<()> {
        let _reset = ResetProgress(SUBMISSION_PROGRESS_PRIORITY, ui::ProgressTask::Submissions);
        let assignments: Vec<_> = assignments.into_iter().collect();
        let total = assignments.len();
        if total > 0 {
            ui::publish_progress(
                1.0,
                SUBMISSION_PROGRESS_PRIORITY,
                ui::ProgressTask::Submissions,
            );
        }
        for (index, assignment) in assignments.into_iter().enumerate() {
            crate::thread_manager::check_cancelled()?;
            assignment.submissions = self.scrape_revisions(&assignment.id)?;
            ui::publish_progress(
                (index + 1) as f32 / total as f32,
                SUBMISSION_PROGRESS_PRIORITY,
                ui::ProgressTask::Submissions,
            );
        }
        Ok(())
    }

    fn scrape_revisions(&self, assignment_id: &str) -> RequestResult<Vec<Submission>> {
        let page = html::parse(
            &self.internal_get_text(&format!("/assignment/{assignment_id}/info"))?,
        );
        let mut submissions = Vec::new();
        for item in html::select(page.root_element(), "#dropbox-revisions li[title]") {
            let Some(view) = html::select_first(item, "a.dropbox-view-link") else {
                continue;
            };
            let view_path = html::attr(view, "href");
            let revision = view_path
                .rsplit_once("revision=")
                .map(|(_, number)| number.to_owned())
                .unwrap_or_default();
            let view_page = html::parse(&self.internal_get_text(&view_path)?);
            let attachments = self.revision_attachments(&view_page)?;
            submissions.push(Submission {
                id: format!("{assignment_id}-{revision}"),
                user_id: self.user_id.clone(),
                created: html::parse_local_datetime(&html::attr(item, "title"))
                    .unwrap_or_default(),
                late: html::select_first(item, ".submission-status")
                    .is_some_and(|status| html::text(status).to_ascii_lowercase().contains("late")),
                draft: false,
                body: String::new(),
                attachments,
            });
        }
        Ok(submissions)
    }

    /// A revision's files are listed in its viewer. Each file's download path and checksum
    /// come from its docviewer page.
    fn revision_attachments(&self, view: &scraper::Html) -> RequestResult<Attachments> {
        let mut file = Vec::new();
        for option in html::select(view.root_element(), "#dropbox-viewer-item-select option") {
            let item_id = html::attr(option, "value");
            if item_id.is_empty() {
                continue;
            }
            let viewer = self.internal_get_text(&format!("/submission/{item_id}/docviewer"))?;
            let Some(source) = SUBMISSION_SOURCE
                .captures_iter(&viewer)
                .find(|captures| captures[1] == item_id)
            else {
                continue;
            };
            let filename = html::text(option);
            file.push(FileAttachment {
                id: item_id.clone(),
                attachment_type: "file".to_owned(),
                title: filename.clone(),
                filename,
                filesize: 0,
                md5_checksum: source[2].to_owned(),
                timestamp: Default::default(),
                filemime: String::new(),
                download_path: format!("/submission/{item_id}/source/{}.{}", &source[2], &source[3]),
                extension: source[3].to_owned(),
            });
        }
        Ok(Attachments {
            files: AttachmentFiles { file },
        })
    }
}
