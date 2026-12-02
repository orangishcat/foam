//! Updates to cached assignments from Schoology's calendar export.
use crate::api::schoology::account::{ResetProgress, SchoologyAccountConfig};
use crate::error::HandleError;
use crate::ui;
use anyhow;

const CALENDAR_PROGRESS_PRIORITY: u8 = 1;
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::LazyLock,
};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use ical::{IcalParser, property::Property};
use regex::Regex;

use super::RequestResult;
use crate::{
    database,
    thread_manager::check_cancelled,
    types::{folder::Folder, material::Material},
};

static ASSIGNMENT_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://(?:[a-z0-9-]+\.)*schoology\.com/assignment/(\d+)(?:[/?#\s<>"']|$)"#)
        .unwrap()
});

static DESCRIPTION_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\s+- Link: https?://[^\s<>"']+\s*$"#).unwrap());

static COURSE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://(?:[a-z0-9-]+\.)*schoology\.com/course/(\d+)"#).unwrap()
});

static DESCRIPTION_COURSE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\s+- Link: https?://(?:[a-z0-9-]+\.)*schoology\.com/course/(\d+)"#).unwrap()
});

fn feed_url(value: &str) -> RequestResult<reqwest::Url> {
    let value = value.trim();
    let value = if value
        .get(..9)
        .is_some_and(|s| s.eq_ignore_ascii_case("webcal://"))
    {
        format!("https://{}", &value[9..])
    } else {
        value.to_owned()
    };
    let url = reqwest::Url::parse(&value)?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(io::Error::other("calendar URL must use webcal, https, or http").into());
    }
    Ok(url)
}

fn property<'a>(properties: &'a [Property], name: &str) -> Option<&'a Property> {
    properties
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
}

fn value<'a>(properties: &'a [Property], name: &str) -> Option<&'a str> {
    property(properties, name)?.value.as_deref()
}

fn due_date(start: &Property, default_timezone: Option<&str>) -> Option<DateTime<Utc>> {
    let raw = start.value.as_deref()?;
    if let Some(raw) = raw.strip_suffix('Z') {
        return NaiveDateTime::parse_from_str(raw, "%Y%m%dT%H%M%S")
            .ok()
            .map(|dt| dt.and_utc());
    }
    // Like schoology-ics, date-only entries begin at local midnight.
    let naive = if raw.len() == 8 {
        NaiveDate::parse_from_str(raw, "%Y%m%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
    } else {
        NaiveDateTime::parse_from_str(raw, "%Y%m%dT%H%M%S").ok()?
    };
    let timezone = start
        .params
        .as_ref()
        .and_then(|params| {
            params
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case("TZID"))
                .and_then(|(_, values)| values.first())
                .map(String::as_str)
        })
        .or(default_timezone);
    match timezone {
        Some(name) => name
            .trim_matches('"')
            .parse::<chrono_tz::Tz>()
            .ok()?
            .from_local_datetime(&naive)
            .single()
            .map(|dt| dt.with_timezone(&Utc)),
        None => Local
            .from_local_datetime(&naive)
            .single()
            .map(|dt| dt.with_timezone(&Utc)),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CalendarAssignment {
    pub(crate) due: DateTime<Utc>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
}

fn unescape(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => result.push('\n'),
                Some(c) => result.push(c),
                None => result.push('\\'),
            }
        } else {
            result.push(c);
        }
    }
    result
}

fn calendar_description(value: &str) -> String {
    let description = unescape(value);
    DESCRIPTION_LINK.replace(&description, "").into_owned()
}

/// An event without an assignment link: it is created entirely from the
/// calendar body and never needs the Schoology API.
#[derive(Debug, PartialEq, Eq)]
pub struct CalendarEvent {
    pub(crate) id: String,
    pub(crate) due: DateTime<Utc>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) course_id: Option<String>,
}

/// The course link is the URL property, falling back to a " - Link:" line in the description.
fn course_id(properties: &[Property]) -> Option<String> {
    if let Some(captures) = value(properties, "URL").and_then(|url| COURSE_LINK.captures(url)) {
        return Some(captures[1].to_owned());
    }
    let description = unescape(value(properties, "DESCRIPTION")?);
    DESCRIPTION_COURSE_LINK
        .captures(&description)
        .map(|captures| captures[1].to_owned())
}

