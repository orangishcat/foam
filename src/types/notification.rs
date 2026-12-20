use crate::{
    database,
    state::{notifications::NotificationState, state::state},
};
use anyhow;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use super::{assignment::Assignment, material::MaterialType};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationEvent {
    MaterialPosted,
    GradeUpdated,
    #[default]
    Unknown,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Notification {
    pub is_unread: bool,
    pub event: NotificationEvent,
    pub title: String,
    pub subtitle: String,
    pub created: DateTime<Local>, // best effort; if api doesn't expose use local time when fetching the resource
    pub resource_id: String,
    pub material_type: Option<MaterialType>,
    pub course_id: String,
    pub course_title: String,
    // scrape order within one sync; used as the display tiebreak for equal `created`
    pub seq: i64,
}

impl Notification {
    pub fn id(&self) -> anyhow::Result<String> {
        Ok(self.resource_id.clone())
    }
}

/// Fill in missing notification course IDs and refresh grade subtitles from cached data.
pub fn repair_notifications() -> anyhow::Result<()> {
    repair_missing_courses()?;
    repair_grade_subtitles()
}

/// Fill in missing notification course IDs from the cached material hierarchy.
fn repair_missing_courses() -> anyhow::Result<usize> {
    database::execute(
        "UPDATE notifications
         SET course_id = (
             SELECT MIN(materials.course_id) FROM materials
             WHERE materials.material_id = notifications.resource_id
         )
         WHERE resource_id != ''
           AND COALESCE(course_id, '') = ''
           AND (
               SELECT COUNT(DISTINCT materials.course_id) FROM materials
               WHERE materials.material_id = notifications.resource_id
           ) = 1"
            .to_owned(),
        &[],
    )
}

/// Refresh subtitles for posted grade notifications from their cached assignments.
fn repair_grade_subtitles() -> anyhow::Result<()> {
    let subtitles = database::from_sql_map(
        "SELECT a.score, a.max_points, a.letter_grade, n.resource_id
         FROM notifications n
         JOIN assignments a ON a.id = n.resource_id
         WHERE n.event = 'grade_updated'
           AND (
               SELECT COUNT(*) FROM assignments other WHERE other.id = n.resource_id
           ) = 1"
            .to_owned(),
        &[],
        |row| {
            let assignment = Assignment {
                score: row.get("score")?,
                max_points: row.get("max_points")?,
                letter_grade: row.get("letter_grade")?,
                ..Default::default()
            };
            Ok((
                assignment.grade_subtitle(),
                row.get::<_, String>("resource_id")?,
            ))
        },
    )?;
    let params: Vec<(&str, &str)> = subtitles
        .iter()
        .map(|(subtitle, resource_id)| (subtitle.as_str(), resource_id.as_str()))
        .collect();
    database::bulk_execute(
        "UPDATE notifications SET subtitle = ?1 WHERE resource_id = ?2 AND event = 'grade_updated'"
            .to_owned(),
        params,
    )?;
    Ok(())
}

pub fn notifications() -> anyhow::Result<Vec<Notification>> {
    database::from_sql(
        "SELECT * FROM notifications ORDER BY julianday(created) DESC, seq".to_owned(),
        &[],
    )
}

pub fn save_notifications(notifications: &[Notification]) -> anyhow::Result<()> {
    let mut connection = database::connection()?;
    save_notifications_on(&mut connection, notifications)
}

pub(crate) fn save_notifications_on(
    connection: &mut rusqlite::Connection,
    notifications: &[Notification],
) -> anyhow::Result<()> {
    let transaction = connection.transaction()?;
    for notification in notifications {
        let serialized = serde_rusqlite::to_params_named(notification)?;
        let id = notification.id()?;
        let mut values = serialized.to_slice();
        values.push((":id", &id));
        transaction.execute("INSERT INTO notifications (id, is_unread, event, title, subtitle, created, resource_id, material_type, course_id, course_title, seq)
            VALUES (:id, :is_unread, :event, :title, :subtitle, :created, :resource_id, :material_type, :course_id, :course_title, :seq)
            ON CONFLICT(resource_id) DO UPDATE SET event = excluded.event, title = excluded.title, subtitle = excluded.subtitle, created = excluded.created, material_type = excluded.material_type, course_id = excluded.course_id, course_title = excluded.course_title, seq = excluded.seq
            WHERE julianday(excluded.created) >= julianday(notifications.created)", values.as_slice())?;
    }
    state().notif.save_state_on(&transaction)?;
    Ok(transaction.commit()?)
}
