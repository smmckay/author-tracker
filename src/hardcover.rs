//! A small client for the Hardcover GraphQL API.
//!
//! Hardcover is the source of truth for everything: which authors are
//! followed (`follows` rows with `followable_type: "Author"`), the reading
//! status of each book (`user_books.status_id`), which books are "Not for
//! me" (membership of one of your lists, by name), and the catalog itself.
//!
//! Every top-level field in a request costs one unit of the rate limit
//! (60/minute, bursts of 10, 5,000/day on the free plan) and nested fields
//! are free, so your own data is read in one query nested under `me`, and
//! writes return what they stored instead of being read back. Requests wait
//! for the local [`Budget`] rather than run into Hardcover's limit.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::NaiveDate;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::ratelimit::{Budget, query_cost};

pub const DEFAULT_API_URL: &str = "https://api.hardcover.app/v1/graphql";

/// Books per page when listing an author's catalog. Hardcover caps `books`
/// at 1,000 rows per request.
const BOOKS_PAGE: i64 = 500;

/// Name of the list that holds "Not for me" books, unless configured.
pub const DEFAULT_NOT_FOR_ME_LIST: &str = "Not for me";

/// `privacy_setting_id` for a list only you can see.
const PRIVATE: i64 = 3;

/// Longest a request waits for rate-limit tokens, locally or after a 429,
/// before giving up and showing the rate-limit error.
const MAX_WAIT: Duration = Duration::from_secs(10);

/// Hardcover's reading statuses (`user_book_statuses`). This app never sets
/// `Ignored` (it hides the book on Hardcover), but still honours it as "Not
/// for me" on books marked that way before the list existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    WantToRead,
    CurrentlyReading,
    Read,
    Paused,
    DidNotFinish,
    Ignored,
}

impl Status {
    pub fn from_id(id: i64) -> Option<Self> {
        Some(match id {
            1 => Self::WantToRead,
            2 => Self::CurrentlyReading,
            3 => Self::Read,
            4 => Self::Paused,
            5 => Self::DidNotFinish,
            6 => Self::Ignored,
            _ => return None,
        })
    }

