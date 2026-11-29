//! A stand-in for Hardcover's GraphQL API that answers the operations this
//! app sends, with a small in-memory library. Used by the integration tests,
//! and handy for working on the UI without spending your rate limit:
//!
//!     cargo run --example mock_hardcover            # listens on 127.0.0.1:4000
//!     HARDCOVER_API_URL=http://127.0.0.1:4000 HARDCOVER_TOKEN=test-token cargo run
//!
//! It counts rate-limit units the way Hardcover does (one per top-level
//! field), so tests can check what each page and button costs.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use author_tracker::ratelimit::query_cost;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Datelike, Days, NaiveDate};
use serde_json::{Value, json};

pub const ME: i64 = 77;

#[derive(Clone)]
pub struct MockBook {
    pub id: i64,
    pub title: String,
    pub authors: Vec<i64>,
    pub release_date: Option<NaiveDate>,
    pub release_year: Option<i32>,
    pub users_count: i64,
    pub series: Option<(String, f64)>,
}

#[derive(Clone)]
pub struct MockEntry {
    pub id: i64,
    pub book_id: i64,
    pub status_id: i64,
    pub rating: Option<f64>,
    pub read_count: i64,
}

#[derive(Clone)]
pub struct MockList {
    pub id: i64,
    pub name: String,
    pub privacy_setting_id: i64,
}

#[derive(Clone)]
pub struct MockListBook {
    pub id: i64,
    pub list_id: i64,
    pub book_id: i64,
}

pub struct Mock {
    pub authors: BTreeMap<i64, String>,
    pub books: Vec<MockBook>,
    pub follows: HashSet<i64>,
    pub entries: HashMap<i64, MockEntry>,
    /// All of them belong to `ME`.
    pub lists: Vec<MockList>,
    pub list_books: Vec<MockListBook>,
    pub next_id: i64,
    /// Operation name -> times called.
    pub calls: HashMap<String, usize>,
    /// Rate-limit units spent by requests that were answered.
    pub units: u32,
    /// When set, every request answers with this status and body.
    pub fail_with: Option<(u16, Value)>,
    /// When set, the next request is refused with `429` and this
    /// `Retry-After`, then the setting clears.
    pub throttle_next: Option<u64>,
    /// Writes land but their replies leave out what was stored, as when a
    /// reply is lost.
    pub omit_write_replies: bool,
}

pub type Shared = Arc<Mutex<Mock>>;

pub fn seeded(today: NaiveDate) -> Shared {
    let d = |days: u64| today.checked_add_days(Days::new(days));
    let past = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd);
    let book =
        |id, title: &str, authors: Vec<i64>, date, year, users, series: Option<(&str, f64)>| {
            MockBook {
                id,
                title: title.into(),
                authors,
                release_date: date,
                release_year: year,
                users_count: users,
                series: series.map(|(s, p)| (s.to_string(), p)),
            }
        };
    let next_year = today.year() + 1;
    let mut m = Mock {
        authors: BTreeMap::from([
            (1, "Ada Quill".to_string()),
            (2, "Bram Kettle".to_string()),
            (3, "Cora Vale".to_string()),
        ]),
        books: vec![
            book(
                101,
                "The Glass Orchard",
                vec![1],
                past(2019, 5, 14),
                Some(2019),
                5400,
                Some(("Orchard", 1.0)),
            ),
            book(
                102,
                "Copper Tide",
                vec![1],
                past(2022, 9, 6),
                Some(2022),
                2100,
                Some(("Orchard", 2.0)),
            ),
            book(
                103,
                "El huerto de cristal",
                vec![1],
                past(2020, 1, 1),
                Some(2020),
                0,
                None,
            ),
            book(
                104,
                "Salt and Signal",
                vec![1, 2],
                d(40),
                d(40).map(|x| x.year()),
                310,
                None,
            ),
            book(
                105,
                "The Lantern Year",
                vec![1],
                d(120),
                d(120).map(|x| x.year()),
                95,
                Some(("Orchard", 3.0)),
            ),
            book(
                106,
                "Untitled Orchard Book 4",
                vec![1],
                None,
                Some(next_year + 1),
                12,
                Some(("Orchard", 4.0)),
            ),
            book(
                201,
                "Kettle's Field Notes",
                vec![2],
                past(2015, 3, 3),
                Some(2015),
                800,
                None,
            ),
            book(
                202,
                "A Map of Small Rivers",
                vec![2],
                d(75),
                d(75).map(|x| x.year()),
                44,
                None,
            ),
            book(
                301,
                "Vale of Echoes",
                vec![3],
                past(2021, 2, 2),
                Some(2021),
                1200,
                None,
            ),
        ],
        follows: HashSet::from([1, 2]),
        entries: HashMap::new(),
        lists: vec![MockList {
            id: 700,
            name: "Not for me".into(),
            privacy_setting_id: 3,
        }],
        list_books: vec![MockListBook {
            id: 801,
            list_id: 700,
            book_id: 202,
        }],
        next_id: 9000,
        calls: HashMap::new(),
        units: 0,
        fail_with: None,
        throttle_next: None,
        omit_write_replies: false,
    };
    for e in [
        MockEntry {
            id: 501,
            book_id: 101,
            status_id: 3,
            rating: Some(4.5),
            read_count: 1,
        },
        MockEntry {
            id: 502,
            book_id: 104,
            status_id: 1,
            rating: None,
            read_count: 0,
        },
    ] {
        m.entries.insert(e.id, e);
    }
    Arc::new(Mutex::new(m))
}

