use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use chrono::NaiveDate;
use maud::Markup;
use serde::Deserialize;

use crate::catalog::Catalog;
use crate::hardcover::{self, Book, Client, Library, Status};
use crate::{ics, views};

pub struct Config {
    pub api_url: String,
    pub token: String,
    pub catalog_ttl: Duration,
    /// Name of your Hardcover list that holds "Not for me" books.
    pub not_for_me_list: String,
}

pub struct AppState {
    pub client: Client,
    pub catalog: Catalog,
}

type Shared = Arc<AppState>;

pub fn router(config: Config) -> Router {
    let state = Arc::new(AppState {
        client: Client::new(config.api_url, &config.token, &config.not_for_me_list),
        catalog: Catalog::new(config.catalog_ttl),
    });
    Router::new()
        .route("/", get(upcoming))
        .route("/authors", get(authors))
        .route("/search", get(search))
        .route("/authors/{id}", get(author))
        .route("/authors/{id}/follow", post(follow))
        .route("/authors/{id}/unfollow", post(unfollow))
        .route("/authors/{id}/refresh", post(refresh_author))
        .route("/refresh", post(refresh_all))
        .route("/books/{id}/status", post(set_status))
        .route("/calendar.ics", get(calendar))
        .route("/static/app.css", get(css))
        .route("/static/app.js", get(js))
        .route("/healthz", get(|| async { "ok" }))
        .layer(middleware::from_fn(same_origin_posts))
        .with_state(state)
}

/// Errors become a readable page (or, for in-place updates, plain text).
pub struct AppError(hardcover::Error);

impl From<hardcover::Error> for AppError {
    fn from(e: hardcover::Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::warn!(error = %self.0, "request failed");
        let code = match self.0 {
            hardcover::Error::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::BAD_GATEWAY,
        };
        (code, views::error_page(&self.0.to_string())).into_response()
    }
}

type AppResult<T> = Result<T, AppError>;

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// Only redirect to local paths, so a crafted form can't send you elsewhere.
fn safe_return(path: Option<&str>, fallback: &str) -> String {
    match path {
        Some(p) if p.starts_with('/') && !p.starts_with("//") && !p.contains('\\') => p.to_string(),
        _ => fallback.to_string(),
    }
}

/// Rejects form posts that come from another site. The app acts as you on
/// Hardcover, so a page elsewhere must not be able to submit its forms.
async fn same_origin_posts(req: Request, next: Next) -> Response {
    if req.method() == Method::POST && !is_same_origin(req.headers()) {
        return (
            StatusCode::FORBIDDEN,
            "Cross-site form posts are not allowed.",
        )
            .into_response();
    }
    next.run(req).await
}

fn is_same_origin(headers: &HeaderMap) -> bool {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(site) = get("sec-fetch-site") {
        return matches!(site, "same-origin" | "none");
    }
    match (get("origin"), get("host")) {
        (Some(origin), Some(host)) => origin.split_once("://").map(|(_, rest)| rest) == Some(host),
        // Old browsers and non-browser clients send neither header.
        (None, _) => true,
        (Some(_), None) => false,
    }
}

async fn upcoming(State(s): State<Shared>) -> AppResult<Markup> {
    let followed = s.client.followed_authors().await?;
    let ids: Vec<i64> = followed.iter().map(|a| a.id).collect();
    let catalog = s.catalog.books_for(&s.client, &ids).await?;
    let today = today();

    let mut seen = HashSet::new();
    let mut books: Vec<&Book> = ids
        .iter()
        .filter_map(|id| catalog.get(id))
        .flat_map(|list| list.iter())
        .filter(|b| b.is_upcoming(today) && seen.insert(b.id))
        .collect();
    books.sort_by_key(|b| views::upcoming_sort_key(b));

    let book_ids: Vec<i64> = books.iter().map(|b| b.id).collect();
    let lib = s.client.library(&book_ids).await?;

    let mut on_list = Vec::new();
    let mut unsorted = Vec::new();
    for b in books {
        if lib.not_for_me(b.id) {
            continue;
        }
        let e = lib.entry(b.id);
        match e.and_then(|e| e.status) {
            Some(Status::WantToRead | Status::CurrentlyReading | Status::Paused) => {
                on_list.push((b, e))
            }
            None => unsorted.push((b, e)),
            Some(_) => {}
        }
    }
    Ok(views::upcoming_page(&views::UpcomingView {
        followed_count: followed.len(),
        on_list,
        unsorted,
        today,
    }))
}

