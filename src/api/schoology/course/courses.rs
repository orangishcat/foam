use std::io;

use serde::{Deserialize, Deserializer};

use crate::{
    api::schoology::{RequestResult, account::SchoologyAccountConfig},
    types::course::Course,
};

const COURSES_ROUTE: &str = "/iapi2/site-navigation/courses";

#[derive(Deserialize)]
struct CoursesResponse {
    data: CoursesData,
}

#[derive(Deserialize)]
struct CoursesData {
    courses: Vec<CourseEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CourseEntry {
    #[serde(deserialize_with = "scalar_string")]
    nid: String,
    #[serde(default)]
    course_title: String,
    #[serde(default)]
    section_title: String,
    #[serde(default)]
    logo_img_src: String,
    #[serde(default, deserialize_with = "scalar_string")]
    weight: String,
}

/// Schoology IDs and weights may arrive as JSON numbers or strings.
fn scalar_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Scalar {
        String(String),
        Number(serde_json::Number),
        Null,
    }

    Ok(match Option::<Scalar>::deserialize(deserializer)? {
        Some(Scalar::String(value)) => value,
        Some(Scalar::Number(value)) => value.to_string(),
        Some(Scalar::Null) | None => String::new(),
    })
}

impl SchoologyAccountConfig {
    pub fn section_course_title(&self, id: &str) -> RequestResult<String> {
        self.scrape_course_list()?
            .into_iter()
            .find(|course| course.course_id == id)
            .map(|course| course.course_title)
            .ok_or_else(|| {
                io::Error::other(format!("section {id} is not listed in {COURSES_ROUTE}")).into()
            })
    }

    /// Fetch every configured-user section and coerce it, including its complete
    /// material tree, into unified course models.
    pub fn scrape_courses(&self) -> RequestResult<Vec<Course>> {
        let courses = self.scrape_materials()?;
        self.scrape_grades()?;
        Ok(courses)
    }

    /// Fetch section metadata without touching cached materials or grades.
    pub fn scrape_course_metadata(&self) -> RequestResult<()> {
        for course in self.scrape_course_list()? {
            crate::types::course::store_course_metadata(&course)?;
        }
        Ok(())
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

    /// One course per section listed on the site navigation route. A section's `nid`
    /// is the id used by its materials and grades pages.
    fn scrape_course_list(&self) -> RequestResult<Vec<Course>> {
        let response: CoursesResponse = self.internal_get_json(COURSES_ROUTE)?;
        response
            .data
            .courses
            .into_iter()
            .map(|entry| {
                Ok(Course {
                    course_url: self.resolve_url(&format!("/course/{}/materials", entry.nid))?,
                    course_id: entry.nid,
                    course_title: entry.course_title,
                    course_code: String::new(),
                    section_title: entry.section_title,
                    active: true,
                    logo_img_src: entry.logo_img_src,
                    weight: entry.weight,
                    ..Default::default()
                })
            })
            .collect()
    }
}
