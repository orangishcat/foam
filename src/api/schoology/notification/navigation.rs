use std::collections::HashSet;

use chrono::{DateTime, Datelike, Days, Local, NaiveDate, NaiveTime, TimeZone, Weekday};
use scraper::ElementRef;

use super::super::RequestResult;
use crate::{
    api::schoology::{account::SchoologyAccountConfig, html},
    types::{
        material::MaterialType,
        notification::{Notification, NotificationEvent},
    },
};

const ROUTE: &str = "/home/notifications?from_popup=&=";
const NOTIFICATION_ITEM: &str = "ul.s-notifications-mini > li";

fn resource_id(href: &str) -> String {
    let path = href.split(['?', '#']).next().unwrap_or_default();
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn course_info(item: ElementRef) -> (String, String) {
    for anchor in html::select(item, "a[href^='/course/']") {
        let href = html::attr(anchor, "href");
        let path = href.split(['?', '#']).next().unwrap_or_default();
        let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
        if parts.len() != 2 || parts[0] != "course" {
            continue;
        }
        return (parts[1].to_owned(), html::text(anchor));
    }
    (String::new(), String::new())
}

/// The notification sentence shows at most two items and truncates their titles;
/// the collapsed `other-items-list` repeats the complete list, so read it first.
fn notification_items(
    item: ElementRef,
    event: NotificationEvent,
) -> Vec<(String, String, Option<MaterialType>)> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    match event {
        NotificationEvent::MaterialPosted => {
            let mut containers = html::select(item, ".other-items-list .added-item");
            containers.extend(html::select(item, ".edge-sentence .added-item"));
            for container in containers {
                let Some(anchor) = html::select_first(container, "a") else {
                    continue;
                };
                let id = resource_id(&html::attr(anchor, "href"));
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                let label = html::select_first(container, ".visually-hidden")
                    .map(html::text)
                    .unwrap_or_default();
                let material_type = match label.as_str() {
                    "Assignment" => Some(MaterialType::Assignment),
                    "Assessment" | "Test/Quiz" => Some(MaterialType::Assessment),
                    "File" => Some(MaterialType::Document),
                    "Web Link" | "Link" => Some(MaterialType::Link),
                    _ => None,
                };
                items.push((id, html::text(anchor), material_type));
            }
        }
        NotificationEvent::GradeUpdated => {
            let mut anchors = html::select(item, ".other-items-list a[href^='/assignment/']");
            anchors.extend(html::select(item, ".edge-sentence a[href^='/assignment/']"));
            for anchor in anchors {
                let id = resource_id(&html::attr(anchor, "href"));
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                items.push((id, html::text(anchor), Some(MaterialType::Assignment)));
            }
        }
        _ => {}
    }
    items
}

fn parse_header(value: &str) -> Option<NaiveDate> {
    ["%A, %B %d, %Y", "%A, %B %-d, %Y"]
        .into_iter()
        .find_map(|format| NaiveDate::parse_from_str(value, format).ok())
}

fn parse_created(value: &str, header: Option<NaiveDate>, now: DateTime<Local>) -> DateTime<Local> {
    let Some((day, time)) = value.split_once(" at ") else {
        return now;
    };
    let Ok(time) = NaiveTime::parse_from_str(&time.to_ascii_uppercase(), "%I:%M %p") else {
        return now;
    };
    let date = match day {
        "Today" => Some(now.date_naive()),
        "Yesterday" => now.date_naive().checked_sub_days(Days::new(1)),
        _ => parse_day(day, header, now),
    };
    date.and_then(|date| {
        Local
            .from_local_datetime(&date.and_time(time))
            .single()
            .or_else(|| Local.from_local_datetime(&date.and_time(time)).earliest())
    })
    .unwrap_or(now)
}

fn parse_day(day: &str, header: Option<NaiveDate>, now: DateTime<Local>) -> Option<NaiveDate> {
    let base = header.unwrap_or_else(|| now.date_naive());
    // Notification groups use the browser's date, which can cross midnight
    // relative to the item's own date.
    let year = match day.split_whitespace().next() {
        Some("Jan") if base.month() == 12 => base.year() + 1,
        Some("Dec") if base.month() == 1 => base.year() - 1,
        _ => base.year(),
    };
    for format in ["%b %d %Y", "%B %d %Y"] {
        if let Ok(date) = NaiveDate::parse_from_str(&format!("{day} {year}"), format) {
            return Some(date);
        }
    }
    let weekday = match day {
        "Mon" => Weekday::Mon,
        "Tue" => Weekday::Tue,
        "Wed" => Weekday::Wed,
        "Thu" => Weekday::Thu,
        "Fri" => Weekday::Fri,
        "Sat" => Weekday::Sat,
        "Sun" => Weekday::Sun,
        _ => return None,
    };
    let diff = now
        .date_naive()
        .weekday()
        .num_days_from_monday()
        .abs_diff(weekday.num_days_from_monday());
    // Weekday labels are only used for past days, so the same weekday refers
    // to a week ago rather than today.
    now.date_naive()
        .checked_sub_days(Days::new(if diff == 0 { 7 } else { diff as u64 }))
}

