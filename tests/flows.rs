//! End-to-end tests: the real app against the mock Hardcover API.

#[path = "../examples/mock_hardcover.rs"]
mod mock;

use std::time::Duration;

use author_tracker::app::{Config, router};

struct Harness {
    base: String,
    mock: mock::Shared,
    http: reqwest::Client,
}

async fn start(token: &str) -> Harness {
    let today = chrono::Local::now().date_naive();
    let state = mock::seeded(today);
    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_url = format!("http://{}/", mock_listener.local_addr().unwrap());
    tokio::spawn(axum::serve(mock_listener, mock::router(state.clone())).into_future());

    let app = router(Config {
        api_url: mock_url,
        token: token.into(),
        catalog_ttl: Duration::from_secs(3600),
        not_for_me_list: "Not for me".into(),
        // High enough that tests never wait for rate-limit tokens.
        rate_burst: 10_000,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, app).into_future());

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Harness {
        base,
        mock: state,
        http,
    }
}

impl Harness {
    async fn get(&self, path: &str) -> (u16, String) {
        let r = self
            .http
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    }

    async fn post(
        &self,
        path: &str,
        form: &[(&str, &str)],
        fragment: bool,
    ) -> (u16, String, Option<String>) {
        let mut req = self
            .http
            .post(format!("{}{path}", self.base))
            .form(form)
            .header("sec-fetch-site", "same-origin");
        if fragment {
            req = req.header("x-requested-with", "fetch");
        }
        let r = req.send().await.unwrap();
        let loc = r
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().to_string());
        (r.status().as_u16(), r.text().await.unwrap(), loc)
    }

    /// Rate-limit units spent since the last call.
    fn take_units(&self) -> u32 {
        std::mem::take(&mut self.mock.lock().unwrap().units)
    }

    fn calls(&self, op: &str) -> usize {
        *self.mock.lock().unwrap().calls.get(op).unwrap_or(&0)
    }

    fn status_of(&self, book_id: i64) -> Option<i64> {
        self.mock
            .lock()
            .unwrap()
            .entries
            .values()
            .find(|e| e.book_id == book_id)
            .map(|e| e.status_id)
    }

    fn not_for_me(&self, book_id: i64) -> bool {
        self.mock
            .lock()
            .unwrap()
            .listed("Not for me")
            .contains(&book_id)
    }
}

#[tokio::test]
async fn upcoming_page_splits_list_and_unsorted() {
    let h = start("test-token").await;
    let (code, html) = h.get("/").await;
    assert_eq!(code, 200, "{html}");
    // On the list: Salt and Signal (Want). Not sorted: The Lantern Year,
    // the year-only book. Not shown: A Map of Small Rivers (on the Not for
    // me list) and every published book.
    let list = html.split("Not sorted yet").next().unwrap();
    assert!(list.contains("Salt and Signal"));
    assert!(!list.contains("The Lantern Year"));
    assert!(html.contains("The Lantern Year"));
    assert!(html.contains("date not announced") || html.contains("Untitled Orchard Book 4"));
    assert!(!html.contains("A Map of Small Rivers"));
    assert!(!html.contains("The Glass Orchard"));
    // Co-authored book appears once even though both authors are followed.
    assert_eq!(html.matches("id=\"book-104\"").count(), 1);
}

#[tokio::test]
async fn catalog_is_cached_but_statuses_are_not() {
    let h = start("test-token").await;
    h.get("/").await;
    h.get("/").await;
    h.get("/authors/1").await;
    assert_eq!(
        h.calls("AuthorBooks"),
        1,
        "both followed authors fit in one catalog request, then cache"
    );
    assert_eq!(
        h.calls("Library"),
        2,
        "statuses are read on every upcoming page load"
    );

    // A change made in another Hardcover app shows on the next load. An
    // Ignored status (from before the list) still counts as Not for me.
    {
        let mut m = h.mock.lock().unwrap();
        let e = m.entries.get_mut(&502).unwrap();
        e.status_id = 6;
    }
    let (_, html) = h.get("/").await;
    let list = html.split("Not sorted yet").next().unwrap();
    assert!(!list.contains("Salt and Signal"));

    // Refresh drops the catalog cache.
    h.post("/refresh", &[("return_to", "/")], false).await;
    h.get("/").await;
    assert_eq!(h.calls("AuthorBooks"), 2);
}

