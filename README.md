# Author Tracker

A small personal web app on top of [Hardcover](https://hardcover.app). Follow authors, see each
author's books, mark each book **Read**, **Want** or **Not for me**, and get a calendar of
upcoming books you want.

Hardcover is the only store. The app saves nothing to disk.

| In this app | In Hardcover |
|---|---|
| Follow an author | `follows` row, `followable_type: "Author"` (shows on Hardcover too) |
| Read | status 3 *Read* |
| Want | status 1 *Want to Read* |
| Not for me | status 6 *Ignored* |
| Reading / Paused / DNF set elsewhere | shown as a label; the Upcoming page treats them like Want |

## Running it

1. Create a token at <https://hardcover.app/account/api>. It needs these scopes:
   `read:me:content`, `read:catalog`, `read:library`, `write:library`, `read:social`,
   `write:social`. Tokens expire on the date you pick, so set a reminder.
2. Build and run:

   ```sh
   cargo build --release
   HARDCOVER_TOKEN=... BIND_ADDR=127.0.0.1:3000 ./target/release/author-tracker
   ```

| Variable | Default | |
|---|---|---|
| `HARDCOVER_TOKEN` | (required) | With or without the `Bearer ` prefix |
| `BIND_ADDR` | `127.0.0.1:3000` | |
| `CATALOG_TTL_SECS` | `21600` (6 h) | How long each author's book list is cached |
| `HARDCOVER_API_URL` | Hardcover's endpoint | For the mock server |
| `RUST_LOG` | `author_tracker=info,tower_http=info` | |

**Put it behind authentication.** The app has no login, and anyone who can reach it can change
your Hardcover library with your token. Keep it on a private network or VPN, or behind a reverse
proxy that does auth. It does reject cross-site form posts, so another website you visit can't
submit its buttons.

Example systemd unit:

```ini
[Service]
ExecStart=/opt/author-tracker/author-tracker
Environment=BIND_ADDR=127.0.0.1:3000
EnvironmentFile=/etc/author-tracker.env   # HARDCOVER_TOKEN=...
DynamicUser=yes
Restart=on-failure
```

## Pages

- **Upcoming** (`/`): books by followed authors that haven't come out yet. Ones on your list are
  grouped by month. Unmarked ones appear under "Not sorted yet" so you can triage them. Not-for-me
  books are hidden.
- **Authors** (`/authors`): who you follow, plus author search.
- **Author** (`/authors/{id}`): upcoming books, then published ones, newest first. Entries with
  zero Hardcover readers are hidden behind a "show more" link. These are mostly translations and
  unmerged duplicates.
- **Calendar feed** (`/calendar.ics`): subscribe from Apple or Google Calendar to get release-day
  all-day events for the upcoming books you want.

## How it stays in sync with Hardcover

Only catalog data is cached: which books each author wrote, their dates, covers and series. It
lives in memory for `CATALOG_TTL_SECS`, and the "Re-check Hardcover" links clear it.

Your own data is read from Hardcover on every page load: follows and statuses. A change you make
in Hardcover's apps shows up the next time you load a page here. After you press a button, the
app reads the entry back from Hardcover and draws what Hardcover actually has. This matters
because Hardcover sometimes reports a write as timed out when it actually landed.

Rate limits: Hardcover allows 60 requests a minute, bursts of 10 and 5,000 a day on the free plan.
Every top-level GraphQL field counts as one request. A page view costs 1–3 requests when the
cache is warm. A button press costs about 3: read the entry, write it, read it back. A cold
Upcoming page costs one extra request per 10 followed authors.

## Behaviour to know about

- **Marking a book Read in Hardcover records a finished read dated today.** That's Hardcover's
  behaviour for status 3, not this app's. To backdate a read, set the date on Hardcover.
- **"Not for me" uses Hardcover's Ignored status.** Hardcover describes it as hiding the book on
  the site. Hardcover's own UI may not let you set or clear it, so undo it here by pressing the button again.
- **Clearing never deletes history.** Pressing an active Want or Not-for-me button removes the book
  from your Hardcover library, but only if the entry has no rating, review, notes or reading
  history. An active Read button does nothing.
- Status changes can appear in your Hardcover activity and journal the same way they do when you
  make them in Hardcover's own apps.
- Release dates are only as good as Hardcover's data. Books often show up there late, and dates
  slip. Books with only a year appear under "<year> · date not announced".
- A co-authored book appears on each followed author's page, and once on Upcoming.

## Development

```sh
cargo test                                  # unit tests + end-to-end tests against a mock API
cargo run --example mock_hardcover          # fake Hardcover on :4000 with sample data
HARDCOVER_API_URL=http://127.0.0.1:4000/ HARDCOVER_TOKEN=test-token cargo run
```

Layout:

- `src/hardcover.rs`: GraphQL client and every query/mutation.
- `src/catalog.rs`: the catalog cache.
- `src/app.rs`: routes and handlers.
- `src/views.rs`: HTML via [maud](https://maud.lambda.xyz), server-rendered.
- `src/ics.rs`: the calendar feed.
- `static/app.css`: plain CSS. Light and dark follow the system setting.
- `static/app.js`: about 40 lines that update one book row in place when you press a button.
  Without it, the forms post normally and the page reloads.

The queries follow Hardcover's [API docs](https://docs.hardcover.app) and
[schema](https://github.com/hardcoverapp/hardcover-docs/blob/main/schema.graphql). The API is in
beta and may change. If a page starts showing a Hardcover error after an API change, look in
`hardcover.rs` first.
