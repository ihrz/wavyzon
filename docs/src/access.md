# Users & admin center

The `access` plugin (compiled in by default, off until configured) turns a
node into a multi-user one:

- **users**, each with its own token made by the node and its own rights;
- **sandboxed sessions**: the sessions a user opens, and their players, answer
  that user only;
- an **admin center**, a web page served by the node on its own port at
  `/v4/admin-center`;
- **fail2ban**: an IP that fails to authenticate too often is blocked for good.

`WAVYZON_PASSWORD` keeps working as the node's main account. A node without
the settings below behaves exactly as before.

## Settings

| Variable | Default | Description |
| --- | --- | --- |
| `WAVYZON_PLUGIN_ACCESS_ADMIN_TOKEN` | none | Turns users and the admin center on. At least 16 characters; keep it secret, it manages every user. |
| `WAVYZON_PLUGIN_ACCESS_FAIL2BAN` | none (off) | `<tries>:<window>:<action>`, see [fail2ban](#fail2ban). Works with or without an admin token. |
| `WAVYZON_PLUGIN_ACCESS_DB` | `$WAVYZON_DATA_DIR/plugins/access/access.db` | The database file (SQLite). |

A wrong `FAIL2BAN` value or a too short admin token stops the node at startup,
with the reason. Leave `access` out of `WAVYZON_PLUGINS`, or build without the
`plugin-access` cargo feature, to leave it out entirely.

## Users and tokens

The admin creates a user by name in the admin center. The node makes its
token, `wz_` followed by 40 hex characters, and shows it **once**: only its
SHA-256 is stored. A bot uses it exactly like the node password (Lavalink's
`password`, the `Authorization` header of REST calls and of the WebSocket).

Each user has **rights**, editable at any time:

| Right | Routes |
| --- | --- |
| `players` | the WebSockets, `/v1|v4/sessions/…` and their players (play music) |
| `tracks` | `loadtracks`, `decodetrack(s)`, lyrics, mix analysis, plugin routes, and every other route not listed here |
| `node` | `/v1|v4/info`, `/v1|v4/stats`, `/v1/clock`, `/v1/plugins`, `/version`, `/metrics` |
| `cache` | the peer cache routes (`/v1/cache/*`) |

A new user gets `players`, `tracks` and `node`. A request outside its rights
gets `403 this token has no … access`; a turned-off user gets `403 this
account is turned off`.

Turning a user off, deleting it or giving it a new token **closes its open
sessions** at once (a new token is usually a leak). The old token stops
working immediately.

### Magic links

Instead of passing a token around, the admin can give a user a **one-time
link** (`/v4/admin-center/claim/<code>`, valid 24 hours). Opening it shows a
button; the user gets a new token, its old one stops, and the link is spent.
A wrong, used or expired code counts as a failed authentication.

## Sandboxed sessions

Every session remembers who opened it: the main password, or a user. Its
routes (`/v1|v4/sessions/<id>/…`, players included) answer that owner only;
anyone else gets the same `404 unknown session` as for a session that doesn't
exist, so nothing leaks. A session can only be resumed by its owner. The
owner is saved with the session for resuming after a restart.

## fail2ban

`WAVYZON_PLUGIN_ACCESS_FAIL2BAN=<tries>:<window>:<action>`:

- `tries`: 1 to 20, the failed authentications allowed within the window; the
  last one blocks.
- `window`: a number and a unit: `min`/`minute(s)`, `h`/`hour(s)`,
  `d`/`day(s)`, `w`/`week(s)`, `mo`/`month(s)` (30 days), `y`/`year(s)`
  (365 days). A bare `m` is refused (minute or month?). At most 10 years.
- `action`:
  - `BLOCK`: every request from the IP is answered `403 this address is
    blocked`;
  - `IGNORE_BLOCK`: the IP's connections are closed as soon as they are
    accepted, without a single byte read or written.

`3:20d:BLOCK` = the third failure within 20 days blocks the IP.

A failure is a wrong password or user token, a wrong admin token on
`/v4/admin/*`, or a wrong magic link code. Blocks are permanent until lifted
in the admin center, which can also block an IP by hand. The counters survive
a restart (they are in the database), and at most 50 000 IPs are tracked at
once (beyond that, new IPs aren't counted and a warning is logged).

The client IP is the TCP peer: behind a reverse proxy, every request comes
from the proxy, so fail2ban would block the proxy. Use it on a node reached
directly, or block at the proxy.

## Admin center

`/v4/admin-center` is a static page, served by the node on its own port with
no other dependency. It asks for the admin token, keeps it for the browser
tab only, and shows:

- the node: users, sessions, players and blocked IPs;
- the users: rights (checkboxes), on/off, rename, new token, magic link,
  delete, and each user's sessions and players;
- fail2ban: the rule in force, the blocked IPs (unblock), and a form to block
  an IP by hand.

The page sends a strict Content-Security-Policy, is never framed nor cached,
and never sends a referrer (a magic link's code stays out of other sites'
logs).

## Storage and security

- Database: SQLite, `WAVYZON_PLUGIN_ACCESS_DB`. Tokens and magic link codes
  are stored as their SHA-256 only.
- Blocked IPs are sealed with **AES-256-GCM** and found through an HMAC-SHA256
  index, so the file never holds an IP in clear. The keys are in `ip.key`
  (64 random bytes, owner-only, in `$WAVYZON_DATA_DIR/plugins/access/`, made
  on first start). Losing it makes the blocked IPs unreadable (the admin
  center shows them as sealed, and they no longer match): back it up with the
  database.
- The admin token is compared in constant time.

## Admin API

Everything the page does goes through a JSON API under `/v4/admin/`, with the
admin token as `Authorization`:

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| `GET` | `/v4/admin/overview` | | `{users, main, blocks, fail2ban, scopes}` |
| `POST` | `/v4/admin/users` | `{name, scopes?}` | `201 {user, token}` |
| `PATCH` | `/v4/admin/users/<id>` | `{name?, enabled?, scopes?}` | `{user}` |
| `DELETE` | `/v4/admin/users/<id>` | | `204` |
| `POST` | `/v4/admin/users/<id>/token` | | `{token}` |
| `POST` | `/v4/admin/users/<id>/link` | | `{code, path, expiresAt}` |
| `POST` | `/v4/admin/blocks` | `{ip, action?}` | `201` with the blocked IPs |
| `DELETE` | `/v4/admin/blocks/<id>` | | `204` |
| `POST` | `/v4/claim/<code>` (no token) | | `{name, token}` |

A user is `{id, name, enabled, scopes, createdAt, updatedAt, sessions,
players}`. Errors use the node's shape (`status`, `error`, `message`).

## How it plugs in

The plugin uses two extension points any plugin can use (see
[Writing plugins](plugins.md#7-gates)): a **gate**, asked before the node's
password for every request and every new connection, and **root routes** for
the admin center's absolute paths. The node itself only knows that a session
has an owner.
