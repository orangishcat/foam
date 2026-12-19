use super::{CourseMaterial, types};
use crate::api::schoology::{RequestResult, account::SchoologyAccountConfig, html};

impl SchoologyAccountConfig {
    /// Scrapes an assignment from its info page.
    pub fn scrape_assignment(
        &self,
        material: &CourseMaterial,
    ) -> RequestResult<crate::types::assignment::Assignment> {
        log::debug!("scraping Schoology assignment: {}", material.id);
        let page = html::parse(
            &self.internal_get_text(&format!("/assignment/{}/info", material.id))?,
        );
        let root = page.root_element();
        Ok(crate::types::assignment::Assignment {
            course_id: String::new(), // filled later
            id: material.id.clone(),
            title: types::title(material, root),
            description: html::select_first(root, ".info-body")
                .map(html::inner_html)
                .unwrap_or_default(),
            due: html::select_first(root, ".assignment-details .due-date")
                .map(html::text)
                .and_then(|due| html::parse_local_datetime(&due))
                .unwrap_or_default(),
            max_points: html::select_first(root, ".grading-grade .max-points")
                .map(html::text)
                .and_then(|points| html::parse_number(&points))
                .unwrap_or_default(),
            score: None, // populated by scrape_grades
            letter_grade: None,
            manual_mark: None,
            allow_submissions: html::select_first(root, "a.dropbox-submit").is_some(),
            attachments: types::attachments(root),
            submissions: Vec::new(), // populated by scrape_submissions
        })
    }
}
