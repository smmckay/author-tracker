//! HTML views. Pages are rendered on the server; the only JavaScript
//! (static/app.js) makes the status buttons update one row in place
//! instead of reloading the page. Without it, every form still works.

use chrono::{Datelike, NaiveDate};
use maud::{DOCTYPE, Markup, html};

use crate::hardcover::{AuthorSummary, Book, Library, Status, UserBook};

pub const HARDCOVER: &str = "https://hardcover.app";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Upcoming,
    Authors,
    None,
}

pub fn page(title: &str, nav: Nav, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                link rel="icon" href="data:,";
                title { (title) " · Author Tracker" }
                link rel="stylesheet" href=(concat!("/static/app.css?v=", env!("CARGO_PKG_VERSION")));
                script src=(concat!("/static/app.js?v=", env!("CARGO_PKG_VERSION"))) defer {}
            }
            body {
                header.site { div.bar {
                    a.brand href="/" { "Author Tracker" }
                    nav {
                        a href="/" aria-current=[(nav == Nav::Upcoming).then_some("page")] { "Upcoming" }
                        a href="/authors" aria-current=[(nav == Nav::Authors).then_some("page")] { "Authors" }
                    }
                } }
                main { (body) }
            }
        }
    }
}

pub fn error_page(message: &str) -> Markup {
    page(
        "Something went wrong",
        Nav::None,
        html! {
            h1 { "Something went wrong" }
            p.notice.error { (message) }
            p { a href="/" { "Back to upcoming books" } }
        },
    )
}

/// The state of one book row: the book, your library entry, and where the
/// row's forms should send you back to when JavaScript is off.
pub struct Row<'a> {
    pub book: &'a Book,
    pub entry: Option<&'a UserBook>,
    /// On your "Not for me" list (or marked Ignored before the list).
    pub not_for_me: bool,
    pub return_to: &'a str,
    pub today: NaiveDate,
    /// Author whose page this is; their name is left out of the byline.
    pub page_author: Option<i64>,
    pub error: Option<&'a str>,
    /// Show a day-of-month badge (the calendar view).
    pub show_day: bool,
}

pub fn book_row(row: &Row) -> Markup {
    let b = row.book;
    let status = row.entry.and_then(|e| e.status);
    let link = b.slug.as_ref().map(|s| format!("{HARDCOVER}/books/{s}"));
    let dim = row.not_for_me;
    let others: Vec<&str> = b
        .authors
        .iter()
        .filter(|a| Some(a.id) != row.page_author)
        .map(|a| a.name.as_str())
        .collect();

    html! {
        li.book.dim[dim] id={"book-" (b.id)} {
            @if row.show_day { (day_badge(b)) }
            @match (&b.image_url, &link) {
                (Some(img), Some(href)) => a.cover href=(href) target="_blank" rel="noopener" tabindex="-1" {
                    img src=(img) alt="" loading="lazy" decoding="async";
                },
                (Some(img), None) => span.cover { img src=(img) alt="" loading="lazy" decoding="async"; },
                _ => span.cover.blank aria-hidden="true" {},
            }
            div.info {
                @if let Some(href) = &link {
                    a.title href=(href) target="_blank" rel="noopener" { (b.title) }
                } @else {
                    span.title { (b.title) }
                }
                @if let Some(sub) = &b.subtitle { span.subtitle { (sub) } }
                div.meta {
                    span { (release_label(b)) }
                    @if let Some(series) = &b.series_name {
                        span { (series) @if let Some(p) = b.series_position { " #" (fmt_position(p)) } }
                    }
                    @if !others.is_empty() {
                        span { @if row.page_author.is_some() { "with " } (others.join(", ")) }
                    }
                    @if b.compilation { span.pill { "Collection" } }
                    @if let Some(s) = status {
                        @if !matches!(s, Status::WantToRead | Status::Read | Status::Ignored) {
                            span.pill { (s.label()) }
                        }
                    }
                }
                @if let Some(err) = row.error { p.row-error role="alert" { (err) } }
            }
            form.actions method="post" action={"/books/" (b.id) "/status"} data-swap={"#book-" (b.id)} {
                input type="hidden" name="return_to" value=(row.return_to);
                (status_button("read", "Read", status == Some(Status::Read), None))
                (status_button("want", "Want", status == Some(Status::WantToRead), Some("clear")))
                (status_button("ignore", "Not for me", row.not_for_me, Some("unignore")))
            }
        }
    }
}

