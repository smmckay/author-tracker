//! Keeping inside Hardcover's rate limit.
//!
//! Hardcover meters each user with a token bucket: it holds 10 tokens on
//! the free plan and refills at one per second (60 a minute). Every
//! top-level field of a GraphQL request costs one token; nested fields are
//! free. A request the bucket can't pay for is refused with `429`.
//!
//! [`Budget`] keeps a local copy of that bucket so the client can wait a
//! moment before sending, instead of sending and being refused. Hardcover
//! has the final word: its `X-RateLimit-*` headers correct the local copy,
//! because other apps using the same account draw from the same bucket.

use std::time::{Duration, Instant};

/// Free-plan burst size, used until Hardcover's headers say otherwise.
pub const DEFAULT_CAPACITY: f64 = 10.0;

/// Tokens regained per second (60 a minute on every plan).
const REFILL_PER_SEC: f64 = 1.0;

/// How many tokens a request costs: its top-level fields, counting each
/// alias separately. Every request costs at least one.
pub fn query_cost(query: &str) -> u32 {
    let mut braces = 0u32;
    let mut parens = 0u32;
    let mut fields = 0u32;
    let mut after_colon = false;
    let mut chars = query.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                // Skip string literals, which may contain braces.
                let mut escaped = false;
                for c in chars.by_ref() {
                    match (escaped, c) {
                        (false, '\\') => escaped = true,
                        (false, '"') => break,
                        _ => escaped = false,
                    }
                }
            }
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '(' => parens += 1,
            ')' => parens = parens.saturating_sub(1),
            '{' if parens == 0 => braces += 1,
            '}' if parens == 0 => braces = braces.saturating_sub(1),
            ':' if parens == 0 && braces == 1 => after_colon = true,
            c if (c.is_alphabetic() || c == '_') && parens == 0 && braces == 1 => {
                let mut name = String::from(c);
                while let Some(&n) = chars.peek() {
                    if n.is_alphanumeric() || n == '_' {
                        name.push(n);
                        chars.next();
                    } else {
                        break;
                    }
                }
                // `alias: field` is one field; introspection is free.
                if after_colon {
                    after_colon = false;
                } else if !name.starts_with("__") {
                    fields += 1;
                }
            }
            _ => {}
        }
    }
    fields.max(1)
}

/// A local estimate of Hardcover's token bucket for this account.
#[derive(Debug)]
pub struct Budget {
    capacity: f64,
    tokens: f64,
    at: Instant,
}

impl Budget {
    /// A full bucket of `capacity` tokens.
    pub fn new(capacity: f64, now: Instant) -> Self {
        let capacity = capacity.max(1.0);
        Self {
            capacity,
            tokens: capacity,
            at: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let gained = now.saturating_duration_since(self.at).as_secs_f64() * REFILL_PER_SEC;
        self.tokens = (self.tokens + gained).min(self.capacity);
        self.at = now;
    }

    /// Reserves `cost` tokens and returns how long to wait before sending.
    /// The tokens are taken even when that means going below zero, so
    /// requests that arrive together are spaced out in arrival order.
    /// Returns `Err(wait)` and reserves nothing if the wait would exceed
    /// `max_wait`.
    pub fn take(
        &mut self,
        cost: u32,
        now: Instant,
        max_wait: Duration,
    ) -> Result<Duration, Duration> {
        self.refill(now);
        let cost = f64::from(cost);
        let short = cost - self.tokens;
        let wait = if short > 0.0 {
            Duration::from_secs_f64(short / REFILL_PER_SEC)
        } else {
            Duration::ZERO
        };
        if wait > max_wait {
            return Err(wait);
        }
        self.tokens -= cost;
        Ok(wait)
    }

    /// Corrects the estimate from Hardcover's headers: its burst size, and
    /// what is left after this request. Only ever lowers the local count,
    /// since a header can lag behind requests still in flight here.
    pub fn observe(&mut self, capacity: Option<f64>, remaining: Option<f64>, now: Instant) {
        self.refill(now);
        if let Some(c) = capacity.filter(|c| *c >= 1.0) {
            self.capacity = c;
            self.tokens = self.tokens.min(c);
        }
        if let Some(r) = remaining {
            self.tokens = self.tokens.min(r);
        }
    }

    /// Hardcover refused a request: assume the bucket is empty.
    pub fn exhausted(&mut self, now: Instant) {
        self.refill(now);
        self.tokens = self.tokens.min(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_top_level_fields() {
        // The examples from Hardcover's rate-limit docs.
        assert_eq!(
            query_cost("query Test { me { username } m2:me { name } }"),
            2
        );
        assert_eq!(query_cost("query Test { me { name username } }"), 1);
        // Arguments, nested selections and strings don't count.
        assert_eq!(
            query_cost(
                r#"query Q($ids: [Int!]!) {
                     me { user_books(where: {book_id: {_in: $ids}}) { id } lists { id } }
                     follows(where: {followable_type: {_eq: "Author {x}"}}) { id }
                   }"#
            ),
            2
        );
        assert_eq!(
            query_cost("mutation A($b: Int!) { insert_user_book(object: {book_id: $b}) { id } }"),
            1
        );
        assert_eq!(query_cost("query { __typename }"), 1, "at least one");
        assert_eq!(query_cost("query { __typename me { id } }"), 1);
    }

    #[test]
    fn budget_spaces_out_bursts() {
        let t0 = Instant::now();
        let max = Duration::from_secs(10);
        let mut b = Budget::new(DEFAULT_CAPACITY, t0);
        for _ in 0..10 {
            assert_eq!(b.take(1, t0, max), Ok(Duration::ZERO));
        }
        // The 11th and 12th wait one and two seconds.
        assert_eq!(b.take(1, t0, max), Ok(Duration::from_secs(1)));
        assert_eq!(b.take(1, t0, max), Ok(Duration::from_secs(2)));
        // Two seconds later the bucket is back to zero, not positive.
        let t2 = t0 + Duration::from_secs(2);
        assert_eq!(b.take(1, t2, max), Ok(Duration::from_secs(1)));
        // Too long a wait is refused and reserves nothing.
        assert!(b.take(20, t2, max).is_err());
        assert_eq!(b.take(1, t2, max), Ok(Duration::from_secs(2)));
    }

    #[test]
    fn headers_only_lower_the_estimate() {
        let t0 = Instant::now();
        let max = Duration::from_secs(10);
        let mut b = Budget::new(DEFAULT_CAPACITY, t0);
        b.observe(Some(10.0), Some(3.0), t0);
        b.take(3, t0, max).unwrap();
        assert_eq!(b.take(1, t0, max), Ok(Duration::from_secs(1)));
        // A stale header saying "9 left" doesn't hand tokens back.
        b.observe(None, Some(9.0), t0);
        assert_eq!(b.take(1, t0, max), Ok(Duration::from_secs(2)));
        // A larger burst from the headers raises the ceiling.
        let mut b = Budget::new(DEFAULT_CAPACITY, t0);
        b.observe(Some(20.0), None, t0);
        let later = t0 + Duration::from_secs(60);
        for _ in 0..20 {
            assert_eq!(b.take(1, later, max), Ok(Duration::ZERO));
        }
    }

    #[test]
    fn refusal_empties_the_bucket() {
        let t0 = Instant::now();
        let mut b = Budget::new(DEFAULT_CAPACITY, t0);
        b.exhausted(t0);
        assert_eq!(
            b.take(1, t0, Duration::from_secs(10)),
            Ok(Duration::from_secs(1))
        );
    }
}
