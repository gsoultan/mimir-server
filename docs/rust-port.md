# Moving mimir-server to Rust

mimir-server is being ported from Go to Rust in stages. The Rust code lives in
[`rust/`](../rust), beside the Go code, and the Go server keeps running until
the Rust server covers each part. No Go code is removed before its Rust
replacement is in and tested.

## The stack

| Need | Go today | Rust |
| --- | --- | --- |
| Runtime | goroutines | [kinetio](https://github.com/gsoultan/kinetio), thread-per-core |
| HTTP, gRPC, gRPC-Web, Connect | net/http, connect-go | [kinetio-http](https://github.com/gsoultan/kinetio-http) |
| API types and service traits | buf + protoc-gen-go | `kinetio-http-build`, from the same `proto/` files |
| Records and migrations | [storm](https://github.com/gsoultan/storm) on caduceus | [stormbreaker](https://github.com/gsoultan/stormbreaker) on [dbio](https://github.com/gsoultan/dbio) |
| Models and training | mimir | mimir's Rust code (ferrostat), per the ferrostat switch plan |
| Web app | TypeScript in `web/` | unchanged: the Rust server serves the same build and API |

All database access goes through stormbreaker. No hand-written SQL and no
hand-rolled migrations.

A kinetio connection belongs to the core that opened it, so each core keeps
its own database pool, and handlers and state need not be `Send`.

## Who owns the schema

The Go server owns the database schema until the store has moved. Until then
the Rust models in `rust/crates/mimir-store` mirror `internal/store/tables`
column for column, and the Rust server only checks that they match:

- `mimir_store::schema_plan` diffs the models against the live database with
  `stormbreaker::migrate::plan`, considering only the tables it knows.
- The `models_match_the_go_schema` test runs it against a database built from
  `internal/store/migrations` (CI's `rust` job) and fails on any difference.
- On start, the Rust server logs whether the database matches.

When a Go table changes, its Rust model changes in the same pull request, or
the `rust` CI job fails. Once every table and every write has moved, the Rust
server takes over with `stormbreaker::migrate::auto` and the Go migrations
stop.

## Stages

Each stage is its own pull request, with tests, and leaves both servers
working.

1. **Foundation** (done). The `rust/` workspace; settings from flags and
   environment with the Go names and defaults; `/healthz`, `/readyz` and
   `grpc.health.v1` (gRPC, gRPC-Web and Connect) answered as the Go server
   answers them; the whole API generated from `proto/mimir/v1` (`mimir-api`);
   the first store models (`teams`, `users`) with the schema check.
2. **Store.** Every table as a stormbreaker model (`mimir-store`, all 40),
   matched by the schema check, with tests that each model reads its table
   and that rows go in and come back. The store's reads and writes
   (`internal/store`) move with the services that use them, in stages 4 to 8,
   as async functions on stormbreaker's kinetio API, each tested against the
   Go server's behaviour.
3. **Side by side.** The Rust server in front, passing every call it does not
   serve yet to the Go server, so each service can move on its own and be
   switched back. Serves `web/dist` the way the Go server does.
4. **Accounts.** Sign-in and sessions, users, teams, API keys, the audit log,
   settings and secrets (`AuthService`, `UserService`, `ApiKeyService`,
   `TeamService`, `AuditService`, `SettingsService`).
5. **Data.** Datasets, saved connections (external databases through dbio's
   drivers), templates, webhooks, documents and media.
6. **Models and predictions.** `ModelService` and `PredictService`, on mimir's
   Rust engine. Waits on the ferrostat switch reaching the model types
   mimir-server serves.
7. **Training and workers.** Training jobs, the worker link and cluster,
   benchmarks, cloud GPUs.
8. **The rest, then the switch.** Visit forecasts, MCP, the OpenAI-compatible
   API, SSO, backup, updates. Then the Rust server owns the schema, becomes
   the released binary, and the Go code is removed.

## Working on it

    cd rust
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    MIMIR_TEST_DATABASE_URL=postgres://user:pass@localhost:5432/mimir cargo test

The schema test needs a database the Go server (or its migrations in
`internal/store/migrations`) has set up; without `MIMIR_TEST_DATABASE_URL` it
skips. Run the server with:

    cargo run --bin mimir-server-rs -- --addr :8081 --database-url postgres://...

### Known gaps upstream

- stormbreaker names a column-level `unique` `<table>_<column>_key`, where
  storm names it `uq_<table>_<column>`, and compares check expressions as
  written. The Rust models spell both the way PostgreSQL reports them.
- `rust/Cargo.toml` takes stormbreaker from the commit of
  gsoultan/stormbreaker#13 (composite keys, index options, generated columns,
  `tsvector`), which the `answer_days`, `passages` and other tables need;
  it moves to stormbreaker's main once that merges.
