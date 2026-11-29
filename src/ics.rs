//! An iCalendar (RFC 5545) feed of the upcoming books on your list, as
//! all-day events, so release dates show up in any calendar app.

use chrono::{DateTime, Days, Utc};

use crate::hardcover::Book;
use crate::views::HARDCOVER;

pub fn calendar(books: &[&Book], now: DateTime<Utc>) -> String {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//author-tracker//upcoming books//EN".to_string(),
        "CALSCALE:GREGORIAN".to_string(),
        "X-WR-CALNAME:Upcoming books".to_string(),
        "REFRESH-INTERVAL;VALUE=DURATION:PT12H".to_string(),
    ];
    for b in books {
        let Some(date) = b.release_date else { continue };
        let end = date.checked_add_days(Days::new(1)).unwrap_or(date);
        let authors = b
            .authors
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let summary = if authors.is_empty() {
            b.title.clone()
        } else {
            format!("{} — {}", b.title, authors)
        };
        lines.push("BEGIN:VEVENT".into());
        lines.push(format!("UID:hardcover-book-{}@author-tracker", b.id));
        lines.push(format!("DTSTAMP:{stamp}"));
        lines.push(format!("DTSTART;VALUE=DATE:{}", date.format("%Y%m%d")));
        lines.push(format!("DTEND;VALUE=DATE:{}", end.format("%Y%m%d")));
        lines.push(format!("SUMMARY:{}", escape(&summary)));
        if let Some(slug) = &b.slug {
            let url = format!("{HARDCOVER}/books/{slug}");
            lines.push(format!("URL:{url}"));
            lines.push(format!("DESCRIPTION:{}", escape(&url)));
        }
        lines.push("TRANSP:TRANSPARENT".into());
        lines.push("END:VEVENT".into());
    }
    lines.push("END:VCALENDAR".into());

    let mut out = String::new();
    for line in lines {
        fold(&line, &mut out);
    }
    out
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Folds a content line at 75 octets without splitting a UTF-8 character.
fn fold(line: &str, out: &mut String) {
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardcover::BookAuthor;
    use chrono::{NaiveDate, TimeZone};

    #[test]
    fn builds_folded_escaped_events() {
        let book = Book {
            id: 7,
            title: "Semicolons; Commas, and a very long title that will need folding past seventy-five octets ✓".into(),
            subtitle: None,
            slug: Some("x".into()),
            release_date: NaiveDate::from_ymd_opt(2027, 3, 2),
            release_year: Some(2027),
            image_url: None,
            series_name: None,
            series_position: None,
            compilation: false,
            users_count: 1,
            authors: vec![BookAuthor { id: 1, name: "A. Writer".into() }],
        };
        let ics = calendar(
            &[&book],
            Utc.with_ymd_and_hms(2026, 11, 28, 0, 0, 0).unwrap(),
        );
        assert!(ics.contains("DTSTART;VALUE=DATE:20270302\r\n"));
        assert!(ics.contains("DTEND;VALUE=DATE:20270303\r\n"));
        assert!(ics.contains("Semicolons\\; Commas\\,"));
        for line in ics.split("\r\n") {
            assert!(line.len() <= 75, "line too long: {line}");
        }
        assert!(ics.ends_with("END:VCALENDAR\r\n"));
    }
}
