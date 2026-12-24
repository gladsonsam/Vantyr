# Server tests

`cargo nextest run --workspace` ([cargo-nextest](https://nexte.st)) runs every test (the server and the shared `protocol/` crate), including the database-backed ones, so it needs a
PostgreSQL server. Point `DATABASE_URL` at a throwaway one:

```sh
docker run -d --name vantyr-test-pg -p 55432:5432 --tmpfs /var/lib/postgresql/data \
  -e POSTGRES_USER=vantyr -e POSTGRES_PASSWORD=vantyr -e POSTGRES_DB=vantyr \
  postgres:16-alpine
sqlx migrate run --source server/migrations \
  --database-url postgres://vantyr:vantyr@127.0.0.1:55432/template1   # optional, much faster
SQLX_OFFLINE=true DATABASE_URL=postgres://vantyr:vantyr@127.0.0.1:55432/vantyr \
  cargo nextest run --workspace --locked
```

The root `justfile` wraps this: `just db-up` starts the container above (printing the
`DATABASE_URL` to export) and `just server` runs the same fmt, clippy and test commands as CI.

`SQLX_OFFLINE=true` makes the `sqlx::query!` macros compile from the committed `server/.sqlx`
cache. Without it they describe their SQL against `DATABASE_URL`, which then has to be migrated.
Changing a query means regenerating that cache; see [database.md](database.md).

Without `DATABASE_URL` the in-memory tests still pass, and each database test fails with
`DATABASE_URL must be set`. CI runs the same command against a `postgres:16-alpine` service
(`.github/workflows/full-validation.yml`, which every release also runs).

PostgreSQL makes each new database by copying `template1`. Migrating `template1` once means every
test starts with the finished schema instead of replaying over a hundred migrations. Migrations
added later are applied on top; after editing an existing one, start a new container.

Plain `cargo test` works too, but now and then a database test times out: sqlx gives all tests of
one process 20 connections together, and a test that opens many at once can starve the others.
nextest gives every test its own process. A "one connection too many" failure on a development
machine can also be a tool that probes every open local port.

## What to test

A test should fail when a user would notice the bug, and keep passing through a refactor. Test one
behaviour in depth at the level that owns it, plus one check that the route is wired to it, rather
than the same rule again for the DTO, the service, the storage and the HTTP route. Put near-identical
cases in one table; each `#[sqlx::test]` costs a database. Don't test constants, derives, exact
wording or a library. Every distinct refusal in sign-in, permissions, household separation, keys and
retention does need its own case.

Integration tests of a crate live in one binary (`tests/it/main.rs`), because every file directly in
`tests/` is linked separately. They run in parallel, so no fixed ports or shared paths.

## How database tests work

Database tests use `#[sqlx::test]`. For each test, sqlx creates a fresh database on the
`DATABASE_URL` server, applies every migration in `server/migrations`, passes the test a `PgPool`,
and drops the database when the test passes. A failed test keeps its database for inspection;
sqlx drops it on the next run. sqlx also keeps a small `_sqlx_test` schema in the `DATABASE_URL`
database to track these databases, so the role needs `CREATEDB`. Don't point `DATABASE_URL` at a
database you care about. sqlx also reads it from a `.env` file.

- Use the real schema. Insert the rows a test needs, including `agents` rows for any device ids
  it stores data for (`test_support::insert_agent`).
- Tests that build their own relations or upgrade from an older schema (storage accounting,
  cross-session retention locking, the Recall fixture, migration tests) use
  `#[sqlx::test(migrations = false)]` and start with `test_support::empty_database(&pool)` or
  `test_support::migrate_before(&pool, version)`, because `template1` may already be migrated.
- To control the pool (one connection, session settings), take `PgPoolOptions` and
  `PgConnectOptions` instead of `PgPool` and close the pool before returning.
- Cross-session tests open separate single-connection pools on the same test database.

## Shared fixtures

`server/src/test_support/` (compiled only under `cfg(test)`):

- `test_support::state(pool)` returns an `AppState` with one enrolled device named `device`.
  `app_state(pool)` returns one without the device. `admin()` returns a dashboard admin.
- `test_support::control` sets up an offline `AppState`, a simulated agent connection
  (`connect`), module reports and tagged frames for control, viewer and ingest tests.
- `test_support::recall` builds a connected device with Recall context grants and frame headers.
