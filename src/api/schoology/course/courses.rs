use std::io;

use crate::{
    api::schoology::{RequestResult, account::SchoologyAccountConfig, html},
    types::course::Course,
};

impl SchoologyAccountConfig {
    pub fn section_course_title(&self, id: &str) -> RequestResult<String> {
        self.scrape_course_list()?
            .into_iter()
            .find(|course| course.course_id == id)
            .map(|course| course.course_title)
            .ok_or_else(|| io::Error::other(format!("section {id} is not listed in /courses")).into())
    }

    /// Fetch every configured-user section and coerce it, including its complete
    /// material tree, into unified course models.
    pub fn scrape_courses(&self) -> RequestResult<Vec<Course>> {
        let courses = self.scrape_materials()?;
        self.scrape_grades()?;
        Ok(courses)
    }

    /// Fetch sections and their material trees without requesting grades.
    pub fn scrape_materials(&self) -> RequestResult<Vec<Course>> {
        self.scrape_course_list()?
            .into_iter()
            .map(|course| {
                let materials = self.course(&course.course_id, "0")?;
                crate::types::course::store_course(&course, &materials)?;
                Ok(course)
            })
            .collect()
    }

    /// One course per section listed on `/courses`. A section's id is the id used by its
    /// materials and grades pages.
    fn scrape_course_list(&self) -> RequestResult<Vec<Course>> {
        let page = html::parse(&self.internal_get_text("/courses")?);
        let mut courses = Vec::new();
        for item in html::select(page.root_element(), "li.course-item") {
            let course_title = html::select_first(item, "span.course-title")
                .map(html::text)
                .unwrap_or_default();
            let course_code = html::select_first(item, "span.course-code")
                .map(html::text)
                .unwrap_or_default();
            for section in html::select(item, ".section-item[id^='section-']") {
                let section_id = html::attr(section, "id")
                    .trim_start_matches("section-")
                    .to_owned();
                courses.push(Course {
                    course_url: self.resolve_url(&format!("/course/{section_id}/materials"))?,
                    course_id: section_id,
                    course_title: course_title.clone(),
                    course_code: course_code.clone(),
                    section_title: html::select_first(section, "a")
                        .map(html::text)
                        .unwrap_or_default(),
                    active: true,
                    ..Default::default()
                });
            }
        }
        Ok(courses)
    }
}