/// The numeric Schoology event ID embedded in a stored event ID.
fn event_number(id: &str) -> Option<&str> {
    id.strip_prefix("schoology-calendar-event-")?
        .split('@')
        .next()
        .filter(|event_id| !event_id.is_empty() && event_id.bytes().all(|b| b.is_ascii_digit()))
}

/// Schoology event page for a stored event ID, which embeds the event's calendar UID.
pub(crate) fn event_url(subdomain: &str, id: &str) -> Option<String> {
    let event_id = event_number(id)?;
    Some(format!(
        "https://{subdomain}.schoology.com/event/{event_id}/profile"
    ))
}

fn event_id(properties: &[Property], due: DateTime<Utc>, title: &Option<String>) -> String {
    // The UID is stable across feed refreshes, so the same event replaces itself
    // instead of piling up duplicates.
    if let Some(uid) = value(properties, "UID")
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
    {
        return format!("schoology-{uid}");
    }
    let title = title.clone().unwrap_or_default();
    format!(
        "schoology-{}|{title}",
        due.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
    )
}

fn parse(body: &str) -> RequestResult<(Vec<String>, Vec<CalendarAssignment>, Vec<CalendarEvent>)> {
    let mut ids: Vec<String> = Vec::new();
    let mut assignments: Vec<CalendarAssignment> = Vec::new();
    let mut events: Vec<CalendarEvent> = Vec::new();
    let mut seen_calendar = false;
    for calendar in IcalParser::new(io::Cursor::new(body)) {
        let calendar = calendar.map_err(|_| io::Error::other("invalid iCalendar feed"))?;
        seen_calendar = true;
        let timezone = value(&calendar.properties, "X-WR-TIMEZONE");
        for event in calendar.events {
            let props = &event.properties;
            if value(props, "STATUS").is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED"))
                || property(props, "RRULE").is_some()
                || property(props, "RECURRENCE-ID").is_some()
            {
                continue;
            }
            let Some(due) = property(props, "DTSTART").and_then(|p| due_date(p, timezone)) else {
                log::warn!("Skipping calendar event: unsupported or invalid DTSTART");
                continue;
            };
            let title = value(props, "SUMMARY").map(unescape);
            // Match IDs, never titles: multiple courses can reuse assignment names.
            let id = ["URL", "DESCRIPTION", "SUMMARY", "LOCATION"]
                .into_iter()
                .filter_map(|name| value(props, name))
                .find_map(|text| {
                    let text = text.replace("\\n", "\n").replace("\\N", "\n");
                    ASSIGNMENT_LINK.captures(&text).map(|c| c[1].to_owned())
                });
            if let Some(id) = id {
                ids.push(id);
                assignments.push(CalendarAssignment {
                    due,
                    title,
                    description: value(props, "DESCRIPTION").map(calendar_description),
                });
            } else {
                events.push(CalendarEvent {
                    id: event_id(props, due, &title),
                    due,
                    title,
                    description: value(props, "DESCRIPTION").map(calendar_description),
                    course_id: course_id(props),
                });
            }
        }
    }
    if !seen_calendar {
        return Err(io::Error::other("response does not contain an iCalendar calendar").into());
    }
    Ok((ids, assignments, events))
}

fn assignments_in(folder: &Folder, wanted: &HashSet<String>) -> HashSet<String> {
    let mut found = HashSet::new();
    for material in &folder.materials {
        match material {
            Material::Assignment(assignment) if wanted.contains(&assignment.id) => {
                found.insert(assignment.id.clone());
            }
            Material::Folder(child) => found.extend(assignments_in(child, wanted)),
            _ => {}
        }
    }
    found
}

pub(crate) const UPDATE_CALENDAR: &str =
    "UPDATE assignments SET title = COALESCE(?1, title), due = ?2, description = COALESCE(?3, description)
     WHERE id = ?4 AND (title IS NOT COALESCE(?1, title) OR due IS NOT ?2 OR description IS NOT COALESCE(?3, description))";

type CalendarUpdate = (Option<String>, String, Option<String>, String);

type EventUpdate = (
    String,
    String,
    String,
    String,
    String,
    &'static str,
    Option<String>,
);