/// Pressing an active Want or Not-for-me button sends its `clear` action.
/// An active Read button does nothing: clearing would delete the reading
/// history.
fn status_button(action: &str, label: &str, active: bool, clear: Option<&str>) -> Markup {
    let (value, title) = match clear {
        Some(c) if active => (c, Some(format!("Remove “{label}”"))),
        _ => (action, None),
    };
    html! {
        button type="submit" name="action" value=(value) class={"st st-" (action)}
            aria-pressed=(if active { "true" } else { "false" }) title=[title] { (label) }
    }
}

pub fn release_label(b: &Book) -> String {
    match (b.release_date, b.release_year) {
        (Some(d), _) => d.format("%b %-d, %Y").to_string(),
        (None, Some(y)) => y.to_string(),
        (None, None) => "Date unknown".into(),
    }
}

fn plural(n: i64, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn fmt_position(p: f64) -> String {
    if p.fract() == 0.0 {
        format!("{}", p as i64)
    } else {
        format!("{p}")
    }
}

fn avatar(a: &AuthorSummary) -> Markup {
    html! {
        @if let Some(img) = &a.image_url {
            img.avatar src=(img) alt="" loading="lazy" decoding="async";
        } @else {
            span.avatar.blank aria-hidden="true" {
                (a.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
            }
        }
    }
}

pub fn authors_page(followed: &[AuthorSummary], notice: Option<&str>) -> Markup {
    page(
        "Authors",
        Nav::Authors,
        html! {
            h1 { "Authors you follow" }
            (search_form(""))
            @if let Some(n) = notice { p.notice { (n) } }
            @if followed.is_empty() {
                p.empty { "You don't follow any authors yet. Search for one above." }
            } @else {
                ul.authors {
                    @for a in followed {
                        li { a.author href={"/authors/" (a.id)} {
                            (avatar(a))
                            span.name { (a.name) }
                            span.count { (plural(a.books_count, "book")) }
                        } }
                    }
                }
            }
        },
    )
}

fn search_form(q: &str) -> Markup {
    html! {
        form.search method="get" action="/search" role="search" {
            input type="search" name="q" value=(q) placeholder="Find an author" aria-label="Find an author" required;
            button type="submit" { "Search" }
        }
    }
}

pub fn search_page(q: &str, results: &[(AuthorSummary, bool)], return_to: &str) -> Markup {
    page(
        "Search",
        Nav::Authors,
        html! {
            h1 { "Find an author" }
            (search_form(q))
            @if results.is_empty() {
                p.empty { "No authors matched “" (q) "”." }
            } @else {
                ul.authors {
                    @for (a, following) in results {
                        li {
                            a.author href={"/authors/" (a.id)} {
                                (avatar(a))
                                span.name { (a.name) }
                                span.count { (plural(a.books_count, "book")) }
                            }
                            (follow_form(a.id, *following, return_to))
                        }
                    }
                }
            }
        },
    )
}

/// The Follow / Following button. With the script, pressing it swaps in
/// the button the server sends back, so the page isn't reloaded.
pub fn follow_form(author_id: i64, following: bool, return_to: &str) -> Markup {
    let id = format!("follow-{author_id}");
    let swap = format!("#{id}");
    html! {
        @if following {
            form.follow id=(id) data-swap=(swap) method="post" action={"/authors/" (author_id) "/unfollow"} {
                input type="hidden" name="return_to" value=(return_to);
                button type="submit" aria-pressed="true" title="Unfollow" { "Following" }
            }
        } @else {
            form.follow id=(id) data-swap=(swap) method="post" action={"/authors/" (author_id) "/follow"} {
                input type="hidden" name="return_to" value=(return_to);
                button type="submit" aria-pressed="false" { "Follow" }
            }
        }
    }
}

pub struct AuthorView<'a> {
    pub author: &'a AuthorSummary,
    pub following: bool,
    pub upcoming: Vec<&'a Book>,
    pub published: Vec<&'a Book>,
    pub lib: &'a Library,
    pub hidden_obscure: usize,
    pub show_all: bool,
    pub return_to: &'a str,
    pub today: NaiveDate,
}

pub fn author_page(v: &AuthorView) -> Markup {
    let a = v.author;
    let row = |b: &&Book| {
        book_row(&Row {
            book: b,
            entry: v.lib.entry(b.id),
            not_for_me: v.lib.not_for_me(b.id),
            return_to: v.return_to,
            today: v.today,
            page_author: Some(a.id),
            error: None,
            show_day: false,
        })
    };
    page(
        &a.name,
        Nav::Authors,
        html! {
            div.author-head {
                (avatar(a))
                div {
                    h1 { (a.name) }
                    @if let Some(slug) = &a.slug {
                        a.small href={(HARDCOVER) "/authors/" (slug)} target="_blank" rel="noopener" { "View on Hardcover" }
                    }
                }
                (follow_form(a.id, v.following, v.return_to))
            }
            @if !v.upcoming.is_empty() {
                h2 { "Upcoming" }
                ul.books { @for item in &v.upcoming { (row(item)) } }
            }
            h2 { "Published" }
            @if v.published.is_empty() {
                p.empty { "Hardcover lists no published books for this author." }
            } @else {
                ul.books { @for item in &v.published { (row(item)) } }
            }
            div.foot {
                @if v.hidden_obscure > 0 {
                    span {
                        a href={"/authors/" (a.id) "?all=1"} {
                            "Show " (v.hidden_obscure) " more with no Hardcover readers"
                        }
                        " (often translations or duplicate entries)"
                    }
                } @else if v.show_all {
                    a href={"/authors/" (a.id)} { "Hide entries with no Hardcover readers" }
                }
                (refresh_form(&format!("/authors/{}/refresh", a.id), v.return_to))
            }
        },
    )
}

fn refresh_form(action: &str, return_to: &str) -> Markup {
    html! {
        form.refresh method="post" action=(action) {
            input type="hidden" name="return_to" value=(return_to);
            button.link type="submit" title="Book lists are kept for a few hours; this fetches them again" {
                "Re-check Hardcover for new books"
            }
        }
    }
}

pub struct UpcomingView<'a> {
    pub followed_count: usize,
    pub on_list: Vec<(&'a Book, Option<&'a UserBook>)>,
    pub unsorted: Vec<(&'a Book, Option<&'a UserBook>)>,
    pub today: NaiveDate,
}

