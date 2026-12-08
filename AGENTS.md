# AGENTS.md

Guide for contributors and coding agents working in this repository.

## Project

ZeitZeit is a self-hosted personal time tracker with a REST API, a small Toggl. Users have projects and tags, track time with a timer or with manual entries, and will get reports in their own timezone.

Built so far: auth (register, login, logout, password change), `GET` and `PATCH /users/me`, project and tag CRUD, and time entries with manual CRUD, a timer and a list filtered by local dates, project and tag. Reports are not built yet.

The OpenAPI spec at `GET /api/v1/openapi.json` lists every route. It is generated from the code.

## Stack

- Rust 2024 edition, MSRV 1.94. CI and the Dockerfiles pin toolchain 1.100.1.
- Axum 0.8, sqlx 0.9 with Postgres 19, garde, Argon2, tower-http, tower_governor and tracing.
- utoipa and utoipa-axum generate the OpenAPI spec.
- Queries use `sqlx::query` and `query_as` and are checked at runtime. Don't use the `query!` macros. Migrations are embedded in the binary.

Versions are in `Cargo.toml` and `Cargo.lock`.

## Layout

```text
src/
  main.rs        Startup: .env, config, tracing, pool, migrations, Argon2 warm-up, serve, shutdown
  lib.rs         Module exports. The integration tests use the library crate.
  router.rs      Routes, middleware, /healthz and /readyz, the OpenAPI spec
  openapi.rs     Base OpenAPI document and the bearer scheme
  config.rs      Env vars read into RawConfig, then validated into Config
  db.rs          Pool with per-session Postgres timeouts, and migrations
  state.rs       AppState with the pool, the config and the Argon2 hasher
  error.rs       AppError, the only way from an error to an HTTP response
  extract.rs     AppJson, AppPath, AppQuery and the `present` PATCH deserializer
  pagination.rs  Cursor pagination shared by every list
  name.rs        Name<MAX>, the newtype for single-line names
  auth/          Register, login, logout, password change, AuthUser extractor, Argon2, tokens, token cleanup, rate limits
  users/         User row and DTOs, GET and PATCH /users/me, WeekStart
  projects/      Project CRUD, the template for other CRUD modules
  tags/          Tag CRUD
  time_entries/  Entry CRUD, timer, list filters, Description newtype
migrations/      sqlx migrations
tests/           Integration tests, one file per area, helpers in tests/common/mod.rs
docker/          Dockerfiles and compose files (a shared base plus dev and prod overrides)
.github/         CI workflow
Makefile         Entry points, see `make help`
```

If this map disagrees with the code, trust the code and fix the map.

## Commands

- `make help` lists the targets.
- `make check` runs what CI runs: format check, clippy with warnings as errors, and tests. Run it before every commit.
- Tests need Postgres 19 and `DATABASE_URL`. `make dev-db-up` starts the dev database.
- Environment variables are documented in `.env.sample`. Don't read or print `.env`. It holds local secrets.

## Conventions

### Modules

A feature module has `mod.rs` (routes and types), `handlers.rs` (HTTP and `#[utoipa::path]` docs) and `repo.rs` (SQL). Projects are the template.

Writes with several statements run in one transaction in `repo.rs`. For the outcomes the handler must tell apart, the repo returns a small error enum and passes database errors through in a `Db` variant, as `time_entries::repo::WriteError` does. The handler picks the HTTP status and maps named constraints with `conflict_on` or `invalid_on`. We rejected returning `AppError` from the repo, which would put HTTP statuses in the repo, and mapping constraint names in the repo, which no other module does.

### Request path

Layers, outermost first: set and propagate the request id, trace, catch panics, timeout, body limit. `/auth/register`, `/auth/login` and `/auth/password` add a per-IP rate limit, and all of `/auth` gets `Cache-Control: no-store`. Authenticated handlers take the `AuthUser` extractor.

### Errors

- Errors go through `AppError` and come out as `application/problem+json`. 5xx details are logged and hidden from the client. Handlers never return bare statuses or plain text.
- The router's fallbacks make unknown routes (404) and wrong methods (405 with `Allow`) problem+json too.
- `AppJson` accepts only JSON objects. Its 422 details read `path: message`, without line or column.
- Some responses are not problem+json. `/healthz` and `/readyz` return plain text on purpose. The request timeout returns 408 with an empty body, and a caught panic returns 500 with the text "Service panicked".
- `AppError::conflict_on(err, constraint, detail)` turns a unique violation of a named index into a 409 with that detail. Other unique violations get a generic 409.
- `AppError::invalid_on` does the same for a named CHECK, as a 422. Use it only for rules that compare a new value with a stored one, like `time_entries_stopped_after_started` on PATCH and stop. Validate everything else in the application.
- Postgres can't store NUL in `text` (SQLSTATE 22021). `AppError` maps it to 422 as a backstop for unvalidated input such as the login email.