pub(crate) fn event_updates(events: &[CalendarEvent]) -> anyhow::Result<Vec<EventUpdate>> {
    // A feed may repeat an event. Match by ID and let its last occurrence win.
    let mut unique: Vec<(&String, &CalendarEvent)> = events
        .iter()
        .map(|e| (&e.id, e))
        .collect::<HashMap<_, _>>()
        .into_iter()
        .collect();
    unique.sort_by(|a, b| a.0.cmp(b.0));
    Ok(unique
        .into_iter()
        .map(|(id, e)| {
            (
                id.clone(),
                e.title.clone().unwrap_or_default(),
                String::new(),
                e.description.clone().unwrap_or_default(),
                e.due.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
                "schoology",
                e.course_id.clone(),
            )
        })
        .collect())
}

pub(crate) fn calendar_updates(
    ids: &[String],
    assignments: &[CalendarAssignment],
) -> anyhow::Result<Vec<CalendarUpdate>> {
    if ids.len() != assignments.len() {
        return Err(io::Error::other("calendar IDs and assignments have different lengths").into());
    }
    // A feed may repeat an event. Match by ID and let its last occurrence win.
    let updates: HashMap<_, _> = ids.iter().zip(assignments).collect();
    Ok(updates
        .into_iter()
        .map(|(id, a)| {
            (
                a.title.clone(),
                a.due.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
                a.description.clone(),
                id.clone(),
            )
        })
        .collect())
}