pub fn upcoming_page(v: &UpcomingView) -> Markup {
    let row = |(b, e): &(&Book, Option<&UserBook>), show_day: bool| {
        book_row(&Row {
            book: b,
            entry: *e,
            not_for_me: false,
            return_to: "/",
            today: v.today,
            page_author: None,
            error: None,
            show_day,
        })
    };
    page(
        "Upcoming",
        Nav::Upcoming,
        html! {
            h1 { "Upcoming books" }
            @if v.followed_count == 0 {
                p.empty { "Follow some authors to see their upcoming books here. " a href="/authors" { "Find authors" } }
            } @else {
                @if v.on_list.is_empty() {
                    p.empty { "Nothing on your list yet. Mark upcoming books as “Want” to add them to this calendar." }
                } @else {
                    @for (label, items) in by_month(&v.on_list) {
                        section.month {
                            h2 { (label) }
                            ul.books.dated {
                                @for item in items { (row(item, true)) }
                            }
                        }
                    }
                }
                @if !v.unsorted.is_empty() {
                    section.unsorted {
                        h2 { "Not sorted yet" }
                        p.hint { "Upcoming books by authors you follow that you haven't marked." }
                        ul.books { @for item in &v.unsorted { (row(item, false)) } }
                    }
                }
                div.foot {
                    a href="/calendar.ics" { "Subscribe in your calendar app" }
                    (refresh_form("/refresh", "/"))
                }
            }
        },
    )
}

fn day_badge(b: &Book) -> Markup {
    html! {
        @match b.release_date {
            Some(d) => span.daynum aria-hidden="true" { span { (d.format("%a")) } strong { (d.day()) } },
            None => span.daynum aria-hidden="true" { span { "TBA" } },
        }
    }
}

/// Rows here are never Not for me: the Upcoming page leaves those out.
/// Groups books (already sorted by date) under month headings; books with
/// only a year go under "<year> · date not announced" after that year's months.
fn by_month<'a, T: Copy>(items: &'a [(&'a Book, T)]) -> Vec<(String, Vec<&'a (&'a Book, T)>)> {
    let mut groups: Vec<(String, Vec<&(&Book, T)>)> = Vec::new();
    for item in items {
        let label = match (item.0.release_date, item.0.release_year) {
            (Some(d), _) => d.format("%B %Y").to_string(),
            (None, Some(y)) => format!("{y} · date not announced"),
            (None, None) => "Date not announced".into(),
        };
        match groups.last_mut() {
            Some((l, v)) if *l == label => v.push(item),
            _ => groups.push((label, vec![item])),
        }
    }
    groups
}

/// Sort key that puts dated books in date order and year-only books after
/// the last month of their year.
pub fn upcoming_sort_key(b: &Book) -> (i32, u32, u32, String) {
    match (b.release_date, b.release_year) {
        (Some(d), _) => (d.year(), d.month(), d.day(), b.title.to_lowercase()),
        (None, Some(y)) => (y, 13, 0, b.title.to_lowercase()),
        (None, None) => (i32::MAX, 0, 0, b.title.to_lowercase()),
    }
}

pub const CSS: &str = include_str!("../static/app.css");
pub const JS: &str = include_str!("../static/app.js");
