# AGENTS.md

Guide for contributors and coding agents working in this repository.

## Project

ZeitZeit is a self-hosted personal time tracker with a REST API. Users have projects and tags, track time with a timer or with manual entries, and will get reports in their own timezone. Reports are not built yet.

The project is AGPL-3.0-or-later. The OpenAPI document links the source from `repository` in `Cargo.toml`. A modified version must point `repository` at its own source (AGPL section 13).

The OpenAPI spec at `GET /api/v1/openapi.json` lists every route. It is generated from the code.

## Stack

Rust 2024 with axum, sqlx on Postgres 19, garde, Argon2, tower-http, tower_governor, tracing, and utoipa for the OpenAPI spec. The MSRV and versions are in `Cargo.toml` and `Cargo.lock`. CI and the Dockerfiles pin the toolchain.

Queries use `sqlx::query` and `query_as` and are checked at runtime. Don't use the `query!` macros. Migrations are embedded in the binary.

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
  auth/          Register, login, logout, password and email change, API tokens, AuthUser, SessionUser and RegistrationOpen extractors, Argon2, token cleanup, rate limits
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

- `make help` lists the targets. `make check` runs what CI runs. Run it before every commit.
- `make run` and `make test` run the API and the tests in the dev container, which starts the database and leaves it running. CI runs the tests outside Docker, with its own Postgres service.
- `.env` holds the `POSTGRES_*` settings, and compose builds the database URL from them. So `POSTGRES_PASSWORD` must not contain characters that need escaping in a URL, such as `@ : / % # ?`. Plain `cargo run` and `cargo test` on the host have no database URL.
- To reset the dev database, run `make dev-down`, then `docker volume rm zeitzeit_pgdata`. The app applies the migrations on its next start, and every test gets a fresh database.
- Environment variables are documented in `.env.sample`. Don't read or print `.env`. It holds local secrets.

## Conventions

### Modules

A feature module has `mod.rs` (routes and types), `handlers.rs` (HTTP and `#[utoipa::path]` docs) and `repo.rs` (SQL). Copy the structure of `projects/` for a new CRUD module.

Writes with several statements run in one transaction in `repo.rs`. For the outcomes the handler must tell apart, the repo returns a small error enum and passes database errors through in a `Db` variant, as `time_entries::repo::WriteError` does. The handler picks the HTTP status and maps named constraints with `conflict_on` or `invalid_on`.

Two options were rejected. Returning `AppError` from the repo would put HTTP statuses in the repo. Mapping constraint names in the repo would differ from every other module.

### Requests and errors

- Middleware layers are set in `router.rs`, and per-route rate limits in `auth/mod.rs`. Authenticated handlers take the `AuthUser` extractor, and handlers that change credentials or tokens take `SessionUser`.
- Handlers return errors through `AppError`, which renders `application/problem+json` and hides 5xx details. They never return bare statuses or plain text. `error.rs` maps database errors.
- Problems in the path or query string, including cursors and `from` after `to`, are 400.
- `AppQuery` names the parameter and never forwards library text. Its own detail is `invalid value for query parameter` followed by the name.
- A well-formed JSON body with a bad field is 422 `validation_failed`. Malformed JSON is 400.
- A bad cursor is `invalid_cursor`, and a client restarts paging on it. Every cursor key type implements `CursorKey`, so each list checks its cursor in `pagination.rs`.
- `limit` is clamped to 1 to 100. A value that isn't a `u32` is a 400.
- Some responses are not problem+json on purpose. `/healthz` and `/readyz` return plain text, the request timeout returns 408 with an empty body, and a caught panic returns 500 with the text "Service panicked".
- Every problem+json body has a `code` from `ErrorCode`. Clients match on `code` and never on `detail`, so a code is never renamed or given a new meaning, but a detail can be reworded.
- New codes can be added at any time without a new API version. A client treats a code it doesn't know like the generic error for the HTTP status, so a Rust client needs a fallback variant marked `#[serde(other)]` in its code enum. Without it, any new code would break deserialization in older clients.
- A problem that clients must tell apart from others with the same status gets its own `AppError` unit variant and code, like `TimerRunning` and `ProjectArchived` on 409. Its text lives in `#[error]` and its status and code in `status_code_and_detail`. Other errors get a generic code for their status, like `not_found` or `validation_failed`. We rejected passing a code and a detail at each call site, which lets one code drift to different texts or statuses.
- `not_found` is for the resource in the URL. An unknown project or tag id in the body is `project_not_found` or `tag_not_found`, so a client knows which id it sent was wrong.
- `type` is always `about:blank`. RFC 9457 prefers a URL per problem type, but a self-hosted instance has no stable place to publish them.
- `AppError::conflict_on` turns a unique violation of a named index into the given 409 variant. `AppError::invalid_on` turns a violation of a named CHECK into a 422 with a specific detail.