### OpenAPI

The spec is built from the code at startup and served at `GET /api/v1/openapi.json`. `GET /api/v1/docs` renders the same spec with Scalar. The page loads Scalar's JavaScript from the jsDelivr CDN.

- Register routes with `OpenApiRouter::routes(routes!(handler))` and give each handler a `#[utoipa::path]`. A plain `.route(...)` leaves the route out of the spec. For per-route layers, use `routes!(handler).map(|route| route.route_layer(...))` like the auth routes.
- DTOs derive `ToSchema`. Newtypes declare their wire type, for example `#[schema(value_type = i16, minimum = 0, maximum = 6)]` on `WeekStart`.
- `#[schema]` limits copy the `#[garde]` or newtype rules by hand, so keep them in sync. `Name` fields use `#[schema(value_type = String, min_length = 1, max_length = MAX, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$")]`. utoipa only takes a literal pattern, so each field repeats it.
- Authenticated routes declare `security(("bearer" = []))`.
- List every error status a handler can return as `(status = ..., description = "...", body = ProblemDetails, content_type = "application/problem+json")`. Rate-limited routes also document `Retry-After` on 429. Errors any route can return (413, 415, 503) are not listed.
- Each handler repeats its error tuples, so it lists exactly its own errors in its own words. Shared `IntoResponses` and `ToResponse` types were rejected because `routes!` doesn't collect the schemas they reference, which leaves `ProblemDetails` unregistered or `$ref`s dangling.

### Configuration

`Config::from_env` reads env vars into a private `RawConfig` and validates them into `Config`. Variables use the `ZZ_` prefix and `__` for nested settings, except `DATABASE_URL`. New settings follow the same path and get validation.

`ZZ_LOG_FORMAT` is `text` (default, with colours) or `json` (one object per line, no colours, with the current span so the request id shows). `main` initialises tracing after loading the config, so a config error is printed by `anyhow` and not by `tracing`. `docker/compose.prod.yml` sets `json`.

### Authentication

- Sessions are opaque random tokens. Only their SHA-256 is stored.
- Argon2 always runs through `auth::password::Hasher`. It uses `spawn_blocking` and allows at most `ZZ_HASH_CONCURRENCY` hashes at once. The semaphore permit moves into the blocking task, so a timed-out request can't release it while Argon2 still runs. Don't call `spawn_blocking` for Argon2 directly.
- `auth::cleanup` deletes expired and revoked tokens at startup and then every hour. Lookups already reject those tokens, so the cleanup only keeps the table small. Tokens with no expiry stay until revoked.
- Tokens and passwords never appear in logs, errors or responses. Login must not reveal whether an email exists.
- `POST /auth/password` checks the current password (403 if wrong), then updates the hash and revokes every other token of the user in one transaction. It updates `users` first, so the revocation runs after any login that was waiting on the user row. Login inserts its token with `INSERT ... SELECT ... FROM users WHERE password_hash = <verified hash> FOR SHARE`. The share lock conflicts with that update, and a login that verified the old password stores nothing and gets a 401. The plain foreign key lock would not conflict.
- A new password equal to the current one is accepted. It gets a new hash and revokes the other tokens like any change, as Django does. We rejected a 422 for it, because then a 204 would no longer always mean that every other token is revoked.

### Data access

- Every query on user-owned data filters by `user_id`, and another user's resource is a 404. The composite foreign keys in the schema only catch what the code misses.
- Validate in the application, where the error messages can be useful, and keep the CHECK constraints in the migration in sync. The database is the last line of defence.
- Names typed by people (display, project and tag names) use `Name<MAX>`, which trims and validates on deserialize. Mark the field `#[garde(skip)]`. The column gets a CHECK on the length and `!~ '[\x01-\x1f\x7f-\x9f]'` for control characters. The range starts at `\x01` because NUL can't be stored anyway.
- Entry descriptions use `time_entries::Description`. It turns `\r\n` and `\r` into `\n`, trims, and allows at most 3000 characters. Tab and newline are the only control characters allowed.
- Until the first release, the schema lives in the initial migration and is edited in place. After an edit, reset the dev database by removing its container and volume. After the first release, migrations are append-only.