async fn authors(State(s): State<Shared>) -> AppResult<Markup> {
    let followed = s.client.followed_authors().await?;
    Ok(views::authors_page(&followed, None))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn search(State(s): State<Shared>, Query(q): Query<SearchQuery>) -> AppResult<Response> {
    let q = q.q.unwrap_or_default();
    let q = q.trim();
    if q.is_empty() {
        return Ok(Redirect::to("/authors").into_response());
    }
    let (found, followed) =
        tokio::try_join!(s.client.search_authors(q), s.client.followed_authors())?;
    let followed: HashSet<i64> = followed.iter().map(|a| a.id).collect();
    let results: Vec<_> = found
        .into_iter()
        .map(|a| {
            let f = followed.contains(&a.id);
            (a, f)
        })
        .collect();
    let return_to = format!("/search?q={}", urlencode(q));
    Ok(views::search_page(q, &results, &return_to).into_response())
}

#[derive(Deserialize)]
struct AuthorQuery {
    all: Option<String>,
}

async fn author(
    State(s): State<Shared>,
    Path(id): Path<i64>,
    Query(q): Query<AuthorQuery>,
) -> AppResult<Response> {
    let catalog = s.catalog.books_for(&s.client, &[id]).await?;
    let books = catalog.get(&id).cloned().unwrap_or_default();
    let book_ids: Vec<i64> = books.iter().map(|b| b.id).collect();
    let (author, following, lib) = s.client.author_page_state(id, &book_ids).await?;
    let Some(author) = author else {
        return Ok((
            StatusCode::NOT_FOUND,
            views::error_page("Hardcover has no author with that id."),
        )
            .into_response());
    };
    let today = today();
    let show_all = q.all.is_some();

    let mut upcoming = Vec::new();
    let mut published = Vec::new();
    let mut hidden_obscure = 0;
    for b in books.iter() {
        if b.is_upcoming(today) {
            upcoming.push(b);
        } else if !show_all && b.users_count == 0 && !lib.knows(b.id) {
            hidden_obscure += 1;
        } else {
            published.push(b);
        }
    }
    upcoming.sort_by_key(|b| views::upcoming_sort_key(b));

    let return_to = if show_all {
        format!("/authors/{id}?all=1")
    } else {
        format!("/authors/{id}")
    };
    Ok(views::author_page(&views::AuthorView {
        author: &author,
        following,
        upcoming,
        published,
        lib: &lib,
        hidden_obscure,
        show_all,
        return_to: &return_to,
        today,
    })
    .into_response())
}

#[derive(Deserialize)]
struct ReturnForm {
    return_to: Option<String>,
}

async fn follow(
    State(s): State<Shared>,
    Path(id): Path<i64>,
    Form(f): Form<ReturnForm>,
) -> AppResult<Redirect> {
    s.client.follow_author(id).await?;
    Ok(Redirect::to(&safe_return(
        f.return_to.as_deref(),
        &format!("/authors/{id}"),
    )))
}

async fn unfollow(
    State(s): State<Shared>,
    Path(id): Path<i64>,
    Form(f): Form<ReturnForm>,
) -> AppResult<Redirect> {
    s.client.unfollow_author(id).await?;
    Ok(Redirect::to(&safe_return(
        f.return_to.as_deref(),
        &format!("/authors/{id}"),
    )))
}

async fn refresh_author(
    State(s): State<Shared>,
    Path(id): Path<i64>,
    Form(f): Form<ReturnForm>,
) -> Redirect {
    s.catalog.invalidate(id).await;
    Redirect::to(&safe_return(
        f.return_to.as_deref(),
        &format!("/authors/{id}"),
    ))
}

async fn refresh_all(State(s): State<Shared>, Form(f): Form<ReturnForm>) -> Redirect {
    s.catalog.invalidate_all().await;
    Redirect::to(&safe_return(f.return_to.as_deref(), "/"))
}

#[derive(Deserialize)]
struct StatusForm {
    action: String,
    return_to: Option<String>,
}

/// Sets a book's status or "Not for me" list membership in Hardcover, then
/// reads both back so the row
/// shows what Hardcover actually holds (a write reported as failed can
/// still have landed, and the entry may have changed elsewhere).
async fn set_status(
    State(s): State<Shared>,
    Path(book_id): Path<i64>,
    headers: HeaderMap,
    Form(f): Form<StatusForm>,
) -> AppResult<Response> {
    let fragment = headers.get("x-requested-with").is_some();
    let return_to = safe_return(f.return_to.as_deref(), "/");

    let outcome = apply_status(&s.client, book_id, &f.action).await;
    if !fragment {
        return match outcome {
            Ok(()) => Ok(Redirect::to(&return_to).into_response()),
            Err(e) => Ok((StatusCode::BAD_REQUEST, views::error_page(&e)).into_response()),
        };
    }

    let book = match s.catalog.find_book(book_id).await {
        Some(b) => b,
        None => s
            .client
            .book(book_id)
            .await?
            .ok_or_else(|| hardcover::Error::Api("book not found".into()))?,
    };
    let lib = s.client.library(&[book_id]).await?;
    let page_author =
        author_from_return(&return_to).filter(|a| book.authors.iter().any(|x| x.id == *a));
    let error = outcome.err();
    let row = views::book_row(&views::Row {
        book: &book,
        entry: lib.entry(book_id),
        not_for_me: lib.not_for_me(book_id),
        return_to: &return_to,
        today: today(),
        page_author,
        error: error.as_deref(),
        show_day: return_to == "/" && book.is_upcoming(today()),
    });
    Ok((
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        row.into_string(),
    )
        .into_response())
}

fn author_from_return(path: &str) -> Option<i64> {
    path.strip_prefix("/authors/")?
        .split(['?', '/'])
        .next()?
        .parse()
        .ok()
}

const KEEPS_HISTORY: &str = "Not removed: this book has a rating, review, notes or reading history in \
     Hardcover, and removing it there would delete them. Change it on Hardcover instead.";

/// Actions: `read` and `want` set a status and take the book off the "Not
/// for me" list; `ignore` puts it on the list and drops a plain Want entry;
/// `clear` removes a Want entry; `unignore` takes it off the list (and
/// clears an Ignored status set before the list was used).
async fn apply_status(client: &Client, book_id: i64, action: &str) -> Result<(), String> {
    if !matches!(action, "read" | "want" | "ignore" | "clear" | "unignore") {
        return Err(format!("Unknown action “{action}”."));
    }
    let lib = client
        .library(&[book_id])
        .await
        .map_err(|e| e.to_string())?;
    apply(client, &lib, book_id, action)
        .await
        .map_err(|e| e.to_string())
}

/// Removes the library entry, unless it holds data that would be lost or
/// its status is not one this app sets and clears.
async fn remove_entry(client: &Client, lib: &Library, book_id: i64) -> Result<(), String> {
    let Some(e) = lib.entry(book_id) else {
        return Ok(());
    };
    if !matches!(e.status, Some(Status::WantToRead | Status::Ignored)) || e.has_user_data {
        return Err(KEEPS_HISTORY.into());
    }
    client
        .remove_user_book(e.id)
        .await
        .map_err(|e| e.to_string())
}

async fn apply(client: &Client, lib: &Library, book_id: i64, action: &str) -> Result<(), String> {
    let err = |e: hardcover::Error| e.to_string();
    let entry = lib.entry(book_id);
    let listed = lib.listed.get(&book_id).copied();
    match action {
        "read" | "want" => {
            let wanted = if action == "read" {
                Status::Read
            } else {
                Status::WantToRead
            };
            match entry {
                Some(e) if e.status == Some(wanted) => {}
                Some(e) => client
                    .set_user_book_status(e.id, wanted)
                    .await
                    .map_err(err)?,
                None => client.add_user_book(book_id, wanted).await.map_err(err)?,
            }
            if let Some(id) = listed {
                client.remove_from_list(id).await.map_err(err)?;
            }
            Ok(())
        }
        "ignore" => {
            if listed.is_none() {
                let list = client.not_for_me_list_id(true).await.map_err(err)?;
                let list = list.ok_or("Hardcover did not create the list")?;
                client.add_to_list(list, book_id).await.map_err(err)?;
            }
            // A plain Want (or old Ignored) entry would contradict the list.
            // Anything carrying history stays; Hardcover keeps both.
            match entry {
                Some(e)
                    if matches!(e.status, Some(Status::WantToRead | Status::Ignored))
                        && !e.has_user_data =>
                {
                    client.remove_user_book(e.id).await.map_err(err)
                }
                _ => Ok(()),
            }
        }
        "unignore" => {
            if let Some(id) = listed {
                client.remove_from_list(id).await.map_err(err)?;
            }
            match entry {
                Some(e) if e.status == Some(Status::Ignored) => {
                    remove_entry(client, lib, book_id).await
                }
                _ => Ok(()),
            }
        }
        _ => remove_entry(client, lib, book_id).await,
    }
}

async fn calendar(State(s): State<Shared>) -> AppResult<Response> {
    let followed = s.client.followed_authors().await?;
    let ids: Vec<i64> = followed.iter().map(|a| a.id).collect();
    let catalog = s.catalog.books_for(&s.client, &ids).await?;
    let today = today();
    let mut seen = HashSet::new();
    let books: Vec<&Book> = ids
        .iter()
        .filter_map(|id| catalog.get(id))
        .flat_map(|l| l.iter())
        .filter(|b| b.release_date.is_some_and(|d| d >= today) && seen.insert(b.id))
        .collect();
    let book_ids: Vec<i64> = books.iter().map(|b| b.id).collect();
    let lib = s.client.library(&book_ids).await?;
    let wanted: Vec<&Book> = books
        .into_iter()
        .filter(|b| !lib.not_for_me(b.id))
        .filter(|b| {
            lib.entry(b.id).and_then(|e| e.status).is_some_and(|st| {
                matches!(
                    st,
                    Status::WantToRead | Status::CurrentlyReading | Status::Paused
                )
            })
        })
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, "text/calendar; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "inline; filename=\"upcoming-books.ics\"",
            ),
        ],
        ics::calendar(&wanted, chrono::Utc::now()),
    )
        .into_response())
}

