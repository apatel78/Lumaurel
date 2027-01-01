# Development

To just use the app, follow the [quick start](../README.md#quick-start). This page is for changing the code.

- [Run it from source](#run-it-from-source)
- [Start with your own data](#start-with-your-own-data)
- [Tests](#tests)
- [Architecture](#architecture)

## Run it from source

You need [Rust](https://rustup.rs), [Node 22+](https://nodejs.org), [Docker](https://docs.docker.com/get-docker/) and OpenSSL:

| | |
| --- | --- |
| **Mac** | `brew install openssl@3 pkg-config` |
| **Ubuntu or Debian** | `sudo apt install build-essential libssl-dev pkg-config` |
| **Windows** | Use [WSL](https://learn.microsoft.com/windows/wsl/install) and follow the Ubuntu steps |

```bash
cp .env.example .env
docker compose up -d --wait db       # only the database, on localhost:5432
(cd web && npm ci && npm run build)
cargo run -- demo-data               # optional: a year of made-up accounts
cargo run
```

The first start fills in the keys in `.env` and prints a link to create your passkey.
To skip signing in while you work, add `DEV_AUTH_BYPASS=1` to `.env`. It's refused in production.

**Port 5432 already in use?** Change it in both `DB_PORT` and `DATABASE_URL` in `.env`.

After a change in `web/`, run its build again and reload. The app is at <http://localhost:3000>.

## Start with your own data

`cargo run -- demo-data` puts sample data in the database itself, and the app says so on every page. To start empty, stop
the app and delete the database, passkey included:

```bash
docker compose down -v
docker compose up -d --wait db
cargo run
```

To only look at sample data, use the **Demo mode** switch instead. It keeps sample data apart from yours.

## Tests

With the database running:

```bash
cargo test
cargo clippy --all-targets -- -D warnings
(cd web && npm test && npm run build)
```

Each integration test creates its own temporary database, so your local data isn't touched.

## Architecture

```mermaid
flowchart LR
    B[Browser or phone] --> U[Function URL]
    U --> L[Lambda<br/>Rust, arm64]
    E[EventBridge Scheduler<br/>daily + catch-up] --> L
    L --> P[(Postgres<br/>Neon)]
    L --> S[Plaid and SimpleFIN]
    M[SSM Parameter Store<br/>encrypted settings] --> L
```

The same binary runs on your computer, in Docker and on Lambda.

| Folder | What's in it |
| --- | --- |
| `src/` | The Rust server, organized by feature |
| `web/` | The React app, served at `/app/`. It reads JSON from `/api/v1/*` |
| `templates/` | The pages the server renders itself: sign-in, setup, connections and CSV import |
| `migrations/` | The database schema as plain SQL, applied when the app starts |
| `deploy/` | Scripts for setup, releases, the daily sync, the spending cap and backups |
| `tests/` | Integration tests, with stand-ins for Plaid and SimpleFIN |

### Security details

- Bank credentials are encrypted with AES-256-GCM before they're stored. Session tokens are stored only as HMACs.
- [Agent tokens](agent-api.md) are stored the same way, and work only on the routes listed in `src/web/agent.rs`. A new route is refused until it's added there.
- Production settings are an encrypted Parameter Store entry, never in the repo or the build.
- Repeated failed sign-ins are rate-limited.
- The daily sync on AWS is an IAM-authorized call that the public address can't make.
