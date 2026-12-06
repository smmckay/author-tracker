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
| Not for me | on your private list named *Not for me* (no status) |
| Reading / Paused / DNF set elsewhere | shown as a label; the Upcoming page treats them like Want |

## Running it

1. Create a token at <https://hardcover.app/account/api>. It needs these scopes:
   `read:me:content`, `read:catalog`, `read:library`, `write:library`, `read:lists`,
   `write:lists`, `read:social`, `write:social`. Tokens expire on the date you pick, so set a reminder.
2. Build and run:

   ```sh
   cargo build --release
   HARDCOVER_TOKEN=... ./target/release/author-tracker
   ```

3. The app joins your [Tailscale](https://tailscale.com) tailnet as its own machine, named
   `author-tracker`, using [tailscale-rs](https://github.com/tailscale/tailscale-rs). The first
   time, it logs a `login.tailscale.com` link: open it to add the machine to your tailnet. Or set
   `TS_AUTH_KEY` to an [auth key](https://login.tailscale.com/admin/settings/keys) and it joins on
   its own. The machine's identity is saved in `TS_STATE_FILE`, so later starts need neither.
4. Open `http://author-tracker/` from any device on the tailnet (MagicDNS), or the tailnet IP the
   app logs at startup.

The app listens only inside the tailnet. It opens no port on the host's own network, and the host
doesn't need the Tailscale client installed.

| Variable | Default | |
|---|---|---|
| `HARDCOVER_TOKEN` | (required) | With or without the `Bearer ` prefix |
| `HARDCOVER_TOKEN_FILE` | (none) | File holding the token, in place of `HARDCOVER_TOKEN` |
| `TS_AUTH_KEY` | (none) | Tailscale auth key. Only needed until the node has joined |
| `TS_AUTH_KEY_FILE` | (none) | File holding the auth key, in place of `TS_AUTH_KEY` |
| `TS_STATE_FILE` | `tailscale-state.json` | The node's keys. Created if missing. Keep it private |
| `TS_HOSTNAME` | `author-tracker` | Machine name on the tailnet |
| `TS_CONTROL_URL` | Tailscale's | For a self-hosted control server, such as Headscale |
| `PORT` | `80` | Port on the app's tailnet address |
| `CATALOG_TTL_SECS` | `21600` (6 h) | How long each author's book list is cached |
| `NOT_FOR_ME_LIST` | `Not for me` | Name of the Hardcover list that holds Not-for-me books |
| `HARDCOVER_BURST` | `10` | Your plan's burst limit (15 on Supporter) |
| `HARDCOVER_API_URL` | Hardcover's endpoint | For the mock server |
| `RUST_LOG` | `author_tracker=info,tower_http=info` | |

**Limit who can reach it.** The app has no login, and anyone who can reach it can change your
Hardcover library with your token. On a shared tailnet, use your
[access controls](https://tailscale.com/kb/1018/acls) to allow only your own devices to reach the
`author-tracker` machine. The app also rejects cross-site form posts, so another website you visit
can't submit its buttons.

tailscale-rs is early software. Expect more bugs and missing features than in the regular
Tailscale client, and connections that go through Tailscale's relays more often than they need to.

Example systemd unit:

```ini
[Service]
ExecStart=/opt/author-tracker/author-tracker
Environment=TS_STATE_FILE=/var/lib/author-tracker/tailscale-state.json
# Root-only files. systemd hands them to the service as credentials.
LoadCredential=hardcover-token:/etc/author-tracker/hardcover-token
Environment=HARDCOVER_TOKEN_FILE=%d/hardcover-token
# Only needed for the first start:
LoadCredential=tailscale-auth-key:/etc/author-tracker/tailscale-auth-key
Environment=TS_AUTH_KEY_FILE=%d/tailscale-auth-key
DynamicUser=yes
StateDirectory=author-tracker
Restart=on-failure
```

### NixOS

The flake provides a NixOS module that runs the app as a hardened systemd service:

```nix
{
  inputs.author-tracker.url = "github:smmckay/author-tracker";

  outputs = { nixpkgs, author-tracker, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [
        author-tracker.nixosModules.default
        {
          services.author-tracker = {
            enable = true;
            # Files that exist only at runtime, such as sops-nix or agenix secrets.
            # They can stay readable only by root.
            hardcoverTokenFile = "/run/secrets/hardcover-token";
            # Only needed for the first start:
            tailscaleAuthKeyFile = "/run/secrets/tailscale-auth-key";
          };
        }
      ];
    };
  };
}
```

The two secret files reach the service as systemd credentials, so they never enter the Nix store
or the service's environment. `environmentFile` is the alternative: a file of `NAME=value` lines,
such as `HARDCOVER_TOKEN=...`.

Other options, with their defaults: `hostname` (`"author-tracker"`), `port` (`80`),
`controlUrl`, `catalogTtl` (`21600`), `notForMeList` (`"Not for me"`), `hardcoverBurst` (`10`),
`logFilter`, `extraEnvironment` and `package`. The node's Tailscale state is kept in
`/var/lib/author-tracker`. Without an auth key, find the login link with
`journalctl -u author-tracker`. The host's firewall needs no change, because the app listens only
inside the tailnet.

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

Your own data is read from Hardcover on every page load: follows, statuses and what's on the
Not-for-me list. A change you make
in Hardcover's apps shows up the next time you load a page here. After you press a button, the
app reads the entry back from Hardcover and draws what Hardcover actually has. This matters
because Hardcover sometimes reports a write as timed out when it actually landed.

Rate limits: Hardcover allows bursts of 10 requests, refilling at one a second (60 a minute), and
5,000 a day on the free plan. Every top-level GraphQL field counts as one request, and nested
fields are free. So the app reads all your own data in one query nested under `me`, and uses what
each write returns instead of reading the book back.

| | Requests (warm cache) |
|---|---|
| Upcoming page, calendar feed | 2 |
| Author page | 1 |
| Read or Want | 2 (3 if the book was on the Not-for-me list) |
| Not for me | 2 (+1 the first time, to create the list; +1 to drop a Want entry) |

A cold catalog costs one more request per 10 followed authors. The app keeps its own count of
Hardcover's bucket. When a request would go over, it waits up to 10 seconds instead of being
refused. A short refusal from Hardcover (other apps share your allowance) is waited out and retried
once.

## Behaviour to know about

- **Marking a book Read in Hardcover records a finished read dated today.** That's Hardcover's
  behaviour for status 3, not this app's. To backdate a read, set the date on Hardcover.
- **"Not for me" is a list, not a status.** The first press creates a private list named
  `NOT_FOR_ME_LIST` in your Hardcover account. Books on it aren't hidden anywhere on Hardcover, and
  you can add or remove books there too. Hardcover finds the list by name, so if you rename the list
  on Hardcover, rename it here too.
- **The three buttons stay exclusive.** Not for me drops a plain Want entry from your library.
  Read or Want takes the book off the list. A Read book, or a Want book with a rating, notes or
  history, keeps its status when you add it to the list. On the Upcoming page and in the calendar,
  the list wins.
- **Older Ignored books still count.** A book with Hardcover's Ignored status (status 6) shows
  as Not for me. Pressing the button again clears that status. This app never sets Ignored.
- **Clearing never deletes history.** Pressing an active Want button removes the book from your
  Hardcover library, but only if the entry has no rating, review, notes or reading history.
  Pressing an active Not-for-me button takes the book off the list. An active Read button does
  nothing.
- Status changes can appear in your Hardcover activity and journal the same way they do when you
  make them in Hardcover's own apps.
- Release dates are only as good as Hardcover's data. Books often show up there late, and dates
  slip. Books with only a year appear under "<year> · date not announced".
- A co-authored book appears on each followed author's page, and once on Upcoming.

## Development

```sh
cargo test                                  # unit tests + end-to-end tests against a mock API
cargo run --example mock_hardcover          # fake Hardcover on :4000 with sample data
HARDCOVER_API_URL=http://127.0.0.1:4000/ HARDCOVER_TOKEN=test-token TS_HOSTNAME=author-tracker-dev cargo run
```

`cargo run` joins your tailnet too, so open the dev copy at `http://author-tracker-dev/`. The tests
don't use Tailscale: they serve the router on `127.0.0.1`.

Layout:

- `src/hardcover.rs`: GraphQL client and every query/mutation.
- `src/catalog.rs`: the catalog cache (books, author names and photos).
- `src/ratelimit.rs`: request costs and the local copy of Hardcover's rate-limit bucket.
- `src/main.rs`: settings, joining the tailnet and serving on it.
- `src/app.rs`: routes and handlers.
- `src/views.rs`: HTML via [maud](https://maud.lambda.xyz), server-rendered.
- `src/ics.rs`: the calendar feed.
- `static/app.css`: plain CSS. Light and dark follow the system setting.
- `static/app.js`: about 50 lines that update one book row in place when you press a button, one
  press per row at a time.
  Without it, the forms post normally and the page reloads.

The queries follow Hardcover's [API docs](https://docs.hardcover.app) and
[schema](https://github.com/hardcoverapp/hardcover-docs/blob/main/schema.graphql). The API is in
beta and may change. If a page starts showing a Hardcover error after an API change, look in
`hardcover.rs` first.