    pub fn id(self) -> i64 {
        match self {
            Self::WantToRead => 1,
            Self::CurrentlyReading => 2,
            Self::Read => 3,
            Self::Paused => 4,
            Self::DidNotFinish => 5,
            Self::Ignored => 6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WantToRead => "Want to read",
            Self::CurrentlyReading => "Reading",
            Self::Read => "Read",
            Self::Paused => "Paused",
            Self::DidNotFinish => "Did not finish",
            Self::Ignored => "Not interested",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "Hardcover rejected the API token ({0}). It may have expired or been revoked; create a new one at hardcover.app/account/api."
    )]
    Unauthorized(String),
    #[error("The API token is missing a permission: {0}")]
    Forbidden(String),
    #[error("Hardcover's rate limit was reached. Try again in {0} seconds.")]
    RateLimited(u64),
    #[error("Hardcover returned an error: {0}")]
    Api(String),
    #[error("Hardcover is unavailable right now ({0}). Try again shortly.")]
    Unavailable(String),
    #[error("Could not reach Hardcover: {0}")]
    Transport(String),
    #[error("Unexpected response from Hardcover: {0}")]
    Decode(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct AuthorSummary {
    pub id: i64,
    pub name: String,
    pub slug: Option<String>,
    pub image_url: Option<String>,
    pub books_count: i64,
}

#[derive(Debug, Clone)]
pub struct BookAuthor {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Book {
    pub id: i64,
    pub title: String,
    pub subtitle: Option<String>,
    pub slug: Option<String>,
    pub release_date: Option<NaiveDate>,
    pub release_year: Option<i32>,
    pub image_url: Option<String>,
    pub series_name: Option<String>,
    pub series_position: Option<f64>,
    pub compilation: bool,
    pub users_count: i64,
    pub authors: Vec<BookAuthor>,
}

impl Book {
    /// True if the book comes out on or after `today`. A book with only a
    /// release year counts as upcoming when that year is after this one.
    pub fn is_upcoming(&self, today: NaiveDate) -> bool {
        match (self.release_date, self.release_year) {
            (Some(d), _) => d >= today,
            (None, Some(y)) => y > chrono::Datelike::year(&today),
            (None, None) => false,
        }
    }
}

/// The parts of a library entry this app reads.
#[derive(Debug, Clone)]
pub struct UserBook {
    pub id: i64,
    pub book_id: i64,
    pub status: Option<Status>,
    /// True when the entry carries data that deleting it would lose
    /// (a rating, review, private notes or reading history).
    pub has_user_data: bool,
}

/// Your own data for a set of books: library entries and "Not for me"
/// list membership, both keyed by book id.
#[derive(Debug, Default, Clone)]
pub struct Library {
    pub entries: HashMap<i64, UserBook>,
    /// Book id -> `list_books` row id on the "Not for me" list.
    pub listed: HashMap<i64, i64>,
    /// The "Not for me" list, if you have one yet.
    pub list_id: Option<i64>,
}

impl Library {
    pub fn entry(&self, book_id: i64) -> Option<&UserBook> {
        self.entries.get(&book_id)
    }

    /// On the "Not for me" list, or marked Ignored before the list was used.
    pub fn not_for_me(&self, book_id: i64) -> bool {
        self.listed.contains_key(&book_id)
            || self.entry(book_id).and_then(|e| e.status) == Some(Status::Ignored)
    }

    /// True when you have done anything at all with the book.
    pub fn knows(&self, book_id: i64) -> bool {
        self.entries.contains_key(&book_id) || self.listed.contains_key(&book_id)
    }

    fn from_me(me: RawMe) -> Self {
        Self {
            entries: me
                .user_books
                .into_iter()
                .map(RawUserBook::into_user_book)
                .map(|e| (e.book_id, e))
                .collect(),
            listed: me
                .lists
                .iter()
                .flat_map(|l| &l.list_books)
                .map(|lb| (lb.book_id, lb.id))
                .collect(),
            list_id: me.lists.first().map(|l| l.id),
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    url: String,
    auth: String,
    me: OnceCell<i64>,
    not_for_me_list: String,
    budget: Mutex<Budget>,
}

impl Client {
    /// `burst` is your plan's burst limit (10 on the free plan); Hardcover's
    /// replies correct it if it's set too high.
    pub fn new(url: String, token: &str, not_for_me_list: &str, burst: u32) -> Self {
        let token = token.trim();
        let auth = if token.to_ascii_lowercase().starts_with("bearer ") {
            token.to_string()
        } else {
            format!("Bearer {token}")
        };
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                "author-tracker/",
                env!("CARGO_PKG_VERSION"),
                " (personal author and release tracker)"
            ))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("HTTP client");
        Self {
            http,
            url,
            auth,
            me: OnceCell::new(),
            not_for_me_list: not_for_me_list.trim().to_string(),
            budget: Mutex::new(Budget::new(f64::from(burst), Instant::now())),
        }
    }

    /// Sends one GraphQL request, first waiting for rate-limit tokens. A
    /// `429` with a short `Retry-After` is waited out and retried once;
    /// a refused request did nothing, so retrying a mutation is safe.
    async fn gql<T: DeserializeOwned>(&self, query: &str, variables: Value) -> Result<T> {
        let cost = query_cost(query);
        let body = json!({ "query": query, "variables": variables });
        let mut retried = false;
        loop {
            let wait = self
                .budget
                .lock()
                .unwrap()
                .take(cost, Instant::now(), MAX_WAIT)
                .map_err(|w| Error::RateLimited(w.as_secs_f64().ceil() as u64))?;
            if !wait.is_zero() {
                tracing::debug!(?wait, cost, "waiting for rate-limit tokens");
                tokio::time::sleep(wait).await;
            }
            match self.send(&body).await {
                Err(Error::RateLimited(secs)) => {
                    self.budget.lock().unwrap().exhausted(Instant::now());
                    let after = Duration::from_secs(secs);
                    if retried || after > MAX_WAIT {
                        return Err(Error::RateLimited(secs));
                    }
                    tracing::info!(secs, "rate limited by Hardcover; retrying once");
                    retried = true;
                    tokio::time::sleep(after).await;
                }
                Err(e) => return Err(e),
                Ok(data) => {
                    return serde_json::from_value(data).map_err(|e| Error::Decode(e.to_string()));
                }
            }
        }
    }

    /// One attempt, returning the response's `data`.
    async fn send(&self, body: &Value) -> Result<Value> {
        let resp = self
            .http
            .post(&self.url)
            .header("authorization", &self.auth)
            .json(body)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    Error::Unavailable("no answer within 20 seconds".into())
                } else {
                    Error::Transport(e.to_string())
                }
            })?;

        let status = resp.status();
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<f64>().ok())
        };
        let retry_after = header("retry-after").map(|s| s.max(0.0).ceil() as u64);
        self.budget.lock().unwrap().observe(
            header("x-ratelimit-limit"),
            header("x-ratelimit-remaining"),
            Instant::now(),
        );
        let body = resp
            .text()
            .await
            .map_err(|e| Error::Transport(e.to_string()))?;
        let parsed: Option<Value> = serde_json::from_str(&body).ok();
        let describe = || {
            parsed
                .as_ref()
                .and_then(|v| {
                    v.get("error_description")
                        .or_else(|| v.get("message"))
                        .or_else(|| v.get("error"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| truncate(&body, 200))
        };

        match status.as_u16() {
            200 => {}
            401 => return Err(Error::Unauthorized(describe())),
            403 => {
                let scope = parsed
                    .as_ref()
                    .and_then(|v| v.get("scope").and_then(Value::as_str))
                    .map(|s| format!("{} (needs: {s})", describe()))
                    .unwrap_or_else(describe);
                return Err(Error::Forbidden(scope));
            }
            429 => return Err(Error::RateLimited(retry_after.unwrap_or(60))),
            408 | 502 | 503 | 504 => return Err(Error::Unavailable(format!("HTTP {status}"))),
            _ => return Err(Error::Api(format!("HTTP {status}: {}", describe()))),
        }

        let parsed = parsed.ok_or_else(|| Error::Decode(truncate(&body, 200)))?;
        if let Some(errors) = parsed.get("errors").and_then(Value::as_array)
            && !errors.is_empty()
        {
            let msg = errors
                .iter()
                .map(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Err(Error::Api(msg));
        }
        Ok(parsed.get("data").cloned().unwrap_or(Value::Null))
    }

    /// The token owner's user id. Fetched once per process.
    pub async fn me(&self) -> Result<i64> {
        self.me
            .get_or_try_init(|| async {
                #[derive(Deserialize)]
                struct D {
                    me: Vec<IdOnly>,
                }
                let d: D = self.gql("query Me { me { id } }", json!({})).await?;
                d.me.first()
                    .map(|m| m.id)
                    .ok_or_else(|| Error::Decode("`me` returned no user".into()))
            })
            .await
            .copied()
    }

    pub async fn followed_authors(&self) -> Result<Vec<AuthorSummary>> {
        let me = self.me().await?;
        #[derive(Deserialize)]
        struct D {
            follows: Vec<FollowRow>,
        }
        #[derive(Deserialize)]
        struct FollowRow {
            author: Option<RawAuthor>,
        }
        let d: D = self
            .gql(
                &format!(
                    "query Followed($me: bigint!) {{
                       follows(where: {{user_id: {{_eq: $me}}, followable_type: {{_eq: \"Author\"}}}},
                               order_by: {{id: asc}}, limit: 1000) {{
                         author {{ {AUTHOR_FIELDS} }}
                       }}
                     }}"
                ),
                json!({ "me": me }),
            )
            .await?;
        let mut authors: Vec<_> = d
            .follows
            .into_iter()
            .filter_map(|f| f.author)
            .map(RawAuthor::into_summary)
            .collect();
        authors.sort_by_key(|a| a.name.to_lowercase());
        Ok(authors)
    }

    pub async fn follow_author(&self, author_id: i64) -> Result<()> {
        #[derive(Deserialize)]
        struct D {
            insert_follow: Option<MutResult>,
        }
        let d: D = self
            .gql(
                "mutation Follow($a: Int!) {
                   insert_follow(followable_id: $a, followable_type: \"Author\") { id error }
                 }",
                json!({ "a": author_id }),
            )
            .await?;
        d.insert_follow.unwrap_or_default().check()
    }

    pub async fn unfollow_author(&self, author_id: i64) -> Result<()> {
        #[derive(Deserialize)]
        struct D {
            delete_follow: Option<MutResult>,
        }
        let d: D = self
            .gql(
                "mutation Unfollow($a: Int!) {
                   delete_follow(followable_id: $a, followable_type: \"Author\") { success error }
                 }",
                json!({ "a": author_id }),
            )
            .await?;
        d.delete_follow.unwrap_or_default().check()
    }

    pub async fn authors_by_ids(&self, ids: &[i64]) -> Result<Vec<AuthorSummary>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        #[derive(Deserialize)]
        struct D {
            authors: Vec<RawAuthor>,
        }
        let d: D = self
            .gql(
                &format!(
                    "query Authors($ids: [Int!]!) {{
                       authors(where: {{id: {{_in: $ids}}}}) {{ {AUTHOR_FIELDS} }}
                     }}"
                ),
                json!({ "ids": ids }),
            )
            .await?;
        Ok(d.authors.into_iter().map(RawAuthor::into_summary).collect())
    }

    /// Author search, in Hardcover's ranking order. Costs two requests:
    /// `search` must be alone in its request, and its documents are raw
    /// search-engine JSON, so the matches are re-read from `authors`.
    pub async fn search_authors(&self, q: &str) -> Result<Vec<AuthorSummary>> {
        #[derive(Deserialize)]
        struct D {
            search: Option<SearchOut>,
        }
        #[derive(Deserialize)]
        struct SearchOut {
            #[serde(default)]
            ids: Vec<Value>,
        }
        let d: D = self
            .gql(
                "query Find($q: String!) {
                   search(query: $q, query_type: \"author\", per_page: 15) { ids }
                 }",
                json!({ "q": q }),
            )
            .await?;
        let ids: Vec<i64> = d
            .search
            .map(|s| s.ids)
            .unwrap_or_default()
            .iter()
            .filter_map(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .collect();
        let mut found = self.authors_by_ids(&ids).await?;
        found.sort_by_key(|a| ids.iter().position(|i| *i == a.id).unwrap_or(usize::MAX));
        Ok(found)
    }

    /// Every book the given authors wrote (author role only, no merged
    /// duplicates or partial books), newest first. Pages through results.
    pub async fn books_by_authors(&self, author_ids: &[i64]) -> Result<Vec<Book>> {
        if author_ids.is_empty() {
            return Ok(vec![]);
        }
        #[derive(Deserialize)]
        struct D {
            books: Vec<RawBook>,
        }
        let query = format!(
            "query AuthorBooks($ids: [Int!]!, $limit: Int!, $offset: Int!) {{
               books(
                 where: {{
                   canonical_id: {{_is_null: true}}
                   is_partial_book: {{_eq: false}}
                   contributions: {{author_id: {{_in: $ids}}, {AUTHOR_ROLE_FILTER}}}
                 }}
                 order_by: [{{release_date: desc_nulls_last}}, {{id: asc}}]
                 limit: $limit
                 offset: $offset
               ) {{
                 id title subtitle slug release_date release_year compilation users_count
                 image {{ url }}
                 featured_book_series {{ position series {{ name }} }}
                 contributions(where: {{{AUTHOR_ROLE_FILTER}}}) {{ author {{ id name }} }}
               }}
             }}"
        );
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let d: D = self
                .gql(
                    &query,
                    json!({ "ids": author_ids, "limit": BOOKS_PAGE, "offset": offset }),
                )
                .await?;
            let n = d.books.len() as i64;
            out.extend(d.books.into_iter().map(RawBook::into_book));
            if n < BOOKS_PAGE {
                break;
            }
            offset += BOOKS_PAGE;
        }
        Ok(out)
    }

    /// Your library entries and "Not for me" list membership for the given
    /// books. Read through `me`, so it costs one rate-limit unit. Never
    /// cached: both change through Hardcover's own apps too.
    pub async fn library(&self, book_ids: &[i64]) -> Result<Library> {
        if book_ids.is_empty() {
            return Ok(Library::default());
        }
        #[derive(Deserialize)]
        struct D {
            me: Vec<RawMe>,
        }
        let d: D = self
            .gql(
                &format!(
                    "query Library($ids: [Int!]!, $list: String!) {{
                       me {{ {MY_BOOKS} }}
                     }}"
                ),
                json!({ "ids": book_ids, "list": self.not_for_me_list }),
            )
            .await?;
        let me = d.me.into_iter().next().ok_or_else(no_me)?;
        Ok(Library::from_me(me))
    }

    /// Whether you follow the author, and your data for their books, in
    /// one rate-limit unit.
    pub async fn author_state(&self, author_id: i64, book_ids: &[i64]) -> Result<(bool, Library)> {
        let me = self.me().await?;
        #[derive(Deserialize)]
        struct D {
            me: Vec<RawMe>,
        }
        let d: D = self
            .gql(
                &format!(
                    "query AuthorState($ids: [Int!]!, $list: String!, $me: bigint!, $a: bigint!) {{
                       me {{
                         {MY_BOOKS}
                         follows(where: {{user_id: {{_eq: $me}}, followable_type: {{_eq: \"Author\"}},
                                         followable_id: {{_eq: $a}}}}, limit: 1) {{ id }}
                       }}
                     }}"
                ),
                json!({ "ids": book_ids, "list": self.not_for_me_list, "me": me, "a": author_id }),
            )
            .await?;
        let me = d.me.into_iter().next().ok_or_else(no_me)?;
        let following = !me.follows.is_empty();
        Ok((following, Library::from_me(me)))
    }

    /// One book's catalog data, for redrawing a single row after a change.
    pub async fn book(&self, book_id: i64) -> Result<Option<Book>> {
        #[derive(Deserialize)]
        struct D {
            books: Vec<RawBook>,
        }
        let d: D = self
            .gql(
                &format!(
                    "query OneBook($id: Int!) {{
                       books(where: {{id: {{_eq: $id}}}}, limit: 1) {{
                         id title subtitle slug release_date release_year compilation users_count
                         image {{ url }}
                         featured_book_series {{ position series {{ name }} }}
                         contributions(where: {{{AUTHOR_ROLE_FILTER}}}) {{ author {{ id name }} }}
                       }}
                     }}"
                ),
                json!({ "id": book_id }),
            )
            .await?;
        Ok(d.books.into_iter().next().map(RawBook::into_book))
    }

    /// Adds the book to your library. Returns the entry as Hardcover stored
    /// it, or `None` when the reply left it out.
    pub async fn add_user_book(&self, book_id: i64, status: Status) -> Result<Option<UserBook>> {
        #[derive(Deserialize)]
        struct D {
            insert_user_book: Option<RawWritten>,
        }
        let d: D = self
            .gql(
                &format!(
                    "mutation Add($b: Int!, $s: Int!) {{
                       insert_user_book(object: {{book_id: $b, status_id: $s}}) {{
                         error user_book {{ {USER_BOOK_FIELDS} }}
                       }}
                     }}"
                ),
                json!({ "b": book_id, "s": status.id() }),
            )
            .await?;
        RawWritten::finish(d.insert_user_book)
    }

    /// Changes an entry's status. Returns the entry as Hardcover stored it,
    /// or `None` when the reply left it out.
    pub async fn set_user_book_status(
        &self,
        user_book_id: i64,
        status: Status,
    ) -> Result<Option<UserBook>> {
        #[derive(Deserialize)]
        struct D {
            update_user_book: Option<RawWritten>,
        }
        let d: D = self
            .gql(
                &format!(
                    "mutation SetStatus($id: Int!, $s: Int!) {{
                       update_user_book(id: $id, object: {{status_id: $s}}) {{
                         error user_book {{ {USER_BOOK_FIELDS} }}
                       }}
                     }}"
                ),
                json!({ "id": user_book_id, "s": status.id() }),
            )
            .await?;
        RawWritten::finish(d.update_user_book)
    }

    /// Creates your private "Not for me" list and returns its id.
    pub async fn create_not_for_me_list(&self) -> Result<i64> {
        #[derive(Deserialize)]
        struct D {
            insert_list: Option<ListCreated>,
        }
        #[derive(Deserialize)]
        struct ListCreated {
            id: Option<i64>,
            #[serde(default)]
            errors: Option<Vec<String>>,
        }
        let d: D = self
            .gql(
                "mutation CreateList($name: String!, $desc: String!, $privacy: Int!) {
                   insert_list(object: {name: $name, description: $desc,
                                        privacy_setting_id: $privacy}) { id errors }
                 }",
                json!({
                    "name": self.not_for_me_list,
                    "desc": "Books I've decided not to read. Maintained by Author Tracker.",
                    "privacy": PRIVATE,
                }),
            )
            .await?;
        let created = d.insert_list.ok_or_else(|| self.list_error("create"))?;
        let errors = created.errors.unwrap_or_default();
        if !errors.is_empty() {
            return Err(Error::Api(errors.join("; ")));
        }
        created.id.ok_or_else(|| self.list_error("create"))
    }

    /// Adds the book to the list and returns the new `list_books` row id.
    pub async fn add_to_list(&self, list_id: i64, book_id: i64) -> Result<i64> {
        #[derive(Deserialize)]
        struct D {
            insert_list_book: Option<IdMaybe>,
        }
        let d: D = self
            .gql(
                "mutation AddToList($l: Int!, $b: Int!) {
                   insert_list_book(object: {list_id: $l, book_id: $b}) { id }
                 }",
                json!({ "l": list_id, "b": book_id }),
            )
            .await?;
        d.insert_list_book
            .and_then(|r| r.id)
            .ok_or_else(|| self.list_error("add the book to"))
    }

    pub async fn remove_from_list(&self, list_book_id: i64) -> Result<()> {
        #[derive(Deserialize)]
        struct D {
            delete_list_book: Option<IdMaybe>,
        }
        let d: D = self
            .gql(
                "mutation RemoveFromList($id: Int!) { delete_list_book(id: $id) { id } }",
                json!({ "id": list_book_id }),
            )
            .await?;
        match d.delete_list_book.and_then(|r| r.id) {
            Some(_) => Ok(()),
            None => Err(self.list_error("remove the book from")),
        }
    }

    fn list_error(&self, what: &str) -> Error {
        Error::Api(format!(
            "Hardcover did not {what} the “{}” list",
            self.not_for_me_list
        ))
    }

    pub async fn remove_user_book(&self, user_book_id: i64) -> Result<()> {
        #[derive(Deserialize)]
        struct D {
            delete_user_book: Option<Deleted>,
        }
        #[derive(Deserialize)]
        struct Deleted {
            id: Option<i64>,
        }
        let d: D = self
            .gql(
                "mutation Remove($id: Int!) { delete_user_book(id: $id) { id } }",
                json!({ "id": user_book_id }),
            )
            .await?;
        match d.delete_user_book.and_then(|d| d.id) {
            Some(_) => Ok(()),
            None => Err(Error::Api(
                "Hardcover did not remove the book from your library".into(),
            )),
        }
    }
}

