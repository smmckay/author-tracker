//! In-memory cache of catalog data (each author's books).
//!
//! Only catalog data is cached. It changes slowly and is the same for
//! everyone, so a stale copy costs at most a late-appearing new book.
//! Your own data (follows and reading statuses) is never cached: it is read
//! from Hardcover on every page load, so changes you make in Hardcover's
//! apps show up immediately.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, RwLock};

use crate::hardcover::{Book, Client, Result};

/// Authors fetched together in one catalog request when filling misses.
const AUTHORS_PER_REQUEST: usize = 10;

type Entries = HashMap<i64, (Instant, Arc<Vec<Book>>)>;

pub struct Catalog {
    ttl: Duration,
    entries: RwLock<Entries>,
    /// Serialises cache fills so that concurrent page loads don't fetch the
    /// same authors twice.
    fill: Mutex<()>,
}

impl Catalog {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: RwLock::new(HashMap::new()),
            fill: Mutex::new(()),
        }
    }

    /// Books for each requested author, from cache where fresh.
    pub async fn books_for(
        &self,
        client: &Client,
        author_ids: &[i64],
    ) -> Result<HashMap<i64, Arc<Vec<Book>>>> {
        let mut out = self.fresh(author_ids).await;
        if out.len() == author_ids.len() {
            return Ok(out);
        }

        let _guard = self.fill.lock().await;
        // Another request may have filled some while we waited.
        out = self.fresh(author_ids).await;
        let missing: Vec<i64> = author_ids
            .iter()
            .copied()
            .filter(|id| !out.contains_key(id))
            .collect();

        for chunk in missing.chunks(AUTHORS_PER_REQUEST) {
            let books = client.books_by_authors(chunk).await?;
            let mut per_author: HashMap<i64, Vec<Book>> =
                chunk.iter().map(|id| (*id, Vec::new())).collect();
            for book in books {
                for a in &book.authors {
                    if let Some(list) = per_author.get_mut(&a.id) {
                        list.push(book.clone());
                    }
                }
            }
            let now = Instant::now();
            let mut entries = self.entries.write().await;
            for (id, books) in per_author {
                let books = Arc::new(books);
                entries.insert(id, (now, books.clone()));
                out.insert(id, books);
            }
        }
        Ok(out)
    }

    /// A cached book by id, from any author's list.
    pub async fn find_book(&self, book_id: i64) -> Option<Book> {
        let entries = self.entries.read().await;
        entries
            .values()
            .find_map(|(_, books)| books.iter().find(|b| b.id == book_id).cloned())
    }

    pub async fn invalidate(&self, author_id: i64) {
        self.entries.write().await.remove(&author_id);
    }

    pub async fn invalidate_all(&self) {
        self.entries.write().await.clear();
    }

    async fn fresh(&self, author_ids: &[i64]) -> HashMap<i64, Arc<Vec<Book>>> {
        let entries = self.entries.read().await;
        author_ids
            .iter()
            .filter_map(|id| {
                entries
                    .get(id)
                    .filter(|(at, _)| at.elapsed() < self.ttl)
                    .map(|(_, books)| (*id, books.clone()))
            })
            .collect()
    }
}