impl SchoologyAccountConfig {
    /// The feed URL is a bearer credential; never include it in request errors.
    pub fn fetch_calendar(
        &self,
    ) -> RequestResult<(Vec<String>, Vec<CalendarAssignment>, Vec<CalendarEvent>)> {
        let calendar_url = &self.calendar_url;
        if calendar_url.trim().is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }
        crate::thread_manager::check_cancelled()?;
        let url = feed_url(calendar_url)?;
        let body = Self::new_client()?
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text)
            .map_err(reqwest::Error::without_url)?;
        crate::thread_manager::check_cancelled()?;
        parse(&body)
    }

    pub fn apply_calendar(
        &self,
        ids: &[String],
        cal_assignments: &[CalendarAssignment],
        cal_events: &mut [CalendarEvent],
    ) -> anyhow::Result<usize> {
        if ids.len() != cal_assignments.len() {
            return Err(
                io::Error::other("calendar IDs and assignments have different lengths").into(),
            );
        }
        self.scrape_missing_assignments(ids, cal_assignments)?;
        self.scrape_missing_event_courses(cal_events)?;
        let mut updated = database::bulk_execute(
            UPDATE_CALENDAR.to_owned(),
            calendar_updates(ids, cal_assignments)?,
        )?;
        // Calendar events need no course data, so the feed body alone is enough.
        updated += database::bulk_execute(
            include_str!("../../sql/event/upsert.sql").to_owned(),
            event_updates(cal_events)?,
        )?;
        Ok(updated)
    }

    /// Feed events without a course link need their section, the realm for event API calls.
    /// Scans every course's events once; events already linked or past due are skipped.
    fn scrape_missing_event_courses(&self, events: &mut [CalendarEvent]) -> anyhow::Result<()> {
        let now = Utc::now();
        let linked: HashSet<String> = database::from_sql_map(
            "SELECT id FROM events WHERE course_id IS NOT NULL".to_owned(),
            &[],
            |row| Ok(row.get(0)?),
        )?
        .into_iter()
        .collect();
        let missing: Vec<&mut CalendarEvent> = events
            .iter_mut()
            .filter(|event| {
                event.course_id.is_none()
                    && event.due > now
                    && !linked.contains(&event.id)
                    && event_number(&event.id).is_some()
            })
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let courses: Vec<String> =
            database::from_sql_map("SELECT course_id FROM courses".to_owned(), &[], |row| {
                Ok(row.get(0)?)
            })?;
        let mut realms: HashMap<String, String> = HashMap::new();
        for course_id in courses {
            check_cancelled()?;
            match self
                .scrape_section_event_ids(&course_id)
                .handle_err(&format!("Listing events in course {course_id} failed"))
            {
                Ok(ids) => {
                    for id in ids {
                        realms.entry(id).or_insert_with(|| course_id.clone());
                    }
                }
                Err(_) => {}
            }
        }
        for event in missing {
            if let Some(course_id) = event_number(&event.id).and_then(|id| realms.get(id)) {
                event.course_id = Some(course_id.clone());
            }
        }
        Ok(())
    }

    /// Fetches assignments that are due later than now and not yet cached.
    fn scrape_missing_assignments(
        &self,
        ids: &[String],
        cal_assignments: &[CalendarAssignment],
    ) -> anyhow::Result<()> {
        let _reset = ResetProgress(CALENDAR_PROGRESS_PRIORITY, ui::ProgressTask::Calendar);
        let now = Utc::now();
        let mut missing: HashSet<String> = ids
            .iter()
            .zip(cal_assignments)
            .filter(|(_, assignment)| assignment.due > now)
            .map(|(id, _)| id.clone())
            .collect();
        let existing: Vec<String> = database::from_sql_map(
            "SELECT DISTINCT id FROM assignments".to_owned(),
            &[],
            |row| Ok(row.get(0)?),
        )?;
        for id in existing {
            missing.remove(&id);
        }
        if missing.is_empty() {
            ui::publish_progress(0.0, CALENDAR_PROGRESS_PRIORITY, ui::ProgressTask::Calendar);
            return Ok(());
        }
        let total_missing = missing.len();
        ui::publish_progress(1.0, CALENDAR_PROGRESS_PRIORITY, ui::ProgressTask::Calendar);
        let courses: Vec<String> =
            database::from_sql_map("SELECT course_id FROM courses".to_owned(), &[], |row| {
                Ok(row.get(0)?)
            })?;
        for course_id in courses {
            if missing.is_empty() {
                break;
            }
            crate::thread_manager::check_cancelled()?;
            let cached = crate::types::material::materials(&course_id)?;
            match self
                .hierarchy(&course_id, &cached, &missing)
                .handle_err(&format!(
                    "Finding calendar assignments in course {course_id} failed"
                )) {
                Ok(root) => {
                    let found = assignments_in(&root, &missing);
                    if !found.is_empty() {
                        crate::thread_manager::check_cancelled()?;
                        crate::types::material::store_calendar_assignments(
                            &course_id, &root, &found,
                        )?;
                        for id in found {
                            missing.remove(&id);
                        }
                        ui::publish_progress(
                            (total_missing - missing.len()) as f32 / total_missing as f32,
                            CALENDAR_PROGRESS_PRIORITY,
                            ui::ProgressTask::Calendar,
                        );
                    }
                }
                Err(_) => {}
            }

            // Some assignments appear in the calendar but not in course materials.
            // The section assignment endpoint can still identify and fetch them.
            for id in missing.iter().cloned().collect::<Vec<_>>() {
                check_cancelled()?;
                let url =
                    format!("https://api.schoology.com/v1/sections/{course_id}/assignments/{id}");
                let material = super::course::CourseMaterial {
                    id: id.clone(),
                    title: String::new(),
                    body: String::new(),
                    material_type: "assignment".to_owned(),
                    location: Some(url.clone()),
                };
                match self.scrape_assignment(&material, &url) {
                    Ok(assignment) if assignment.id == id => {
                        crate::types::material::store_assignment(&course_id, "0", &assignment)?;
                        missing.remove(&id);
                        ui::publish_progress(
                            (total_missing - missing.len()) as f32 / total_missing as f32,
                            CALENDAR_PROGRESS_PRIORITY,
                            ui::ProgressTask::Calendar,
                        );
                    }
                    Ok(_) => {
                        log::warn!("Schoology returned a different assignment for calendar ID {id}")
                    }
                    Err(err)
                        if err
                            .downcast_ref::<reqwest::Error>()
                            .and_then(reqwest::Error::status)
                            .is_some_and(|status| {
                                status == reqwest::StatusCode::FORBIDDEN
                                    || status == reqwest::StatusCode::NOT_FOUND
                            }) => {}
                    Err(err) => ui::show_error(format!(
                        "Fetching calendar assignment {id} in course {course_id} failed: {err}"
                    )),
                }
            }
        }
        for id in missing {
            log::warn!("Calendar assignment {id} was not found in any loaded course");
        }
        Ok(())
    }
}