fn parse_notifications(body: &str, now: DateTime<Local>) -> Vec<Notification> {
    let page = html::parse(body);
    let mut header = None;
    let mut seq = 0i64;
    let mut notifications = Vec::new();
    for item in html::select(page.root_element(), NOTIFICATION_ITEM) {
        let class = html::attr(item, "class");
        if class
            .split_whitespace()
            .any(|name| name == "notif-date-header")
        {
            header = parse_header(&html::text(item));
            continue;
        }
        let event = match html::select_first(item, "div[class^='s-edge-type-']")
            .map(|edge| html::attr(edge, "class"))
            .as_deref()
        {
            Some(class) if class.starts_with("s-edge-type-course-materials-") => {
                NotificationEvent::MaterialPosted
            }
            Some(class) if class.starts_with("s-edge-type-grade-") => {
                NotificationEvent::GradeUpdated
            }
            _ => continue,
        };
        let (course_id, course_title) = course_info(item);
        let created = html::select_first(item, ".edge-time")
            .map(|element| parse_created(&html::text(element), header, now))
            .unwrap_or(now);
        for (resource_id, title, material_type) in notification_items(item, event) {
            notifications.push(Notification {
                is_unread: true,
                event,
                title,
                subtitle: "".into(),
                created,
                resource_id,
                material_type,
                course_id: course_id.clone(),
                course_title: course_title.clone(),
                seq,
            });
            seq += 1;
        }
    }
    notifications
}

impl SchoologyAccountConfig {
    pub fn scrape_notifications(&self) -> RequestResult<Vec<Notification>> {
        let body = self.internal_get_text(ROUTE)?;
        Ok(parse_notifications(&body, Local::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
        <ul class="s-notifications-mini">
          <li class="notif-date-header first">Thursday, December 17, 2026</li>
          <li><div class="s-edge-type-course-materials-add">
            <div class="notif-wrapper"><div class="left">
              <span class="edge-sentence"><a href="/course/8432007550">AP Chinese</a> posted
                <span class="added-item"><span class="visually-hidden">Assignment</span><a href="/assignment/8688170788">Day 9-10 PPR</a></span>,
                <span class="added-item"><span class="visually-hidden">File</span><a href="/course/8432007550/materials/gp/2">Notes.pdf</a></span>
                <span class="edge-time">Dec 17 at 9:23 am</span>
              </span>
            </div></div>
          </div></li>
          <li><div class="s-edge-type-grade-add">
            <div class="notif-wrapper"><div class="left">
              <span class="edge-sentence">A new grade was posted for
                <a href="/assignment/1">First</a>, <a href="/assignment/2">Second</a>
                <span class="edge-time">Dec 17 at 9:24 am</span>
              </span>
            </div><div class="right"><div class="other-items-list"><div class="item-list"><ul>
              <li><a href="/course/8432007550"><div class="profile-picture"><img alt="course" /></div></a>
                <a href="/assignment/1"><span class="grade-item"></span>First</a></li>
              <li><a href="/assignment/2"><span class="grade-item"></span>Second</a></li>
              <li><a href="/assignment/3"><span class="grade-item"></span>Third</a></li>
            </ul></div></div></div></div>
          </div></li>
          <li><div class="s-edge-type-comment-private-add"></div></li>
        </ul>
    "#;

    #[test]
    fn parses_unpadded_date_header() {
        assert_eq!(
            parse_header("Monday, December 7, 2026"),
            NaiveDate::from_ymd_opt(2026, 12, 7)
        );
    }

    #[test]
    fn parses_material_and_grade_notifications() {
        let now = Local::now();
        let notifications = parse_notifications(PAGE, now);
        assert_eq!(notifications.len(), 5);

        assert_eq!(notifications[0].resource_id, "8688170788");
        assert_eq!(notifications[0].title, "Day 9-10 PPR");
        assert_eq!(notifications[0].event, NotificationEvent::MaterialPosted);
        assert_eq!(
            notifications[0].material_type,
            Some(MaterialType::Assignment)
        );
        assert_eq!(notifications[0].course_id, "8432007550");
        assert_eq!(notifications[0].course_title, "AP Chinese");

        assert_eq!(notifications[1].resource_id, "2");
        assert_eq!(notifications[1].material_type, Some(MaterialType::Document));

        // The collapsed list repeats the two visible grades; only unique items remain.
        let grades: Vec<_> = notifications[2..].iter().collect();
        assert_eq!(
            grades
                .iter()
                .map(|n| n.resource_id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        assert!(
            grades
                .iter()
                .all(|n| n.event == NotificationEvent::GradeUpdated)
        );
        assert_eq!(grades[0].course_id, "8432007550");
    }
}
