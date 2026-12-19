use super::{CourseMaterial, types};
use crate::api::schoology::{RequestResult, account::SchoologyAccountConfig, html};

impl SchoologyAccountConfig {
    /// Scrapes an assessment or test/quiz from its assessment and assessment_view pages.
    pub fn scrape_assessment(
        &self,
        material: &CourseMaterial,
    ) -> RequestResult<crate::types::assessment::Assessment> {
        log::info!("scraping Schoology assessment: {}", material.id);
        let page = html::parse(
            &self.internal_get_text(&format!("/assignment/{}/assessment", material.id))?,
        );
        let root = page.root_element();
        let view = html::parse(
            &self.internal_get_text(&format!("/assignment/{}/assessment_view", material.id))?,
        );
        let score = html::select_first(view.root_element(), ".score-grade-score");
        Ok(crate::types::assessment::Assessment {
            id: material.id.clone(),
            title: types::title(material, root),
            description: html::select_first(root, ".info-body")
                .map(html::inner_html)
                .unwrap_or_default(),
            max_points: score
                .map(html::text)
                .and_then(|text| html::parse_number(text.rsplit('/').next().unwrap_or_default()))
                .unwrap_or_default(),
            due: html::select_first(root, ".due-date")
                .map(html::text)
                .and_then(|due| html::parse_local_datetime(&due))
                .unwrap_or_default(),
            completed: score.is_some_and(|score| html::select_first(score, ".no-grade").is_none()),
        })
    }
}
