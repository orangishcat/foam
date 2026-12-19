use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::America::Los_Angeles;
use scraper::{ElementRef, Html, Selector};

pub fn parse(body: &str) -> Html {
    Html::parse_document(body)
}

pub fn select<'a>(root: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    root.select(&selector(css)).collect()
}

pub fn select_first<'a>(root: ElementRef<'a>, css: &str) -> Option<ElementRef<'a>> {
    root.select(&selector(css)).next()
}

fn selector(css: &str) -> Selector {
    Selector::parse(css).unwrap_or_else(|error| panic!("invalid selector {css}: {error}"))
}

pub fn attr(element: ElementRef, name: &str) -> String {
    element.attr(name).unwrap_or_default().trim().to_owned()
}

pub fn text(element: ElementRef) -> String {
    normalize(&element.text().collect::<String>())
}

/// An element's text without the text of its nested `class` labels, such as a
/// heading's lesson-plan button or a file name's tooltip copy.
pub fn text_without(element: ElementRef, class: &str) -> String {
    let full = text(element);
    let label = select_first(element, &format!(".{class}"))
        .map(text)
        .unwrap_or_default();
    normalize(&full.replacen(&label, "", 1))
}

pub fn inner_html(element: ElementRef) -> String {
    element.inner_html()
}

fn normalize(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a school-local date such as `Due: Wednesday, August 19, 2026 at 11:59 pm`
/// or the ` Aug 14, 2026 at 2:58 pm` form used by submission lists. Schoology
/// renders these in Pacific time.
pub fn parse_local_datetime(value: &str) -> Option<DateTime<Utc>> {
    let value = normalize(value);
    let value = value.strip_prefix("Due:").unwrap_or(&value).trim();
    let (date, time) = value.rsplit_once(" at ")?;
    let date = match date.split_once(", ") {
        Some((weekday, rest))
            if weekday.chars().all(char::is_alphabetic) && rest.contains(',') =>
        {
            rest
        }
        _ => date,
    };
    let time = NaiveTime::parse_from_str(&time.to_ascii_uppercase(), "%I:%M %p").ok()?;
    let date = ["%B %d, %Y", "%b %d, %Y"]
        .into_iter()
        .find_map(|format| NaiveDate::parse_from_str(date, format).ok())?;
    Los_Angeles
        .from_local_datetime(&NaiveDateTime::new(date, time))
        .earliest()
        .map(|local| local.with_timezone(&Utc))
}

/// Parse a numeric grade or point value. Non-numeric values are letter grades.
pub fn parse_number(value: &str) -> Option<f64> {
    value
        .trim()
        .trim_start_matches('/')
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

/// Parse a Schoology file size such as `326 KB` into bytes.
pub fn parse_size(value: &str) -> i64 {
    let mut parts = value.split_whitespace();
    let Some(amount) = parts.next().and_then(|amount| amount.parse::<f64>().ok()) else {
        return 0;
    };
    let multiplier = match parts.next().unwrap_or("KB").to_ascii_uppercase().as_str() {
        "GB" => 1024.0 * 1024.0 * 1024.0,
        "MB" => 1024.0 * 1024.0,
        "B" => 1.0,
        _ => 1024.0,
    };
    (amount * multiplier).round() as i64
}
