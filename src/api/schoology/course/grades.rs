use crate::api::schoology::{RequestResult, account::SchoologyAccountConfig, html};
use std::collections::HashMap;

use rusqlite::Connection;

use crate::database;
use anyhow;

pub(crate) const UPDATE_GRADES: &str = "UPDATE assignments SET score = ?, letter_grade = ?, max_points = COALESCE(?, max_points) WHERE course_id = ? AND id = ?";
type GradeUpdate = (Option<f64>, Option<String>, Option<f64>, String, String);

/// One assignment row on the gradebook. `value` is the awarded score or letter grade,
/// and `max` is the points possible, which the gradebook lists even when ungraded.
pub(crate) struct Grade {
    pub course_id: String,
    pub assignment_id: String,
    pub value: Option<String>,
    pub max: Option<f64>,
}

pub(crate) fn grade_updates(
    connection: &Connection,
    grades: &[Grade],
) -> anyhow::Result<Vec<GradeUpdate>> {
    let mut scores = HashMap::new();
    for grade in grades {
        let Some(course) = crate::types::course::course_from(connection, &grade.course_id)? else {
            continue;
        };
        let score = grade
            .value
            .as_deref()
            .and_then(html::parse_number);
        let letter = grade.value.clone().filter(|_| score.is_none());
        scores.insert(
            (course.course_id.clone(), grade.assignment_id.clone()),
            (score, letter, grade.max),
        );
    }
    Ok(scores
        .into_iter()
        .map(|((course_id, id), (score, letter, max))| (score, letter, max, course_id, id))
        .collect())
}

impl SchoologyAccountConfig {
    pub fn scrape_grades(&self) -> RequestResult<()> {
        self.apply_grades(&self.fetch_grades()?)?;
        Ok(())
    }

    /// Every assignment row on the gradebook, keyed by its section. Ungraded rows have no value.
    pub(crate) fn fetch_grades(&self) -> RequestResult<Vec<Grade>> {
        let page = html::parse(&self.internal_get_text("/grades/grades")?);
        let mut grades = Vec::new();
        for course in html::select(
            page.root_element(),
            ".gradebook-course[id^='s-js-gradebook-course-']",
        ) {
            let course_id = html::attr(course, "id")
                .trim_start_matches("s-js-gradebook-course-")
                .to_owned();
            for row in html::select(course, "tr.report-row.item-row") {
                let Some(assignment_id) = html::attr(row, "data-id")
                    .strip_prefix("I-")
                    .map(str::to_owned)
                else {
                    continue;
                };
                let value = html::select_first(row, ".awarded-grade .rounded-grade")
                    .map(html::text)
                    .filter(|value| !value.is_empty());
                let max = html::select_first(row, ".max-grade")
                    .map(html::text)
                    .and_then(|max| html::parse_number(&max));
                grades.push(Grade {
                    course_id: course_id.clone(),
                    assignment_id,
                    value,
                    max,
                });
            }
        }
        Ok(grades)
    }

    pub(crate) fn apply_grades(&self, grades: &[Grade]) -> anyhow::Result<()> {
        let updates = {
            let connection = database::connection()?;
            grade_updates(&connection, grades)?
        };
        database::bulk_execute(UPDATE_GRADES.to_owned(), updates)?;
        Ok(())
    }
}