### OpenAPI

`GET /api/v1/docs` renders the spec with Scalar, which loads its JavaScript from the jsDelivr CDN.

- Register routes with `OpenApiRouter::routes(routes!(handler))` and give each handler a `#[utoipa::path]`. A plain `.route(...)` leaves the route out of the spec. Per-route layers go through `routes!(handler).map(...)`, as in `auth/mod.rs`.
- The `path` in `#[utoipa::path]` is relative to the module's nest in `router.rs`.
- Every `#[utoipa::path]` sets an `operation_id` in snake_case, a verb and usually a noun, like `create_project`, `start_timer` or `login`. utoipa would default to the function name, which repeats across modules, and generated clients key on the id. Ids are part of the API contract, so renaming a handler must not change them.
- DTOs derive `ToSchema`, and newtypes declare their wire type, as `WeekStart` does.
- `Name` and `Description` fields trim surrounding whitespace, and their docs say so.
- `#[schema]` limits copy the `#[garde]` or newtype rules by hand, so keep them in sync. utoipa only takes a literal pattern, so every `Name` field repeats its `#[schema]`. Copy it from `CreateProjectRequest`.
- Authenticated routes declare `security(("bearer" = []))`.
- List every error status a handler can return, with `body = ProblemDetails` and `content_type = "application/problem+json"`. A description names the specific codes it covers, like ``"No timer is running (`no_timer_running`)"``. Rate-limited routes also document `Retry-After` on 429. Errors any route can return (413, 415, 503) are not listed.
- Each handler lists its own errors in its own words. Shared `IntoResponses` and `ToResponse` types were rejected because `routes!` doesn't collect the schemas they reference, which leaves `ProblemDetails` unregistered or `$ref`s dangling.

### Configuration

New settings go through `RawConfig` into `Config` in `config.rs`, get validation and are documented in `.env.sample`. Variables use the `ZZ_` prefix and `__` for nested settings. Config errors must never print a value.

### Authentication

- Argon2 always runs through `auth::password::Hasher`, which limits concurrent hashes and keeps them off the async runtime. Don't call `spawn_blocking` for Argon2 directly.
- Tokens and passwords never appear in logs, errors or responses. Only the SHA-256 of a token is stored. Login must not reveal whether an email exists.
- Register and email change return 409 for a taken email, which reveals that the address is registered. We accept this. The email change checks the current password first, so only someone who knows it gets the 409.
- API tokens are created only from a session and always expire, after 1 to 365 days. The `auth_tokens_api_expiry` CHECK is the last line of defence.
- `SessionUser` rejects API tokens with a 403 before the body is read, and `session_only_routes` in `tests/auth.rs` lists its routes. We rejected a `require_session()` call in each handler, which can be forgotten or run after the body is parsed. We also rejected a session-only `AuthUser`, which would have changed every data handler.
- `ZZ_REGISTRATION_OPEN=false` closes registration. The `RegistrationOpen` extractor answers 403 before the body is read, so a closed instance hashes no password and reveals no taken email. The route stays mounted and in the spec. We rejected a check at the top of the handler, which runs after the body is parsed. We rejected unmounting the route, because its 404 looks like a wrong URL. We also rejected opening registration while no user exists, because whoever reaches a fresh deploy first gets the account. The operator registers with registration open, then closes it.
- `/auth/password` and `/auth/email` share one rate limiter, so a stolen session gets one budget per IP for guessing the current password.
- Login, API token creation, password change and email change race on the user row. Keep the statement order, the `FOR SHARE` locks and the `password_hash` guards in `auth/repo.rs`, whose comments explain them.
- An email change takes effect right away and keeps the other tokens, because email is not a recovery channel yet. Revisit both once emails can be sent.
- A new password equal to the current one is accepted and revokes the other tokens like any change. We rejected a 422 for it, because then a 204 would no longer always mean that every other token is revoked.

### Data access