async fn css() -> Response {
    static_file("text/css; charset=utf-8", views::CSS)
}

async fn js() -> Response {
    static_file("text/javascript; charset=utf-8", views::JS)
}

fn static_file(ct: &'static str, body: &'static str) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, ct)
        .header(header::CACHE_CONTROL, "public, max-age=86400")
        .body(Body::from(body))
        .unwrap()
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_paths_stay_local() {
        assert_eq!(safe_return(Some("/authors/1"), "/"), "/authors/1");
        assert_eq!(safe_return(Some("//evil.example"), "/"), "/");
        assert_eq!(safe_return(Some("https://evil.example"), "/"), "/");
        assert_eq!(safe_return(Some("/\\evil"), "/"), "/");
        assert_eq!(safe_return(None, "/x"), "/x");
    }

    #[test]
    fn origin_check() {
        let mut h = HeaderMap::new();
        assert!(is_same_origin(&h));
        h.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!is_same_origin(&h));
        h.insert("sec-fetch-site", "same-origin".parse().unwrap());
        assert!(is_same_origin(&h));
        let mut h = HeaderMap::new();
        h.insert("origin", "http://books.lan:8080".parse().unwrap());
        h.insert("host", "books.lan:8080".parse().unwrap());
        assert!(is_same_origin(&h));
        h.insert("origin", "http://evil.example".parse().unwrap());
        assert!(!is_same_origin(&h));
    }

    #[test]
    fn author_id_from_return_path() {
        assert_eq!(author_from_return("/authors/42?all=1"), Some(42));
        assert_eq!(author_from_return("/"), None);
    }
}
