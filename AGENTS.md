# AGENTS.md

Guide for contributors and coding agents working in this repository.

## Overview

ZeitZeit is a self-hosted personal time tracker exposed as a REST API (a small Toggl). A user has projects and tags, starts and stops a timer or enters time manually, and gets reports (totals by project, day and week, in the user's timezone).

A UI or CLI client is out of scope until after v0.1.

Built so far: auth (register, login, logout), `GET /api/v1/users/me`, project and tag CRUD (create, list, get, update, delete), and time entries: manual CRUD, a timer (start, stop, current) and a list filtered by local date range, project and tag. Reports are not built yet.

Routes today: `GET /healthz`, `GET /readyz`, `POST /api/v1/auth/{register,login,logout}`, `GET /api/v1/users/me`, `GET`/`POST /api/v1/projects`, `GET`/`PATCH`/`DELETE /api/v1/projects/{id}`, the same five for `/api/v1/tags`, `GET`/`POST /api/v1/time-entries`, `POST /api/v1/time-entries/{start,stop}`, `GET /api/v1/time-entries/current`, `GET`/`PATCH`/`DELETE /api/v1/time-entries/{id}`, and the OpenAPI spec at `GET /api/v1/openapi.json`.

## Stack

- Rust, edition 2024, MSRV 1.94. CI and the Dockerfiles pin toolchain 1.100.0.
- Axum 0.8, sqlx 0.9 (Postgres 19), garde (validation), Argon2 (passwords), tower-http and tower_governor (middleware), tracing (logs).
- sqlx queries are runtime-checked (`sqlx::query` / `query_as`). Do not use the `query!` macros. Migrations are embedded.
- utoipa and utoipa-axum generate the OpenAPI spec from the code (see API documentation below).

Versions are in `Cargo.toml`; resolved versions are in `Cargo.lock`.

## Repository layout

```text
src/
  main.rs        Binary: .env, tracing, config, DB pool, migrations, Argon2 warm-up, serve, graceful shutdown
  lib.rs         Module exports (the integration tests use the library crate)
  router.rs      build_router: routes, middleware stack, /healthz and /readyz, serves the OpenAPI spec
  openapi.rs     ApiDoc: base OpenAPI document (title, description, bearer security scheme)
  config.rs      Config::from_env: env vars (`ZZ_` prefix, `__` separator for nested settings; `DATABASE_URL` is unprefixed) are read into a private RawConfig, then validated (ranges, rate limits) into Config
  db.rs          connect (pool options, per-session Postgres timeouts) and migrate (sqlx::migrate!)
  state.rs       AppState { pool, config: Arc<Config>, hasher: Hasher }
  error.rs       AppError: the single path from error to HTTP (application/problem+json)
  extract.rs     AppJson: JSON extractor that accepts only JSON objects; rejections are problem+json with clean 422 details (`path: message`, no line/column). AppPath, AppQuery. `present`: PATCH deserializer (missing = unchanged, null = 422, or "clear" for `Option<Option<T>>`)
  pagination.rs  Page and PageParams: cursor pagination shared by every list
  name.rs        Name<MAX>: single-line names parsed on deserialize (trimmed, 1..=MAX chars, no control characters)
  auth/          register, login, logout (handlers.rs); Bearer extractor AuthUser (extractor.rs); Argon2 (password.rs); token generation and hashing (tokens.rs); background deletion of expired and revoked tokens (cleanup.rs); SQL (repo.rs); per-route rate limits (mod.rs)
  users/         User row and response DTO, GET /users/me, WeekStart newtype (week_start.rs), DisplayName = Name<254>
  projects/      Project CRUD, ProjectName = Name<200>; the template for CRUD resources
  tags/          Tag CRUD, TagName = Name<100>
  time_entries/  Entry CRUD, timer (start, stop, current), list filters; Description newtype (description.rs)
migrations/      sqlx migrations (embedded at compile time)
tests/           Integration tests, one file per area, shared helpers in tests/common/mod.rs
docker/          Dockerfile, Dockerfile.dev and compose files (compose.yml plus dev and prod overrides)
.github/         CI workflow (ci.yml)
Makefile         Entry points: `make help`
```

This map can go stale. If it disagrees with the code, trust the code and update this file.

## Setup and commands

- `make help` lists all targets.
- Tests need Postgres 19 and `DATABASE_URL`. Start the dev database with `make dev-db-up`.
- `make check` runs what CI runs: format check, clippy with warnings as errors, tests. Run it before every commit.
- Environment variables are documented in `.env.sample`. Do not read or print `.env`; it holds local secrets.

## Architecture and conventions

### Module shape

Each feature module has the same shape: `mod.rs` (routes as an `OpenApiRouter`, and types), `handlers.rs` (HTTP layer and `#[utoipa::path]` docs), `repo.rs` (SQL). Projects are the first CRUD resource and the template for the rest.

A write that takes several statements runs in one transaction inside `repo.rs` (see `time_entries::repo::create` and `update`). Outcomes the handler must tell apart come back as a small repo error enum (`time_entries::repo::WriteError`), with database errors passed through in a `Db` variant; the handler maps it to `AppError` and applies `conflict_on`/`invalid_on` to `Db`, so HTTP statuses and constraint names stay in the handler as in projects and tags. Rejected: returning `AppError` from the repo (the repo would decide HTTP statuses), translating constraints into enum variants in the repo (cleaner, but unlike every other module), and keeping transactions in handlers (handlers mixed HTTP with orchestration).

### Request path

Outermost first: request id (set, then propagated), trace, panic catcher, timeout, body limit, handler. `/auth/register` and `/auth/login` also have a per-IP rate limit, and everything under `/auth` gets `Cache-Control: no-store`. Authenticated routes use the `AuthUser` extractor.

### Errors

Every error goes through `AppError` and comes out as `application/problem+json`. 5xx details are hidden from the response and logged. Do not return bare statuses or plain-text bodies from a handler. Unknown routes (404) and wrong methods (405, with `Allow`) are problem+json too, through the router's fallbacks. Specific conflict details come from `AppError::conflict_on(err, constraint, detail)`, which maps a unique violation of a named index to a 409 with that detail; other unique violations get the generic one. `AppError::invalid_on` does the same for a named CHECK, as a 422; use it only for rules that compare a new value with a stored one (`time_entries_stopped_after_started` on PATCH and stop), and validate everything else in the application.

Postgres cannot store NUL (`\0`) in `text` and fails with SQLSTATE 22021. `AppError` maps that to 422 as a backstop for input that reaches a query unvalidated (the login email, for example); validated fields reject it earlier with a clearer message.

### API documentation (OpenAPI)

The spec is generated from the code with utoipa and utoipa-axum, serialized once at startup and served as JSON at `GET /api/v1/openapi.json`. There is no Swagger UI for now.

- Register every route with `OpenApiRouter::routes(routes!(handler))` and give the handler a `#[utoipa::path]`. A plain `.route(...)` still works but leaves the route out of the spec, so do not use it for API routes. For per-route layers, use `routes!(handler).map(|route| route.route_layer(...))`, as the rate-limited auth routes do.
- Request and response DTOs derive `ToSchema`. Newtypes declare their wire type (`#[schema(value_type = i16, minimum = 0, maximum = 6)]` on `WeekStart`). `#[schema]` limits mirror the `#[garde]` rules (or the newtype's parsing rules) and are kept in sync by hand. `Name` fields use `#[schema(value_type = String, min_length = 1, max_length = MAX, pattern = r"^[^\x00-\x1F\x7F-\x9F]*$")]`; utoipa only accepts a literal pattern, so it is repeated on each field.
- Authenticated routes declare `security(("bearer" = []))`. The scheme is registered in `openapi.rs`.
- List every error status a handler can return as a tuple: `(status = ..., description = "...", body = ProblemDetails, content_type = "application/problem+json")`. Rate-limited routes also document the `Retry-After` header on 429. Generic errors that any route can return (413, 415, 503) are not listed.
- Error tuples are repeated in each handler on purpose, so each endpoint lists exactly its own errors with its own wording. Rejected: shared `IntoResponses` types (shorter, but schemas referenced only through them are not collected by `routes!`, so `ProblemDetails` would need manual registration) and `ToResponse` (emits `$ref`s to `components.responses`, which `routes!` does not collect either, leaving them dangling).
- `/healthz` and `/readyz` are in the spec under the `health` tag. They return plain text, the one exception to the problem+json rule.

### Configuration

`Config::from_env` reads environment variables into a private `RawConfig`, then validates them (ranges, rate limits) into `Config`. Add new settings the same way, with validation.

### Authentication

Sessions are opaque random tokens; only their SHA-256 is stored. Argon2 hashing and verification run through `spawn_blocking` so they do not block the async runtime, and always through `auth::password::Hasher`, which allows at most `hash_concurrency` (`ZZ_HASH_CONCURRENCY`) at a time to bound CPU and memory. Its semaphore permit moves into the blocking task, so a timed-out request cannot release it while Argon2 still runs. Do not call `spawn_blocking` for Argon2 directly.

Expired and revoked tokens are deleted hourly (and once at startup) by a background task in `auth::cleanup`, which `main.rs` aborts before closing the pool. Lookups already reject these tokens, so the task only keeps the table small. Tokens with no expiry are kept until revoked.

### Data access

- Scope by user: every query on user-owned data filters by `user_id`, and another user's resource is a 404. The composite foreign keys in the schema are a backstop; the code must not rely on them alone.
- Validate in the application so error messages are useful. Keep the CHECK constraints in the migrations in sync with that validation. The database is the last line of defence, not the first.
- Single-line names typed by people (display, project and tag names) use `Name<MAX>`, which parses and validates on deserialize, with `#[garde(skip)]` on the field. Their column gets a matching CHECK: the length, plus `!~ '[\x01-\x1f\x7f-\x9f]'` for control characters (the range starts at `\x01` because NUL cannot be stored at all). Multi-line text (entry descriptions) uses `time_entries::Description`: `\r\n` and `\r` become `\n`, trimmed, at most 3000 chars, tab and newline are the only control characters allowed; its CHECKs are in the migration.
- Until the project is published, the schema lives in the initial migration and is edited in place; after changing it, reset the dev database (remove its container and volume). Once published, migrations are append-only: never edit one that has been applied anywhere; add a new one.

### Secrets

Tokens and passwords never appear in logs, errors or responses. Login must not reveal whether an email exists.

### Time

- Store `timestamptz`.
- Do not mix two clocks (app `Utc::now()` vs. the database's `now()`) within one operation without a reason.
- Watch for timezone and DST edge cases in reports.
- The timer uses the database's `now()` for both start and stop; manual entries carry the client's times.
- Date filters take local dates in the user's timezone and convert local midnight in SQL (`date::timestamp AT TIME ZONE users.timezone`), so 23- and 25-hour days are whole. An entry belongs to the day it started on, even if it runs past midnight.

### Concurrency

Consider races, for example one running timer per user and concurrent logins. Keep blocking work off the async runtime.

Time entry writes run in one transaction: the project is checked with `SELECT … FOR SHARE` (so it cannot be archived or deleted before the write commits), then the entry is written, then its tag set. Concurrent timer starts are settled by the `one_running_timer_per_user` index, not by a read first.

### Comments

Comments explain why: invariants, trade-offs, surprising choices. The existing `///` comments are the model.

## Testing

- Integration tests live in `tests/`, one file per area (`health`, `register`, `login`, `logout`, `projects`, `tags`, `time_entries`, `router`, `schema`). Use `#[sqlx::test]` (fresh database per test, migrations applied).
- Shared helpers are in `tests/common/mod.rs`: `test_app` (builds the router with a test `Config`), `TestClient` and `TestRequest` (`get`, `post`, `header`, `bearer`, `json`, `raw`, `send`), `seed_user`, `login`, `token_for` (seed and log in), `json_body`, `assert_problem`, and the route constants `REGISTER`, `LOGIN`, `LOGOUT`, `PROJECTS`, `TAGS`, `TIME_ENTRIES`.
- Name tests as behaviour sentences without a `test_` prefix, e.g. `duplicate_email_is_a_conflict_even_with_different_case`.
- Test through the HTTP surface when possible. Use unit tests for pure logic (tokens, newtypes, parsing).
- For each endpoint, cover: the happy path, validation failures, auth failures, cross-user isolation, conflicts and not-found, boundary values, and the exact problem+json shape of each error.
- For SQL and time logic, cover the awkward cases: concurrency, DST changes, midnight crossings, case-insensitive uniqueness, and NUL or control characters.
- Known gap: the rate limiter never triggers in tests (each request gets a new client IP), so there is no 429 test.

## Documentation

- Keep `README.md`, `.env.sample`, the `Makefile` and this file in sync with the code.
- Document public behaviour where users can find it: endpoints, status codes and error shapes in the OpenAPI spec (`#[utoipa::path]`), env vars in `.env.sample`.
- Record design decisions, with the reasoning and the rejected options, next to the code or in the README.

## Dependencies

Several crates here have had breaking releases, and older examples are often wrong. Check API usage against the versions in `Cargo.lock`, and prefer primary sources (docs.rs, official repositories, specs, the Postgres docs) over blog posts.

## Commits

The history uses Conventional Commits: a lowercase type prefix, a colon, then a short imperative summary in lowercase, with no scope and no trailing period. Types in use: `feat`, `fix`, `test`, `build`, `ci`, `docs`.

```text
feat: add login and logout with token sessions
fix: add one body limit for every route
ci: bump Rust toolchain to 1.100.0
```