- Every query on user-owned data filters by `user_id`, and another user's resource is a 404. The composite foreign keys in the schema only catch what the code misses.
- Validate in the application, where the error messages can be useful. Keep the CHECK constraints in the migration in sync as the last line of defence. Use `invalid_on` only for rules that compare a new value with a stored one, like `time_entries_stopped_after_started`.
- Names typed by people use `Name<MAX>`, and entry descriptions use `time_entries::Description`. In a struct that derives `Validate`, mark such a field `#[garde(skip)]`. A new name column copies the CHECK constraints of `projects.name` in the migration.
- No release exists yet, so the schema lives in the initial migration and is edited in place. After an edit, reset the dev database as described under Commands. Once the first release is tagged, migrations are append-only and this rule changes.
- The `time_entry_tags` triggers bump `time_entries.updated_at` on every link insert or delete, so any change to an entry's API representation must change `updated_at`. An entry written in the same transaction keeps its value. Statements that lock several entries do it in id order. Deleting a tag locks the tag, then its entries, then deletes, because entry writes lock the entry before its links and the cascade would take the links first. Deleting a project locks the project, then its entries, because `ON DELETE SET NULL` would update them in scan order. Deleting a whole user (no route yet) must follow the same order.

### Time

- Store `timestamptz`.
- Don't mix the app clock (`Utc::now()`) and the database clock (`now()`) in one operation. If you must, say why in a comment.
- The timer uses the database's `now()`. Manual entries carry the client's times.
- Local days are computed in SQL with `AT TIME ZONE users.timezone`, so 23- and 25-hour days stay whole. An entry belongs to the day it started on. Reports must follow the same rules as the date filters in `time_entries::repo::list`.
- Timezones are validated against `pg_timezone_names`, the list `AT TIME ZONE` uses, with exact case. That rejects POSIX specs like `UTC+3`, abbreviations like `PST` and wrong case, so only canonical names are stored.

### Concurrency

- Check every write for races, such as two timer starts or two logins at once.
- Creating an entry with a project, or moving an entry to another project, locks that project with `SELECT ... FOR SHARE` before writing, so nobody can archive or delete it before the commit. New writes that set a project do the same through `lock_project` in `time_entries/repo.rs`.
- Writes that set tags lock them with `FOR SHARE` in id order through `lock_tags` in `time_entries/repo.rs` before they write the entry. A tag deleted in the meantime is a `tag_not_found`, not a foreign key error or a deadlock.
- The `one_running_timer_per_user` index settles concurrent timer starts. There is no read before the insert.

## Testing

### Setup

- Integration tests live in `tests/`, one file per area, with helpers in `tests/common/mod.rs`. Use `#[sqlx::test]`, which gives each test a fresh database with the migrations applied.
- Each request gets a new client IP, so the rate limiter never triggers in tests and no test covers 429.

### What to test

- Test through HTTP where you can. Use unit tests for pure logic such as tokens, newtypes and parsing.
- For each endpoint, cover the happy path, validation, auth failures, cross-user isolation, conflicts and not-found, boundary values, and the problem+json shape of each error.
- For SQL and time logic, also cover concurrency, DST changes, midnight crossings, case-insensitive uniqueness, and NUL or control characters.
- Test what this project decides. Behaviour that serde, axum, chrono, Postgres or the RNG already guarantee needs no test. A wrong JSON type or a duplicate key tests serde, and two different tokens test the RNG.
- Test each rule once, where it lives. `tests/auth.rs` covers auth failures on every route, and malformed JSON is tested once for `AppJson`. Endpoint tests keep what each request struct sets itself, such as `deny_unknown_fields` and required fields.

### How to write tests

- Name tests as sentences about behaviour, without a `test_` prefix, like `duplicate_email_is_a_conflict_even_with_different_case`.
- Check every error with `assert_problem`. Assert a `detail` only when the project writes the text, never a message from serde or Postgres.
- Race tests wait for the state they need, for example by polling `pg_locks`, and never sleep for a fixed time. A race test must fail when the lock or constraint it relies on is removed.
- Put the cases of one rule in a table loop, like `invalid_project_names_are_rejected_and_not_stored`, and merge tests with the same setup, like the cross-user tests of one resource.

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

Conventional Commits with a lowercase type, no scope, and a short imperative summary in lowercase with no trailing period. Types in use are `feat`, `fix`, `perf`, `refactor`, `test`, `build`, `ci` and `docs`.

```text
feat: add login and logout with token sessions
fix: add one body limit for every route
```