/// Keeps contributions in the author role and skips translators, narrators
/// and edition-level credits. Older catalog rows have no role at all and
/// no contribution label, which Hardcover treats as "Author".
const AUTHOR_ROLE_FILTER: &str = r#"contributable_type: {_eq: "Book"}, _or: [{contributor_role: {slug: {_eq: "author"}}}, {contributor_role_id: {_is_null: true}, contribution: {_is_null: true}}]"#;

const AUTHOR_FIELDS: &str = "id name slug books_count image { url }";

macro_rules! user_book_fields {
    () => {
        "id book_id status_id rating has_review private_notes read_count"
    };
}

const USER_BOOK_FIELDS: &str = user_book_fields!();

/// Your entries and "Not for me" list rows for `$ids`, nested in `me`.
/// Expects `$ids` and `$list`.
const MY_BOOKS: &str = concat!(
    "user_books(where: {book_id: {_in: $ids}}) { ",
    user_book_fields!(),
    " } lists(where: {name: {_eq: $list}}, order_by: {id: asc}) { id list_books(where: {book_id: {_in: $ids}}) { id book_id } }"
);

fn no_me() -> Error {
    Error::Decode("`me` returned no user".into())
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

#[derive(Deserialize)]
struct IdOnly {
    id: i64,
}

#[derive(Deserialize)]
struct IdMaybe {
    id: Option<i64>,
}

#[derive(Deserialize)]
struct RawListBook {
    id: i64,
    book_id: i64,
}

#[derive(Deserialize)]
struct RawList {
    id: i64,
    #[serde(default)]
    list_books: Vec<RawListBook>,
}

#[derive(Deserialize)]
struct RawMe {
    #[serde(default)]
    user_books: Vec<RawUserBook>,
    #[serde(default)]
    lists: Vec<RawList>,
    #[serde(default)]
    follows: Vec<IdOnly>,
}

/// The reply to a library write.
#[derive(Deserialize)]
struct RawWritten {
    error: Option<String>,
    user_book: Option<RawUserBook>,
}

impl RawWritten {
    fn finish(w: Option<Self>) -> Result<Option<UserBook>> {
        let Some(w) = w else { return Ok(None) };
        match w.error {
            Some(e) if !e.is_empty() => Err(Error::Api(e)),
            _ => Ok(w.user_book.map(RawUserBook::into_user_book)),
        }
    }
}

#[derive(Deserialize, Default)]
struct MutResult {
    error: Option<String>,
}

impl MutResult {
    fn check(self) -> Result<()> {
        match self.error {
            Some(e) if !e.is_empty() => Err(Error::Api(e)),
            _ => Ok(()),
        }
    }
}

#[derive(Deserialize)]
struct RawImage {
    url: Option<String>,
}

#[derive(Deserialize)]
struct RawAuthor {
    id: i64,
    name: String,
    slug: Option<String>,
    #[serde(default)]
    books_count: Option<i64>,
    image: Option<RawImage>,
}

impl RawAuthor {
    fn into_summary(self) -> AuthorSummary {
        AuthorSummary {
            id: self.id,
            name: self.name,
            slug: self.slug,
            image_url: self.image.and_then(|i| i.url),
            books_count: self.books_count.unwrap_or(0),
        }
    }
}

#[derive(Deserialize)]
struct RawBook {
    id: i64,
    title: Option<String>,
    subtitle: Option<String>,
    slug: Option<String>,
    release_date: Option<String>,
    release_year: Option<i32>,
    #[serde(default)]
    compilation: Option<bool>,
    #[serde(default)]
    users_count: Option<i64>,
    image: Option<RawImage>,
    featured_book_series: Option<RawBookSeries>,
    #[serde(default)]
    contributions: Vec<RawContribution>,
}

#[derive(Deserialize)]
struct RawBookSeries {
    position: Option<f64>,
    series: Option<RawSeries>,
}

#[derive(Deserialize)]
struct RawSeries {
    name: Option<String>,
}

#[derive(Deserialize)]
struct RawContribution {
    author: Option<RawContributor>,
}

#[derive(Deserialize)]
struct RawContributor {
    id: i64,
    name: String,
}

impl RawBook {
    fn into_book(self) -> Book {
        let mut authors: Vec<BookAuthor> = Vec::new();
        for c in self.contributions.into_iter().filter_map(|c| c.author) {
            if !authors.iter().any(|a| a.id == c.id) {
                authors.push(BookAuthor {
                    id: c.id,
                    name: c.name,
                });
            }
        }
        let (series_name, series_position) = match self.featured_book_series {
            Some(bs) => (bs.series.and_then(|s| s.name), bs.position),
            None => (None, None),
        };
        Book {
            id: self.id,
            title: self.title.unwrap_or_else(|| "(untitled)".into()),
            subtitle: self.subtitle.filter(|s| !s.trim().is_empty()),
            slug: self.slug,
            release_date: self
                .release_date
                .as_deref()
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
            release_year: self.release_year,
            image_url: self.image.and_then(|i| i.url),
            series_name,
            series_position,
            compilation: self.compilation.unwrap_or(false),
            users_count: self.users_count.unwrap_or(0),
            authors,
        }
    }
}

#[derive(Deserialize)]
struct RawUserBook {
    id: i64,
    book_id: i64,
    status_id: Option<i64>,
    rating: Option<Value>,
    #[serde(default)]
    has_review: Option<bool>,
    private_notes: Option<String>,
    #[serde(default)]
    read_count: Option<i64>,
}

impl RawUserBook {
    fn into_user_book(self) -> UserBook {
        let has_user_data = !self.rating.as_ref().is_none_or(Value::is_null)
            || self.has_review.unwrap_or(false)
            || self
                .private_notes
                .as_deref()
                .is_some_and(|n| !n.trim().is_empty())
            || self.read_count.unwrap_or(0) > 0;
        UserBook {
            id: self.id,
            book_id: self.book_id,
            status: self.status_id.and_then(Status::from_id),
            has_user_data,
        }
    }
}