#[tokio::test]
async fn author_page_hides_obscure_entries_until_asked() {
    let h = start("test-token").await;
    let (code, html) = h.get("/authors/1").await;
    assert_eq!(code, 200);
    assert!(html.contains("Ada Quill"));
    assert!(html.contains("The Glass Orchard"));
    assert!(!html.contains("El huerto de cristal"));
    assert!(html.contains("Show 1 more"));
    assert!(html.contains("Following"));
    assert!(html.contains("with Bram Kettle"));
    let (_, all) = h.get("/authors/1?all=1").await;
    assert!(all.contains("El huerto de cristal"));
}

#[tokio::test]
async fn status_buttons_add_change_and_clear() {
    let h = start("test-token").await;
    h.get("/authors/1").await;

    // Add a new entry, as an in-place update.
    let (code, frag, _) = h
        .post(
            "/books/105/status",
            &[("action", "want"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert_eq!(code, 200);
    assert!(frag.starts_with("<li"), "{frag}");
    assert!(frag.contains(r#"value="clear""#), "active Want now clears");
    assert_eq!(h.status_of(105), Some(1));

    // Not for me: onto the list, and the plain Want entry goes.
    let (_, frag, _) = h
        .post(
            "/books/105/status",
            &[("action", "ignore"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert!(h.not_for_me(105));
    assert_eq!(h.status_of(105), None, "Ignored status is never set");
    assert!(frag.contains(r#"value="unignore""#), "{frag}");
    assert!(frag.contains("book dim"), "{frag}");

    // Want again takes it off the list.
    h.post(
        "/books/105/status",
        &[("action", "want"), ("return_to", "/authors/1")],
        true,
    )
    .await;
    assert!(!h.not_for_me(105));
    assert_eq!(h.status_of(105), Some(1));

    // Clear it (no user data, so it is removed).
    let (_, frag, _) = h
        .post(
            "/books/105/status",
            &[("action", "clear"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert_eq!(h.status_of(105), None);
    assert!(!frag.contains("row-error"));

    // Not for me, then un-press it.
    h.post(
        "/books/105/status",
        &[("action", "ignore"), ("return_to", "/authors/1")],
        true,
    )
    .await;
    let (_, frag, _) = h
        .post(
            "/books/105/status",
            &[("action", "unignore"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert!(!h.not_for_me(105));
    assert_eq!(h.status_of(105), None);
    assert!(frag.contains(r#"value="ignore""#), "{frag}");

    // Without JavaScript: a redirect back.
    let (code, _, loc) = h
        .post(
            "/books/102/status",
            &[("action", "read"), ("return_to", "/authors/1")],
            false,
        )
        .await;
    assert_eq!(code, 303);
    assert_eq!(loc.as_deref(), Some("/authors/1"));
    assert_eq!(h.status_of(102), Some(3));
}

#[tokio::test]
async fn not_for_me_list_is_created_private_when_missing() {
    let h = start("test-token").await;
    {
        let mut m = h.mock.lock().unwrap();
        m.lists.clear();
        m.list_books.clear();
    }
    let (_, html) = h.get("/").await;
    assert!(html.contains("A Map of Small Rivers"), "unlisted again");

    h.post(
        "/books/202/status",
        &[("action", "ignore"), ("return_to", "/")],
        true,
    )
    .await;
    assert_eq!(h.calls("CreateList"), 1);
    {
        let m = h.mock.lock().unwrap();
        assert_eq!(m.lists.len(), 1);
        assert_eq!(m.lists[0].name, "Not for me");
        assert_eq!(m.lists[0].privacy_setting_id, 3, "private");
    }
    assert!(h.not_for_me(202));

    // The next one reuses the list.
    h.post(
        "/books/105/status",
        &[("action", "ignore"), ("return_to", "/")],
        true,
    )
    .await;
    assert_eq!(h.calls("CreateList"), 1);
    assert!(h.not_for_me(105));
    let (_, html) = h.get("/").await;
    assert!(!html.contains("A Map of Small Rivers"));
    assert!(!html.contains("The Lantern Year"));
}

#[tokio::test]
async fn old_ignored_status_shows_as_not_for_me_and_clears() {
    let h = start("test-token").await;
    h.mock.lock().unwrap().entries.insert(
        600,
        mock::MockEntry {
            id: 600,
            book_id: 105,
            status_id: 6,
            rating: None,
            read_count: 0,
        },
    );
    let (_, html) = h.get("/authors/1").await;
    let row = html.split(r#"id="book-105""#).nth(1).unwrap();
    let row = row.split("</li>").next().unwrap();
    assert!(row.contains(r#"value="unignore""#), "{row}");

    h.post(
        "/books/105/status",
        &[("action", "unignore"), ("return_to", "/authors/1")],
        true,
    )
    .await;
    assert_eq!(h.status_of(105), None);
    assert!(!h.not_for_me(105));
}

#[tokio::test]
async fn pages_and_presses_stay_cheap() {
    let h = start("test-token").await;
    // Warm the catalog and the cached user id.
    h.get("/").await;
    h.get("/authors/1").await;
    h.take_units();

    h.get("/").await;
    assert_eq!(h.take_units(), 2, "Upcoming: follows + your data");
    h.get("/authors/1").await;
    assert_eq!(h.take_units(), 1, "Author page: your data, follow included");

    let press = |book: &'static str, action: &'static str| {
        let path = format!("/books/{book}/status");
        let h = &h;
        async move {
            let (code, frag, _) = h
                .post(
                    &path,
                    &[("action", action), ("return_to", "/authors/1")],
                    true,
                )
                .await;
            assert_eq!(code, 200, "{frag}");
            assert!(frag.starts_with("<li"), "{frag}");
            assert!(!frag.contains("row-error"), "{frag}");
            frag
        }
    };
    press("102", "read").await;
    assert_eq!(h.take_units(), 2, "Read, new entry: read + insert");
    assert_eq!(h.status_of(102), Some(3));
    let frag = press("104", "read").await;
    assert_eq!(h.take_units(), 2, "Read, existing entry: read + update");
    assert!(
        frag.contains(r#"class="st st-read" aria-pressed="true""#),
        "{frag}"
    );
    press("105", "ignore").await;
    assert_eq!(h.take_units(), 2, "Not for me, list exists: read + add");
    let frag = press("105", "want").await;
    assert_eq!(
        h.take_units(),
        3,
        "Want from Not for me: read + insert + unlist"
    );
    assert!(frag.contains(r#"value="clear""#), "{frag}");
    assert!(!h.not_for_me(105));
}

#[tokio::test]
async fn a_lost_write_reply_is_read_back() {
    let h = start("test-token").await;
    h.get("/authors/1").await;
    h.mock.lock().unwrap().omit_write_replies = true;
    let before = h.calls("Library");
    let (code, frag, _) = h
        .post(
            "/books/105/status",
            &[("action", "want"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert_eq!(code, 200);
    assert_eq!(h.calls("Library"), before + 2, "read, then read back");
    assert!(
        frag.contains(r#"value="clear""#),
        "drawn from the read-back: {frag}"
    );
}

#[tokio::test]
async fn short_throttles_are_waited_out() {
    let h = start("test-token").await;
    h.mock.lock().unwrap().throttle_next = Some(1);
    let started = std::time::Instant::now();
    let (code, html) = h.get("/authors").await;
    assert_eq!(code, 200, "{html}");
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[tokio::test]
async fn failed_presses_answer_plain_text_not_a_page() {
    let h = start("test-token").await;
    h.get("/authors/1").await;
    h.mock.lock().unwrap().fail_with = Some((
        429,
        serde_json::json!({"error": "Too Many Requests", "message": "slow down"}),
    ));
    let r = h
        .http
        .post(format!("{}/books/105/status", h.base))
        .header("sec-fetch-site", "same-origin")
        .header("x-requested-with", "fetch")
        .form(&[("action", "read"), ("return_to", "/authors/1")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 429);
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    let body = r.text().await.unwrap();
    assert!(body.contains("Try again in 17 seconds"), "{body}");
    assert!(!body.contains('<'), "{body}");
}

#[tokio::test]
async fn clearing_never_deletes_reading_history() {
    let h = start("test-token").await;
    // Book 101 is Read with a rating. A crafted "clear" must not delete it.
    let (code, frag, _) = h
        .post(
            "/books/101/status",
            &[("action", "clear"), ("return_to", "/authors/1")],
            true,
        )
        .await;
    assert_eq!(code, 200);
    assert!(frag.contains("Not removed"), "{frag}");
    assert_eq!(h.status_of(101), Some(3));
    assert_eq!(h.calls("Remove"), 0);

    // A Want entry that has a rating is also kept.
    h.mock.lock().unwrap().entries.get_mut(&502).unwrap().rating = Some(3.0);
    h.post(
        "/books/104/status",
        &[("action", "clear"), ("return_to", "/")],
        true,
    )
    .await;
    assert_eq!(h.status_of(104), Some(1));
}

#[tokio::test]
async fn follow_search_and_unfollow() {
    let h = start("test-token").await;
    let (_, html) = h.get("/search?q=cora").await;
    assert!(html.contains("Cora Vale"));
    assert!(html.contains(">Follow<"));
    let (code, _, loc) = h
        .post(
            "/authors/3/follow",
            &[("return_to", "/search?q=cora")],
            false,
        )
        .await;
    assert_eq!(code, 303);
    assert_eq!(loc.as_deref(), Some("/search?q=cora"));
    let (_, html) = h.get("/search?q=cora").await;
    assert!(
        html.contains(">Following<"),
        "search shows the follow: {html}"
    );
    let (_, html) = h.get("/authors").await;
    assert!(html.contains("Cora Vale"));
    h.post("/authors/3/unfollow", &[("return_to", "/authors")], false)
        .await;
    let (_, html) = h.get("/authors").await;
    assert!(!html.contains("Cora Vale"));
}

#[tokio::test]
async fn follow_buttons_update_in_place_without_reading_back() {
    let h = start("test-token").await;
    let (_, html) = h.get("/search?q=cora").await;
    assert!(html.contains(r##"data-swap="#follow-3""##), "{html}");
    h.take_units();

    let (code, frag, _) = h
        .post(
            "/authors/3/follow",
            &[("return_to", "/search?q=cora")],
            true,
        )
        .await;
    assert_eq!(code, 200);
    assert!(
        frag.starts_with(r#"<form class="follow" id="follow-3""#),
        "{frag}"
    );
    assert!(frag.contains(">Following<"), "{frag}");
    assert!(frag.contains("/authors/3/unfollow"), "{frag}");
    assert_eq!(
        h.take_units(),
        1,
        "just the write: no re-search, no read-back"
    );
    assert!(h.mock.lock().unwrap().follows.contains(&3));

    let (_, frag, _) = h
        .post(
            "/authors/3/unfollow",
            &[("return_to", "/search?q=cora")],
            true,
        )
        .await;
    assert!(frag.contains(">Follow<"), "{frag}");
    assert!(!h.mock.lock().unwrap().follows.contains(&3));

    // A failed follow answers in plain text for the script to show.
    h.mock.lock().unwrap().fail_with = Some((502, serde_json::json!({"message": "down"})));
    let r = h
        .http
        .post(format!("{}/authors/3/follow", h.base))
        .header("sec-fetch-site", "same-origin")
        .header("x-requested-with", "fetch")
        .form(&[("return_to", "/search?q=cora")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 502);
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
}

#[tokio::test]
async fn calendar_feed_lists_only_wanted_dated_books() {
    let h = start("test-token").await;
    let r = h
        .http
        .get(format!("{}/calendar.ics", h.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()["content-type"], "text/calendar; charset=utf-8");
    let ics = r.text().await.unwrap();
    assert!(ics.starts_with("BEGIN:VCALENDAR\r\n"));
    assert_eq!(ics.matches("BEGIN:VEVENT").count(), 1, "{ics}");
    assert!(ics.contains("Salt and Signal — Ada Quill\\, Bram Kettle"));
}

#[tokio::test]
async fn cross_site_posts_are_rejected() {
    let h = start("test-token").await;
    let r = h
        .http
        .post(format!("{}/books/105/status", h.base))
        .header("sec-fetch-site", "cross-site")
        .form(&[("action", "want")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403);
    assert_eq!(h.status_of(105), None);
}

#[tokio::test]
async fn hardcover_errors_become_readable_pages() {
    let h = start("wrong-token").await;
    let (code, html) = h.get("/").await;
    assert_eq!(code, 502);
    assert!(html.contains("rejected the API token"), "{html}");

    let h = start("test-token").await;
    h.mock.lock().unwrap().fail_with = Some((
        429,
        serde_json::json!({"error": "Too Many Requests", "message": "slow down"}),
    ));
    let (code, html) = h.get("/authors").await;
    assert_eq!(code, 429);
    assert!(html.contains("Try again in 17 seconds"), "{html}");
}

#[tokio::test]
async fn bearer_prefix_is_optional() {
    let h = start("Bearer test-token").await;
    let (code, _) = h.get("/authors").await;
    assert_eq!(code, 200);
}