impl Mock {
    /// Books on lists with this name.
    pub fn listed(&self, name: &str) -> Vec<i64> {
        self.list_books
            .iter()
            .filter(|lb| {
                self.lists
                    .iter()
                    .any(|l| l.id == lb.list_id && l.name == name)
            })
            .map(|lb| lb.book_id)
            .collect()
    }

    fn take_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

pub fn router(state: Shared) -> Router {
    Router::new().route("/", post(graphql)).with_state(state)
}

fn op_name(query: &str) -> String {
    let q = query.trim_start();
    let rest = q
        .strip_prefix("query")
        .or_else(|| q.strip_prefix("mutation"))
        .unwrap_or(q);
    rest.trim_start()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("")
        .to_string()
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn author_json(m: &Mock, id: i64) -> Value {
    let name = &m.authors[&id];
    let count = m.books.iter().filter(|b| b.authors.contains(&id)).count();
    json!({
        "id": id, "name": name,
        "slug": name.to_lowercase().replace(' ', "-"),
        "books_count": count,
        "image": null
    })
}

fn book_json(m: &Mock, b: &MockBook) -> Value {
    json!({
        "id": b.id,
        "title": b.title,
        "subtitle": null,
        "slug": b.title.to_lowercase().replace(' ', "-"),
        "release_date": b.release_date.map(|d| d.format("%Y-%m-%d").to_string()),
        "release_year": b.release_year,
        "compilation": false,
        "users_count": b.users_count,
        "image": null,
        "featured_book_series": b.series.as_ref().map(|(s, p)| json!({"position": p, "series": {"name": s}})),
        "contributions": b.authors.iter().map(|a| json!({"author": {"id": a, "name": m.authors[a]}})).collect::<Vec<_>>(),
    })
}

fn entry_json(e: &MockEntry) -> Value {
    json!({
        "id": e.id, "book_id": e.book_id, "status_id": e.status_id,
        "rating": e.rating, "has_review": false, "private_notes": null, "read_count": e.read_count
    })
}

async fn graphql(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut m = state.lock().unwrap();
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer test-token") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_token", "error_description": "Token expired"})),
        )
            .into_response();
    }
    if let Some((code, body)) = m.fail_with.clone() {
        let mut resp = (StatusCode::from_u16(code).unwrap(), Json(body)).into_response();
        if code == 429 {
            resp.headers_mut()
                .insert("retry-after", "17".parse().unwrap());
        }
        return resp;
    }
    if let Some(secs) = m.throttle_next.take() {
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "Throttled"})),
        )
            .into_response();
        resp.headers_mut()
            .insert("retry-after", secs.to_string().parse().unwrap());
        return resp;
    }
    let query = body["query"].as_str().unwrap_or_default();
    let vars = &body["variables"];
    let op = op_name(query);
    *m.calls.entry(op.clone()).or_default() += 1;
    m.units += query_cost(query);

    let data = match op.as_str() {
        "Me" => json!({"me": [{"id": ME}]}),
        "Followed" => {
            assert_eq!(vars["me"], ME);
            let follows: Vec<Value> = m
                .follows
                .iter()
                .map(|a| json!({"author": author_json(&m, *a)}))
                .collect();
            json!({"follows": follows})
        }
        "Follow" => {
            let a = vars["a"].as_i64().unwrap();
            m.follows.insert(a);
            json!({"insert_follow": {"id": 1, "error": null}})
        }
        "Unfollow" => {
            let a = vars["a"].as_i64().unwrap();
            m.follows.remove(&a);
            json!({"delete_follow": {"success": true, "error": null}})
        }
        "Authors" => {
            let list: Vec<Value> = ids(&vars["ids"])
                .into_iter()
                .filter(|i| m.authors.contains_key(i))
                .map(|i| author_json(&m, i))
                .collect();
            json!({"authors": list})
        }
        "Find" => {
            let q = vars["q"].as_str().unwrap_or_default().to_lowercase();
            let hits: Vec<i64> = m
                .authors
                .iter()
                .filter(|(_, n)| n.to_lowercase().contains(&q))
                .map(|(i, _)| *i)
                .collect();
            json!({"search": {"ids": hits}})
        }
        "AuthorBooks" => {
            let want = ids(&vars["ids"]);
            let mut list: Vec<&MockBook> = m
                .books
                .iter()
                .filter(|b| b.authors.iter().any(|a| want.contains(a)))
                .collect();
            list.sort_by_key(|b| std::cmp::Reverse(b.release_date));
            let offset = vars["offset"].as_u64().unwrap_or(0) as usize;
            let limit = vars["limit"].as_u64().unwrap_or(1000) as usize;
            let page: Vec<Value> = list
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|b| book_json(&m, b))
                .collect();
            json!({"books": page})
        }
        "OneBook" => {
            let id = vars["id"].as_i64().unwrap();
            let list: Vec<Value> = m
                .books
                .iter()
                .filter(|b| b.id == id)
                .map(|b| book_json(&m, b))
                .collect();
            json!({"books": list})
        }
        "Library" | "AuthorState" => {
            assert!(
                query.contains("me {"),
                "your data is read nested under `me`"
            );
            let want = ids(&vars["ids"]);
            let rows: Vec<Value> = m
                .entries
                .values()
                .filter(|e| want.contains(&e.book_id))
                .map(entry_json)
                .collect();
            let name = vars["list"].as_str().expect("list name");
            let mut lists: Vec<&MockList> = m.lists.iter().filter(|l| l.name == name).collect();
            lists.sort_by_key(|l| l.id);
            let lists: Vec<Value> = lists
                .into_iter()
                .map(|l| {
                    let rows: Vec<Value> = m
                        .list_books
                        .iter()
                        .filter(|lb| lb.list_id == l.id && want.contains(&lb.book_id))
                        .map(|lb| json!({"id": lb.id, "book_id": lb.book_id}))
                        .collect();
                    json!({"id": l.id, "list_books": rows})
                })
                .collect();
            let mut me = json!({"user_books": rows, "lists": lists});
            if op == "AuthorState" {
                assert_eq!(vars["me"], ME);
                let a = vars["a"].as_i64().unwrap();
                me["follows"] = if m.follows.contains(&a) {
                    json!([{"id": 1}])
                } else {
                    json!([])
                };
            }
            json!({"me": [me]})
        }
        "Add" => {
            let id = m.next_id;
            m.next_id += 1;
            let book_id = vars["b"].as_i64().unwrap();
            let status_id = vars["s"].as_i64().unwrap();
            let read_count = i64::from(status_id == 3);
            m.entries.insert(
                id,
                MockEntry {
                    id,
                    book_id,
                    status_id,
                    rating: None,
                    read_count,
                },
            );
            let stored = (!m.omit_write_replies).then(|| entry_json(&m.entries[&id]));
            json!({"insert_user_book": {"id": id, "error": null, "user_book": stored}})
        }
        "SetStatus" => {
            let id = vars["id"].as_i64().unwrap();
            let s = vars["s"].as_i64().unwrap();
            match m.entries.get_mut(&id) {
                Some(e) => {
                    e.status_id = s;
                    if s == 3 {
                        e.read_count = e.read_count.max(1);
                    }
                    let stored = entry_json(e);
                    let stored = (!m.omit_write_replies).then_some(stored);
                    json!({"update_user_book": {"id": id, "error": null, "user_book": stored}})
                }
                None => {
                    json!({"update_user_book": {"id": null, "error": "not found", "user_book": null}})
                }
            }
        }
        "CreateList" => {
            let id = m.take_id();
            m.lists.push(MockList {
                id,
                name: vars["name"].as_str().unwrap().into(),
                privacy_setting_id: vars["privacy"].as_i64().unwrap(),
            });
            json!({"insert_list": {"id": id, "errors": null}})
        }
        "AddToList" => {
            let list_id = vars["l"].as_i64().unwrap();
            let book_id = vars["b"].as_i64().unwrap();
            if !m.lists.iter().any(|l| l.id == list_id) {
                return Json(json!({"errors": [{"message": "list not found"}]})).into_response();
            }
            let id = m.take_id();
            m.list_books.push(MockListBook {
                id,
                list_id,
                book_id,
            });
            json!({"insert_list_book": {"id": id}})
        }
        "RemoveFromList" => {
            let id = vars["id"].as_i64().unwrap();
            let before = m.list_books.len();
            m.list_books.retain(|lb| lb.id != id);
            let gone = (m.list_books.len() < before).then_some(id);
            json!({"delete_list_book": {"id": gone, "list_id": null}})
        }
        "Remove" => {
            let id = vars["id"].as_i64().unwrap();
            let gone = m.entries.remove(&id).map(|_| id);
            json!({"delete_user_book": {"id": gone}})
        }
        other => {
            return Json(
                json!({"errors": [{"message": format!("mock: unknown operation {other}")}]}),
            )
            .into_response();
        }
    };
    Json(json!({"data": data})).into_response()
}

#[tokio::main]
async fn main() {
    let addr = std::env::var("MOCK_ADDR").unwrap_or_else(|_| "127.0.0.1:4000".into());
    let state = seeded(chrono::Local::now().date_naive());
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    println!("mock Hardcover on http://{addr} (token: test-token)");
    axum::serve(listener, router(state)).await.unwrap();
}