### Time

- Store `timestamptz`.
- Don't mix the app clock (`Utc::now()`) and the database clock (`now()`) in one operation without a reason.
- Watch for timezone and DST edge cases, in reports too.
- The timer uses the database's `now()` for start and stop. Manual entries carry the client's times.
- Date filters take local dates and convert local midnight in SQL with `date::timestamp AT TIME ZONE users.timezone`, so 23- and 25-hour days stay whole. An entry belongs to the day it started on, even if it runs past midnight.

### Concurrency

- Think about races, such as two timer starts or two logins at once. Keep blocking work off the async runtime.
- Time entry writes run in one transaction. It locks the project with `SELECT ... FOR SHARE` so nobody can archive or delete it before the commit, then writes the entry, then its tags.
- The `one_running_timer_per_user` index settles concurrent timer starts. There is no read before the insert.

## Testing

- Integration tests live in `tests/`, one file per area. Use `#[sqlx::test]`, which gives each test a fresh database with the migrations applied.
- The helpers in `tests/common/mod.rs` are `test_app`, `TestClient` (`get`, `post`, `put`, `patch`, `delete`), `TestRequest` (`header`, `bearer`, `json`, `raw`, `send`), `seed_user`, `fixture_hash`, `login`, `token_for`, `json_body`, `assert_problem`, `PASSWORD` and the route constants.
- Name tests as sentences about behaviour, without a `test_` prefix, like `duplicate_email_is_a_conflict_even_with_different_case`.
- Test through HTTP where you can. Use unit tests for pure logic such as tokens, newtypes and parsing.
- For each endpoint, cover the happy path, validation, auth failures, cross-user isolation, conflicts and not-found, boundary values, and the problem+json shape of each error.
- For SQL and time logic, also cover concurrency, DST changes, midnight crossings, case-insensitive uniqueness, and NUL or control characters.
- The rate limiter never triggers in tests because each request gets a new client IP, so there is no 429 test yet.

## Documentation

Keep `README.md`, `.env.sample`, the `Makefile` and this file in sync with the code. Document endpoints and their errors in `#[utoipa::path]` and env vars in `.env.sample`. Record design decisions and the options you rejected in this file, in the README or next to the code.

### Comments

- Default to no comment. Add one when a reader with the code open would otherwise ask why, or get it wrong. Typical reasons are a limit from outside (Postgres, an RFC, a crate), an invariant, a race, or a choice that looks wrong but isn't.
- Don't repeat what the code, the name or the signature already says.
- One line is normal, and fragments are fine. If a comment needs more than three lines, the explanation probably belongs in this file.
- Doc comments (`///`) are for callers. Start with a short summary in the third person ("Returns ..."), and leave out details the caller doesn't need. Private helpers with clear names often need no doc.
- Describe the code as it is now, with no history and no "not built yet".
- Don't name callers or other modules ("used by X"). Those references go stale.
- Link the source when the reason lives outside the repo.
- Use `// TODO` only for work you finish before committing. Anything longer goes on the Fizzy board.

### Prose

These rules apply to comments, doc comments, OpenAPI descriptions, Markdown files and commit messages.

- Plain ASCII. Write `->` and `...`, with no em dashes and no curly quotes.
- Avoid semicolons and use colons rarely. Write two sentences, or join them with "and" or "but".
- Plain words. Write "is" instead of "serves as" and "makes sure" instead of "ensures". No "crucial", "robust" or "seamless".
- No "not X but Y" or "rather than" framing unless the contrast is the point. No lists of three just for rhythm.
- At most one aside in parentheses per sentence.
- In Markdown, no bold labels at the start of list items and no title-case headings.

## Dependencies

Several crates here had breaking releases, and older examples are often wrong. Check APIs against the versions in `Cargo.lock`. Prefer primary sources such as docs.rs, the official repositories, specs and the Postgres docs.

## Commits

Conventional Commits with a lowercase type, no scope, and a short imperative summary in lowercase with no trailing period. Types in use are `feat`, `fix`, `refactor`, `test`, `build`, `ci` and `docs`.

```text
feat: add login and logout with token sessions
fix: add one body limit for every route
```
