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
| Service layers (transport, endpoint, service, usecase, repository) | hand-written in `internal/api` | [beerus](https://github.com/gsoultan/beerus) (kakarot for Rust), from stage 4; its repositories use stormbreaker, not its own PostgreSQL client |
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
2. **Store** (done). Every table as a stormbreaker model (`mimir-store`, all 40),
   matched by the schema check, with tests that each model reads its table
   and that rows go in and come back. The store's reads and writes
   (`internal/store`) move with the services that use them, in stages 4 to 8,
   as async functions on stormbreaker's kinetio API, each tested against the
   Go server's behaviour.
3. **Side by side** (done). The Rust server in front, passing every call it
   does not serve yet to the Go server (`--upstream`), so each service can
   move on its own and be switched back. It serves `web/dist` the way the Go
   server does. See "Running side by side" below.
4. **Accounts** (in progress). Sign-in and sessions, users, teams, API
   keys, the audit log, settings and secrets (`AuthService`, `UserService`,
   `ApiKeyService`, `TeamService`, `AuditService`, `SettingsService`). It
   moves a method at a time; see "Accounts" below. Served here so far: the
   caller check every call goes through; `WhoAmI`, `ListSessions`,
   `ListUsers`, `ListApiKeys`, `ListTeams` and `ListAuditEvents`; and
   `SignIn`, `SignOut`, `ChangePassword`, `RevokeSessions`, the two-step
   calls (`StartTwoFactor`, `EnableTwoFactor`, `VerifySecondFactor`,
   `DisableTwoFactor`), `CreateApiKey`, `RevokeApiKey`, `CreateUser`,
   `UpdateUser`, `DeleteUser`, `CreateTeam`, `UpdateTeam`, `DeleteTeam` and,
   of `SettingsService`, the two-step policy (`UpdateSecurity`).
5. **Data** (in progress). Datasets, saved connections (external databases
   through dbio's drivers), templates, webhooks, documents and media.
   Served here so far: every `WebhookService` call (see "Webhooks" below),
   and of `TemplateService` the catalog and the templates teams make
   (`ListTemplates`, `CreateTemplate`, `UpdateTemplate`, `DeleteTemplate`;
   see "Templates" below), and of `ConnectionService` listing, viewing, making,
   changing and deleting saved connections, reading connection strings,
   trying a PostgreSQL or MySQL connection, listing its tables, and
   building, checking and previewing queries on it (see "Saved
   connections" below), and of `DatasetService` listing datasets and
   viewing one (`ListDatasets`, `GetDataset`; see "Datasets" below).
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

    cargo run --bin mimir-server-rs -- --addr :8080 --database-url postgres://... \
        --upstream http://127.0.0.1:8081

### Running side by side

The Rust server takes the public address and the Go server listens where
only it can reach, trusting it as a proxy:

    mimir-server -addr 127.0.0.1:8081 -trusted-proxies 127.0.0.1
    mimir-server-rs --addr :8080 --upstream http://127.0.0.1:8081 \
        --database-url postgres://... --web-dir web/dist

The container image holds both (`/usr/local/bin/mimir-server-rs`, with
the web app in `/usr/share/mimir/web`), on distroless's cc image since
the Rust server links glibc for its TLS library. In the Helm chart,
`console.rust.enabled` runs it in the console pod in front of the Go
server, which moves to port 8081 and trusts 127.0.0.1 and ::1 only; off
by default, and turning it off goes back to the Go server alone. The
Dockerfile's header shows the same with `docker run`.

`rust/crates/mimir-server/src/front.rs` decides who answers: the health
checks, the web app and the API methods ported so far here, everything else
the Go server (`/mimir.v1.*`,
`/grpc.*`, `/api/*`, `/v1/*`, `/auth/sso/*`, `/mcp`, `/metrics`). A ported
service moves out of that list. The Go server gets each call over HTTP/2
without TLS, streamed both ways with its trailers, so gRPC, gRPC-Web,
Connect, uploads and the worker link pass through. It sees the host the
client asked for, and the client's address as it would have seen it:
`--trusted-proxies` on the Rust server says whose X-Forwarded-For and
X-Forwarded-Proto to pass on, and a client on the same machine is passed on
as one. `/readyz` also waits for the Go server.

This was checked against the Go server itself: first-run setup and sign-in
(cookies), the sessions list (client addresses, with and without a trusted
proxy), the same answers over gRPC, gRPC-Web and Connect, a 60 MB upload
over HTTP/1.1 and HTTP/2, a cross-site request refused, and a worker
linking through it and showing online. `tests/front.rs` covers the same
against a stand-in, without Go.

Where it differs from the Go server for now:

- An answer the Go server cuts off part way ends cleanly over HTTP/1.1
  (kinetio-http's streamed responses have no way to abort yet); over HTTP/2
  the missing trailers still show it.
- The web app's files are served whole: no byte ranges, and a directory
  path gets the app's index rather than a listing.
- HSTS goes out on answers from here only when a trusted proxy says the
  request came over HTTPS; the Rust server does not serve TLS yet.

### Accounts

The account calls are built on beerus (crate `kakarot`):
`rust/crates/mimir-server/src/accounts/store.rs` is the repository, on
stormbreaker's async API; `accounts/service.rs` holds the endpoints and binds
them with `kakarot::grpcx`, which answers gRPC, gRPC-Web and Connect from the
types `mimir-api` generates; `auth.rs` is internal/auth: the permissions each
role has, and the guard that signs in every call by session cookie or API key
and checks it may be made. Sessions and keys are read from the tables the Go
server writes, so a sign-in on either server counts on both. Each method
served here is listed with `Front::serving`; the service's other methods
still go to the Go server.

Those six calls were checked against the Go server: the same bytes over
Connect (binary and JSON) and gRPC, for an owner, a viewer and an API key,
with no cookie, a stale one, and one from another browser (which ends the
session, as in Go). `tests/accounts.rs` covers them, the two-step policy and
the audit log's pages on a database built by the Go migrations.

The writes were checked the same way, one account on each server, call for
call: sign-in (wrong password, the cookie it sets, a pending one with
two-step on), sign-out (both cookies cleared), password change, two-step set
up, confirmed, used with a code and a recovery code and turned off, API keys
made and revoked, sessions ended, and the sign-in limit. Answers and cookies
match apart from the error detail below. A session made by one server works
on the other, and an authenticator key one seals the other opens.
`tests/accounts.rs` covers these too.

`UpdateUser` and the team writes were checked the same way (36 calls:
names taken, blank and too long, who may change whom, demoting or
disabling oneself, the last owner, moves between teams, two-step reset,
a new password, a team still in use) with the same answers and the same
audit events. So was `UpdateSecurity`.

`CreateUser` and `DeleteUser` moved with webhooks (stage 5), since both
send one; see "Webhooks". Checked the same way: addresses Go's
`mail.ParseAddress` refuses or rewrites, short passwords, roles above the
caller's, a taken address, who may delete whom, oneself and the last owner.

What stays with the Go server, and why:

- First-run setup (`GetSetupState`, `CheckDatabase`, `Setup`) writes the
  Go server's configuration file and brings its database up while it
  runs; it moves with the switch in stage 8.
  (A server that has its database now has these answered here; see
  "Settings, sign-in and setup".)
- The rest of `SettingsService`: the Go server keeps the training setting
  in memory (`UpdateTraining`, and `GetSettings`, which reports it), sends
  alerts, installs updates and counts usage. Each moves with what it
  configures: training in stage 7, alerts, limits, usage and updates in
  stage 8. The two-step policy is only read from the database, so it
  moved now. (Alerts, retention and the company's days off have moved
  since; see "Settings, sign-in and setup".)

What the writes need to know:

- `secret.rs` opens and seals authenticator keys as the Go server does
  (AES-256-GCM, `enc:v1:`), with the same key: `$MIMIR_SECRET_KEY`, else
  `--secret-key-file` (`$MIMIR_SECRET_KEY_FILE`), else `<data>/secret.key`
  (`--data`, default `./data`, as Go's `-data`). The Rust server never makes
  the key; the Go server does on its first start. Without one, the two-step calls
  fail with an internal error and the log says the key is missing.
- `password.rs` hashes with argon2id at the Go server's settings, so each
  checks the other's hashes. Hashing runs off the core, a few at a time.
- The sign-in limits (`limiter.rs`) count per process, as Go's do per
  process: during the move a client trying both servers gets each server's
  budget.
- The Go server keeps an API key it has checked for 2 seconds, so a key
  revoked here still works there for up to 2 seconds.
- Which permission each call needs is the Go server's table
  (`auth.Required`), copied whole into `auth.rs`; a test reads the Go file
  and fails when the two differ.

Where they differ from the Go server for now:

- An error carries a `google.rpc.ErrorInfo` detail (beerus adds one) besides
  the same code and message. Connect and gRPC clients, the web app among
  them, show the message as before.
- Answers have no `X-Request-Id` header.
- The audit log's own database comes from `--log-database-url` (or
  `$MIMIR_LOG_DATABASE_URL`) only, not from the Go server's configuration
  file.

### Webhooks

All of `WebhookService` is served here: the webhooks themselves, their
deliveries, a test event and sending one again. `CreateUser` and
`DeleteUser` queue `user.created` and `user.deleted` here too.

- Deliveries go through the database, as in Go: a call adds a pending row
  to `deliveries`, and the Go server's dispatcher sends it, signs it and
  retries it. Only one dispatcher runs, so nothing is sent twice; it moves
  to Rust with the switch in stage 8.
- The Go server's dispatcher looks for due deliveries every 5 seconds, and
  starts at once only for what it queued itself. So an event queued here
  goes out within 5 seconds rather than straight away.
- Payloads are written byte for byte as Go's `encoding/json` writes them
  (keys sorted, `<`, `>` and `&` escaped), so a receiver can't tell which
  server queued an event.
- Secrets are sealed with the same key and context as in Go
  (`webhooks.secret:<id>`), so the Go dispatcher signs with them.
- Addresses are checked as Go checks them. `--allow-private-webhooks` (as
  Go's `-allow-private-webhooks`) lets them point inside the network, for
  testing.

Checked against the Go server call for call (45 calls), with Go's
dispatcher delivering what each server queued: the same answers, and the
same payloads at the receiver.

### Templates

The catalog is the Go server's own `internal/templates/catalog.json`, built
into the Rust server from its place in the Go tree, so both list the same
templates in the same order; it moves into `rust/` when the Go code goes.
A team's templates are kept in `user_templates` as the Go server keeps
them.

Two calls stay with the Go server for now: `GetTemplateExample` makes
example data with the Go server's generators, and `DraftTemplate` reads a
trained model, which moves in stage 6. (Both have moved since:
`DraftTemplate` reads only the model's row, see "Settings, sign-in and
setup"; `GetTemplateExample` is under "Template examples".)

Checked against the Go server, 29 calls on each: the list, each refusal
and its message, a name already taken, a private template, and a
template made here then opened by the Go server (`GetTemplateExample`).
All 29 answers matched. Deleting one of the catalog's templates is refused
on both, with the same message.

### Saved connections

`ListConnections`, `GetConnection` and `DeleteConnection` are served here.
Secrets are opened with the Go server's key and context
(`connections.secret:<id>`) and never leave the server: the API says only
whether there is one. A connection still read by a dataset, scoring,
visit plan, visit forecast or solution can't be deleted, as in Go.

`CreateConnection`, `UpdateConnection` and `ParseConnectionString` are
served here too. The fields are checked and filled in as Go's
`internal/conns` does (`Clean`, `Parse`), with the same refusals, and the
DSN a connection makes (`Source`) is written byte for byte as Go writes it:
changing a connection seals the new DSN into every dataset, scoring, visit
plan, visit forecast and solution that reads through it, in one
transaction, as Go does. To read addresses and connection strings as Go
does, `src/gourl.rs` follows Go's `net/url` and `net.SplitHostPort`, and
`connections/conns.rs` follows go-sql-driver/mysql's `ParseDSN` and
`FormatDSN`. `testdata/conns.json` holds the Go code's own answers to 100
cases of `Parse`, `Clean` and `Source`, and a test checks each. A
connection may not point at the server's own database (read as caduceus
reads a connection string) or into its data directory (`--data`).

`TestConnection` and `ListTables` are served here for PostgreSQL and MySQL
databases, which are opened through dbio's drivers (`dbio-postgres`,
`dbio-mysql`) on kinetio, read-only, with Go's 30-second connect and
5-minute I/O bounds. `connections/source.rs` runs Go's four catalog queries
(`internal/dbsource/inspect.go`) word for word in one read-only transaction
and builds the tables the same way: names, kinds, keys, indexes,
references, estimated rows, sorted by name. A test of the saved connection
records its result as Go's `SetConnectionCheck` does; a test of other
settings doesn't. These are the team's own databases, so their catalog
queries are the feature itself, as in Go; the server's own records still
go only through stormbreaker.

The server's own database is refused twice, as in Go: by the connection
string before connecting, and by where the connection really landed
(`own::OwnDatabase`, Go's `RefuseOwnDatabase`). dbio has no dial hook, so
the second check asks the server it reached for its database, address and
port (`current_database()`, `inet_server_addr()`, `inet_server_port()`)
before anything is read, and judges them as Go judges the address dialled:
another name, address or socket of this machine is still this machine.

The rest is passed to the Go server, request by request: SQLite files,
databases read through workers, storage and web API tests, and a
connection string dbio's drivers don't read (a libpq keyword it doesn't
know, a MySQL network other than tcp or unix). `Front::partly` marks such
a method: the front reads the request whole, lets the Rust handler try it
and relays its answer as it comes, unless the handler answered with
`front::pass_to_go`, whose header sends the same request to the Go server
instead.

`BuildQuery` is served here: `connections/build.rs` ports `dbsource.Build`,
and `testdata/build.json` holds the Go code's own queries for 33 specs in
each of the four dialects, which a test checks one by one. `PreviewQuery`
is served for PostgreSQL and MySQL (`connections/fetch.rs`): the same
checks on the query, the first 20 rows in one read-only transaction, then
`SELECT COUNT(*)` when there may be more, with Go's 30- and 15-second
bounds. Values are written as Go writes them: caduceus's natural types for
PostgreSQL (booleans as 1 and 0, times in RFC 3339 in the server's zone,
floats in Go's shortest form) and go-sql-driver's for MySQL. Two cases are
passed to Go rather than imitated: a PostgreSQL array, which Go writes as
a Go slice, and a MySQL connection with `parseTime` whose rows carry a
date or time.

`CheckQuery` is served for PostgreSQL and MySQL too
(`connections/check.rs`): Go's `Explain` and `Advise`, with the same
patterns (Go's RE2 expressions, through the `regex` crate) and the same
words. The database's own `EXPLAIN (FORMAT JSON)` or `EXPLAIN FORMAT=JSON`
runs in a read-only transaction as a preview does, is read into steps,
filled in from the catalog, and turned into tips: indexes for whole-table
reads, sorts and links, naming columns instead of `*`, a sample of many
rows, rows with no answer, and recent rows for keep learning. Side by side
with the Go server on 150,000-row tables in PostgreSQL and MariaDB, 32
checks gave the same plans and tips. With this, every `ConnectionService`
method is served here, and only SQLite files and worker-read databases
are still passed to Go.

A failure reads in dbio's words rather than caduceus's or
go-sql-driver's: "Couldn't connect: i/o: Connection refused (os error
111)." where Go says "Couldn't connect: caduceus/wire: connecting to
host=... : dial tcp ...: connect: connection refused.", and MySQL's
"ERROR 1045" where Go has "Error 1045". The outcome and the server's own
message are the same. dbio doesn't connect to an IPv4-mapped IPv6 address
(`[::ffff:127.0.0.1]`), which Go does.

Checked against the Go server: 11 calls on connections Go made, then 30
calls making, changing and parsing connections (each kind, the refusals,
a taken name, the server's own database and data directory): the same
answers on both, apart from the ErrorInfo detail. A connection the Rust
server made opens and tests on the Go server. Then 55 calls listing tables
and testing connections on PostgreSQL 16 and MariaDB 10.11 (two users,
views, a materialized view, another schema, keyword and odd raw strings,
a refused port, a missing database, TLS asked of a server without it, bad
passwords, the recorded check, unsaved and changed settings, SQLite and a
web API passed on): every success and every message of the server's own is
the same byte for byte; the 21 that differ are the driver failures above.

### Datasets

`ListDatasets`, `GetDataset`, `ListDatasetRows`, `DeleteDataset` and
`DeleteDatasets` are served here (`datasets/`). The rows
are read through stormbreaker as internal/store reads them, and what reads
each dataset (training runs and their models, solutions, scorings, visit
plans, order forecasts, benchmarks) as Go's `DatasetUses` gathers it:
a version shows as the dataset it is a version of, origins come from the
same rules, and a dataset in storage shows its bucket and path, never its
keys. `GetDataset` gives a table's first five rows, read with a port of
Go's encoding/csv (`csv.rs`) as `training.Sample` reads them.

Which model types can learn from each dataset is Go's
`training.Architectures`, ported in `datasets/archs.rs`. What it needs of
each built-in model type is in `datasets/architectures.json`, written by
the Go code from `arch.All()`; write it again when a built-in type is
added or changed. Model types people describe come from the
`architectures` table. Numbers are read as Go's `schema.ParseNumber` and
`plain.Number` read them (`plain.rs`), Go's hexadecimal floats included.
`testdata/datasets.json` holds the Go code's own answers for 754 datasets
and 60 number cells, which tests check one by one. Side by side with the
Go server, listing and viewing uploads, a text dataset, rows from a
PostgreSQL query, a training run's uses and a described model type gave
the same answers.

A photo table is still viewed by the Go server, through `Front::partly`
(its rows are inside its ZIP), and its rows are paged there too. The
examples of a history, a dataset an order forecast made and rows picked by
a data finding are served here now (see "Datasets: the rest" below).

`ListDatasetRows` pages a table's rows as `training.Page` does, skipping
a broken record, and gives a text dataset's first 20,000 bytes cut back to
whole characters. Deleting goes as Go's `deleteDataset` goes: a dataset's
versions first, then the dataset, with their training runs in one
transaction when asked (refused while a run waits or runs, or an order
forecast's latest teaching started one), then its files and the runs'
checkpoint folders, and a `dataset.delete` event in the audit log.
`DeleteDatasets` deletes each on its own and says which stayed and why.
Side by side with the Go server, 18 calls paging tables and texts and
deleting datasets with and without their runs gave the same answers.
Every other `DatasetService` call is passed to the Go server.

### Settings, sign-in and setup

`settings/` serves the settings the Go server reads from the database each
time it needs them, and leaves to it those it keeps in memory.

Served here:

- `SettingsService`: `UpdateAlerts`, `UpdateRetention`,
  `GetCompanyDaysOff`, `UpdateCompanyDaysOff` (and `UpdateSecurity`, under
  Accounts). The Go notifier reads the alert settings again for each alert
  and its janitor reads the retention on each run, so a change made here
  takes effect there as one made there does.
- `SignInService`: `ListSignInOptions`, `ListSignInProviders`,
  `SaveSignInProvider`, `DeleteSignInProvider`. The sign-in redirects
  (`/auth/sso/`) stay with the Go server.
- `AuthService`: `GetSetupState`, `CheckDatabase`, `Setup`, for a server
  that has its database: the setup state, and the refusals once it is set
  up.
- `TemplateService/DraftTemplate` (`templates/draft.rs`): it reads the
  model's row, its run and its dataset, never the weights.

Settings are kept as Go keeps them: the same JSON byte for byte (field
order, `omitempty`, `<`, `>` and `&` escaped), and the keys starting with
`alerts.`, `cloud.` and `signin.` sealed with the server's key under
`settings.value:<key>` (`settings/store.rs`, `settings/gojson.rs`). A
change that reads a setting and writes it back (alerts, sign-in providers)
holds the row with `SELECT ... FOR UPDATE` in a transaction, where Go
holds a mutex; while both servers serve these calls, one change on each
at the same moment can still lose one of the two.

The company's days off are read with ports of Go's `encoding/csv` reader
and writer, `time.Parse`, internal/plain, internal/schema's date checks,
internal/tidy and forecast's `ReadDaysOff` (`csv.rs`, `datasets/gotime.rs`,
`datasets/tidy.rs`, shared with datasets, and `settings/daysoff.rs`). Checked against the Go code itself on 1,261 cases
(101 number cells and 66 date cells, each in five styles; 213 CSV reads with
three separators, 71 whole lists through tidy and `ReadDaysOff`): all the
same. A query is run through the saved connections' fetch (`connections/`)
with Go's limit of 5,000 rows and its 5-minute timeout.

Passed to the Go server through `Front::partly`:

- `UpdateAlerts` with a to address that has a name, quotes or comments,
  which Go's `mail.ParseAddress` reads.
- `SaveSignInProvider` for a Google or OpenID Connect provider turned on:
  the Go server fetches the issuer's discovery document and keeps it for
  the redirects.
- `UpdateCompanyDaysOff` with a file that isn't UTF-8, and both days-off
  calls for a query through a connection the fetch here doesn't read
  (SQLite, a worker).
- `GetSetupState`, `CheckDatabase` and `Setup` on a server without a
  database, and `Setup` that would make the first owner: the setup token
  lives in the Go server's memory.

What stays with the Go server, and why:

- `GetSettings` and `UpdateTraining`: the training setting is atomics in
  the Go server (`trainHere`, `groupWorkers`, `stopOnBadData`) that its
  trainer reads, and `UpdateTraining` wakes the trainer.
- `SendTestAlert`: it sends through the Go server's notifier, the sender
  real alerts use.
- `UpdateLimits` and `GetUsage`: the meter keeps the limits and the counts
  not yet written in memory.
- `GetAbout`, `GetUpdates`, `CheckForUpdates`, `InstallUpdate`,
  `UpdateAutoUpdates`: the build, start time and worker pools of the
  running process, and the updater, which keeps its state in memory.
- `GetDatabaseInfo`: it asks PostgreSQL for the database's size
  (`pg_database_size`), which stormbreaker's query builder can't say; see
  "Known gaps upstream".
- `TemplateService/GetTemplateExample` was listed here; it is served now,
  see "Template examples".

Side by side with the Go server (one team on each, the settings rows
cleared between the runs): 194 calls on settings, sign-in, days off
(uploads and PostgreSQL queries) and setup, then what the Go server reads
back (`GetSettings`), the audit events and the rows stored; and 14
`DraftTemplate` calls on models the Go server trained. Every answer reads
the same; three error messages differ in their bytes only, as below.
`tests/settings.rs` and `tests/draft_template.rs` cover them.

Where they differ from the Go server: an error message with `<`, `>` or
`&` (a quoted email address or domain, a model id) comes as those
characters, where Go's `encoding/json` writes `\u003c`, `\u003e` and
`\u0026`. The message is the same once read; kinetio-http writes the
Connect error body.

### Documents

`documents/` serves the `DocumentService` calls that are the server's own
records and files, as internal/api's documents.go and collection_media.go
answer them: `ListCollections`, `GetCollection`, `CreateCollection`,
`UpdateCollection`, `GetDocument` (with its passages), `GetDocumentFile`
and `GetThumbnails`. Rows are read and written through stormbreaker as
internal/store's documents.go does; files are read from the Go server's
data folder (`<data>/documents/<collection>/<document>`, a photo's
thumbnail beside it as `<document>.jpg`).

- A collection's models are checked as Go checks them (`get`,
  `searchModel`, `LanguageModel`, `checkMedia`): by id or by the name apps
  send (Go's `APIName`), in the caller's team and access, and of the right
  type, built in (`datasets/architectures.json`) or described (the
  `architectures` table, which the Go server holds in memory and reloads
  on each change).
- A file's media type is Go's `contentType`, then `mime.TypeByExtension`:
  Go's built-in table, then the machine's freedesktop globs2 (or else
  mime.types), read the way Go reads them (`documents/mime.rs`), so a
  .tsv, .log or .yaml file gets the same type from both.
- The Go server runs language, speech and photo models only as
  `-role standalone`; otherwise it refuses a collection's models. The Rust
  server's `--role` (default `standalone`) says which, and with another
  role `CreateCollection` and `UpdateCollection` go to the Go server
  (`Front::partly`).

What stays with the Go server, and why:

- `AddDocument`: it wakes the Go server's document reader, which
  otherwise looks at its queue every 30 seconds; added here, a document
  would wait up to that long.
- `DeleteDocument` and `DeleteCollection`: the Go server keeps the
  passages of the last four collections searched in memory and drops a
  collection's when one of these runs; deleted here, its searches would
  still find a deleted document's passages.
- `Search`, `Ask` and `SortPhotos`, and all of `MediaService`
  (`Transcribe`, `MatchPhotos`): they embed, re-rank, write, listen and
  look with the Go engine's models, and search the passages it holds in
  memory.

Checked against the Go server (one team on each, models written as rows,
documents added and read by the Go server): 114 calls making, listing,
viewing and changing collections (each refusal, models by id and by name,
two models with one name, another team's, a deleted language model, a
viewer who may use only some models), and viewing documents, passages,
files (text, Markdown, TSV, log, YAML, HTML, WAV, PNG, a file gone) and
thumbnails. Every answer reads the same and the audit events match; one
message differs in its bytes only (a quoted `<` in a model id, as under
"Settings, sign-in and setup"). The Go server trusts a model's row for 2
seconds (`modelCacheTTL`), so for that long after a model is deleted it
still takes it where this server refuses it. `tests/documents.rs` covers
these calls.

### Template examples

`TemplateService/GetTemplateExample` hands out a catalog template's
made-up example data (`templates/example.rs`), the same bytes as the Go
server's `templates.Example`: a CSV for the 85 table and text templates,
a ZIP of JPEG photo folders for the 12 photo templates, and a ZIP of a
data.csv and the photos it names for the 3 photos-with-details
templates. All 100 are made here. Its refusals are
Go's: no template, a team's own template ("Templates your team makes
don't come with example data."), and any other id, including another
team's template, named as Go's `%q` names it.

The data is drawn as internal/templates/example.go draws it, value for
value in the same order: Go's math/rand/v2 PCG seeded with the FNV-1a hash
of the template id (`gorand.rs`, which now also has `ExpFloat64` with Go's
tables and `Perm`), worked through Go's own math as amd64 runs it
(`gomath.rs`: the assembly `math.Exp`, on its FMA path when the processor
has AVX and FMA as Go picks it, and on the other path otherwise;
`math.Pow`, `math.Erf` and `math.Tanh` on top of it, and `math.Log`).
`NormFloat64` now takes Go's `math.Exp` too, where it took Rust's.
`gorand.rs` and `gomath.rs` moved up from `visits/` for this;
`visits::gorand` and `visits::gomath` still name them. Numbers are
written with two decimals or none, as `strconv.FormatFloat` writes them
(Rust's fixed formatting rounds the exact value, ties to even, as Go's
does), and one of Go's quirks is kept: two of each three order-message
lines name only the order, so Go's `Sprintf` adds
`%!(EXTRA string=<date>)` after them, and so does this server. The photos
are drawn pixel by pixel as Go draws them and written with a port of Go's
image/jpeg encoder (`templates/jpeg.rs`: baseline 4:2:0, Go's integer
DCT, quality 85) into a ZIP written as Go's archive/zip writes one
(`templates/zip.rs`: data descriptors, no times; photos stored, data.csv
deflated). The deflating is a port of Go 1.27's compress/flate at level
5, the level archive/zip uses (`templates/flate.rs`): the level-5 matcher
with its two hash tables, the tokens and their size estimate, Huffman
codes built and length-limited as Go builds them, and Go's choice per
block between stored, fixed, a new dynamic table or the last one reused.
`testdata/flate.json`, from another temporary Go test, holds Go's own
output for 42 inputs (catalog CSVs cut at block edges, random bytes,
skewed and repeating input, up to 400,000 bytes); the test checks them
all.

`testdata/template_examples.json`, written by a temporary Go test (since
deleted), holds Go 1.27's own output for every catalog template (its
name, type, length and SHA-256), for three more seeds, and on both
`math.Exp` paths (`GODEBUG=cpu.fma=off`), and the hashes of 200,000
values each of Exp, Erf, Tanh, Pow and Log and a million normal and
exponential draws; the tests check every one.

Made by the Go server, through `Front::partly`, only when this server is
built for anything but amd64 (`x86_64`): every example then, since Go
works some of its math out another way there.
If the Go server runs with `GODEBUG=cpu.fma=off` on a processor with FMA,
its numbers can differ in the last place from this server's; none of the
catalog's examples changes between the two paths today.

Side by side with the Go server: 111 calls, the example of each of the
100 templates, by an owner, an admin and a viewer, and each refusal
(no id, an unknown id, one needing quotes, an unknown UUID, the team's
own template, another team's, signed out). All 111 answers are the same,
byte for byte (leaving out the ErrorInfo detail this server's errors
carry). `tests/template_example.rs` covers them.

### Benchmarks and scorings

`ListBenchmarks`, `GetBenchmark`, `CreateBenchmark` and `DeleteBenchmark`
are served here (`benchmarks/`). A benchmark is made from a table dataset
as Go makes it: the rows kept aside are picked by a port of
`training.Freeze` (`benchmarks/freeze.rs`), which draws with Go's
`math/rand/v2` PCG and `Perm`, seeded by FNV-64a of the dataset's id and
the name, and writes them as Go's `csv.Writer` does, so the same dataset
and name keep the same rows on either server; tests check it against
Go's own draws. The file is written as `writeFileAtomic` writes it, and a
`benchmark.created` event says how many rows. Reports read from the
database go out as Go's `reportProto` and `fillBases` give them
(`benchmarks/report.rs`); serde_json reads numbers with `float_roundtrip`
so a stored score keeps its last digit, as Go's encoding/json keeps it.
`GetBenchmark` lists the team's models that could take the test, as
Go's `fits` decides. `ScoreModels` stays with the Go server: it runs
models on the rows in Go's ML engine. A benchmark made from uploaded rows
is made here too (see "Checking solutions" below).

`ListScorings`, `GetScoring` (with the first ten rows of the results),
`SetScoringRepeat` and `DeleteScoring` are served here (`scorings/`). The
schedule is kept in the database as Go keeps it (`repeat_seconds`,
`next_run`), with a `scoring.repeat` event that says it the way Go's
`time.Duration` prints; deleting is refused while it runs and takes the
input, result and part files with it. `CreateScoring` and `RunScoring`
stay with the Go server: they wake Go's scorer loop in memory
(`KickScorings`), and from here a scoring would wait up to the loop's 30
seconds. `CancelScoring` cancels a scoring Go is running, which only that
process can do.

Side by side with the Go server (`cmp_benchscore.py`), 72 calls gave the
same answers: making benchmarks with every refusal, reading and deleting
them by an admin, an editor and a viewer, the same scored benchmark read
through both servers, scorings of an upload, a dataset and a PostgreSQL
query read and put on and off a schedule, and the audit events.

### Solutions

`ListSolutions`, `GetSolution` (with the first 100 rows of the newest
result), `ListSolutionRuns`, `GetSolutionRun`, `LookupSolution`,
`DeleteSolution`, `ListSolutionPins`, `PinSolution` and `UnpinSolution`
are served here (`solutions/`). Steps are read from their JSON as Go's
encoding/json reads them into `store.SolutionSteps` (a value of the wrong
type is left empty, the rest still read) and sent as Go's
`solutionProto`, `resultProto` and `listsProto` send them: where the rows
and each list come from in words, a kept list's columns and rows, and the
name of the model, solution or order forecast that answers each question.
A run's notes go out as PostgreSQL prints the jsonb, which is what Go
sends. `LookupSolution` reads the keys file a run wrote (Go's
`strconv.Unquote` is ported for it) or, without one, the result's columns
named like ids, from the offsets Go's csv reader gives; Go keeps those in
memory between calls, which only saves time, so here each call reads
them again. Deleting refuses while a run runs and takes the solution's API
settings and folder with it (`solution.deleted` in the audit log). Pins
are checked as Go's `livePins` checks them, with the visit forecasts,
visit plans and document collections they may point at.

The rest stays with the Go server. `TrySolution` and `AnswerSolution`
answer rows with the models in Go's ML engine. `CreateSolution`,
`UpdateSolution`, `RunSolution` and `StartSolutionRun` queue a run and
wake Go's solver loop in memory (`KickSolutions`); from here a run would
wait for the loop's next 30-second tick. `CancelSolution` stops a run Go
is running. `CheckSolution` is served here (see below).

Side by side with the Go server (`cmp_solutions.py`), 74 calls over
solutions from an upload, a dataset, lists, another solution and groups
(with notes), by an admin, an editor and a viewer, and the same solutions
read through both servers, gave the same answers, except that ten
`LookupSolution` answers list each row's `fields` in another order (see
below).

### Checking solutions, and benchmarks from uploads

`CheckSolution` is served here (`solutions/check.rs`), through
`Front::partly`. Rows are read as Go's `requestRows` reads them: an
upload (CSV, or the first sheet of an Excel workbook), a dataset, a query
on a saved PostgreSQL or MySQL connection (through `connections/fetch.rs`)
or the rows a solution keeps. What each column holds is Go's
`profileColumns` (api's own solutioncolumns.go, not internal/profile),
ported in `check.rs`. Models, solutions and order forecasts are fitted to
the rows with a port of Go's step planner (`planSolution`, in
`solutions/plan.rs`), its conditions (`cond.rs`, dates read with
`datasets/gotime.rs`) and its math (`math.rs`). Checking a taught order
forecast settles it as Go does (the models its teaching made, set on it,
and the teaching noted in its proof).

Passed to the Go server: rows and lists that aren't UTF-8; a web API,
SQLite or a database reached through a worker; a query that runs past the
time limit (Go says why); a plan that asks an order forecast's history or
a details model's extractor (read from its weights); math longer than 2000
nodes; and the Excel workbooks the port below leaves to Go.

Excel workbooks are read by a port of what Go reads with excelize v2.11.1
(`OpenReader`, `GetSheetList`, `Rows` on the first sheet and
`Columns`), in `solutions/excel/`: a ZIP reader (stored and deflated
entries, through kinetio-http's inflate; `zip.rs`), Go's `encoding/xml`
decoder with its errors and name spaces (`xml.rs`), `xml.Unmarshal` into
the excelize structs (`schema.rs`, driven by `tables.rs`, a table written
by reflection from the excelize structs by a Go program), strconv's
parsing and float formatting (`gostr.rs`) and excelize's row reader and
cell formatting (`sheet.rs`). Error messages are Go's own, raw where Go
returns them raw (`strconv.Atoi: parsing "x": invalid syntax`, `XML syntax
error on line 1: ...`). Left to Go: number formats other than General and
`@` (dates, percents, decimals), date cells, Strict Open XML, encodings
other than UTF-8, element names that aren't ASCII, encrypted and older
(.xls) files, ZIP64, and sheets or shared strings over 16 MiB. A table
bigger than 64 MB is refused at the same row as Go refuses it (its
`csv.Writer` buffering is counted). Checked against Go's own
`workbookCSV` on 199 workbooks (openpyxl, xlsxwriter, LibreOffice and
hand-made ZIPs with broken or odd XML in every part excelize reads):
187 read the same, to the byte or the error, and 12 go to Go; none
differ. `EXCEL_CORPUS=<folder> EXCEL_CORPUS_OUT=<file> cargo test -p
mimir-server --lib -- --ignored corpus` writes the Rust side.

Go's bugs kept: an Excel file with an empty or missing workbook part (or
no package relationships) is "it isn't an Excel workbook", since
excelize's `workbookReader` returns `io.EOF`; a cell's `s` attribute that
isn't a number drops the cell's value. As in Go, shared strings are read
with the first row, so a workbook whose first sheet is empty never
reports broken ones.

`CreateBenchmark` with uploaded rows is served here: the rows get commas
between their cells and are put in plain form as the dataset's columns
were written (Go's `training.Tidy`, with `tidy.Options{Query, Known}`;
`datasets/tidy.rs`), then checked as Go's `testRows` checks them. A
broken record, in the upload or in the table a benchmark is frozen from,
is refused with encoding/csv's own words (`parse error on line 3, column
4: bare " in non-quoted-field`). A table or upload with bytes that aren't
UTF-8 still goes to the Go server through `Front::partly`, since Go keeps
such bytes as they are.

`tests/solvers.rs` checks both on a real database. Side by side with the
Go server: `cmp_check.py`, 242 `CheckSolution` calls (CSV, datasets,
queries, stored rows, parents, models, solutions, forecasts, refusals,
permissions, and every workbook above), gave the same answers but for
eight that differ in bytes only: five error messages where Go escapes
`<`, `>` and `&`, and three where a number of 1e21 or more is written
`1e21` and Go writes `1e+21` (see Known gaps upstream). Through the Rust
server alone, 189 of the 201 Excel calls were answered here.
`cmp_benchcsv.py`, 43 benchmark calls and files (semicolons, `sep=;`, a
BOM, thousands dots, day-first and month-first dates, missing words for
nothing, every refusal, an editor and a viewer, and the audit events),
gave the same answers.

In front of the Go server, a call served here in part (`CheckSolution`,
`CreateBenchmark`) is read whole first, so that it can still go to Go, up
to Go's limit for its service (`limits.rs`, below).

### Request size limits

Each call served here reads a request message up to the limit Go's
handler sets for its service (`ReadMaxBytes` in internal/server/server.go),
in `limits.rs`: 256 MiB for `DatasetService`, `BenchmarkService`,
`ScoringService`, `VisitService`, `SolutionService` and `ModelService`
(Go's `maxModelBytes`, and `--max-model-mb` at its default), 80 MiB for
`DocumentService` (`api.MaxDocumentBytes` plus `maxPredictBytes`), and
16 MiB for the rest (`maxPredictBytes`). One set of gRPC routes has one
limit, so `main.rs` builds three and `limits::Split` sends each call to
the one that serves its service. Before this, every call served here
stopped at kinetio-http's default of 4 MiB. A message over the limit is
refused with `resource_exhausted`, as Go refuses it, in kinetio-http's
words ("the request is over the limit of N bytes") rather than
connect-go's. `tests/limits.rs` sends a 6.7 MiB benchmark upload, which is
read, and a sign-in that opens to 17 MiB, which is refused.

### Upload gate

Go's upload gate (internal/server/uploads.go) is in `uploads.rs`: at most
`--max-uploads` (`$MIMIR_MAX_UPLOADS`, default 4) calls that carry a whole
file are read at once, across every core. These are `CreateModel`,
`CreateDataset`, `RenewExamples`, `POST /api/uploads`, the audio calls and
`/api/models/{id}/examples`. One that says it is at most 1 MiB skips the
gate. Past the cap, an upload is refused at once with Go's words, "The
server is busy with other uploads. Try again in a moment.": Connect's
`resource_exhausted` (429), gRPC's status 8, or text. The gate counts the
uploads read here, the ones served here and the ones read whole so that
they can still go to Go. Calls passed to Go unread are left to Go's own
gate. A cross-site request is refused before the gate, as Go's `harden`
runs first. One difference helps memory: a call here checks the sign-in
before it reads the message, so an upload without one is turned away
unread, where connect-go reads the whole message first.

A call read whole in front of Go must arrive within Go's patience: two
minutes plus a second a MiB, else 408. Not ported yet: Go's memory guard,
which refuses uploads read into memory while memory is critical, and that
same patience for uploads served here alone, with no Go server behind.
`tests/limits.rs` holds four uploads open and checks that a fifth is
refused, that a small one goes through, and that the slots come back.

### Later: uploads of 1 GB and more

Gembit chose to keep Go's limits during the port and add large uploads
once Rust serves datasets on its own. Raising the caps alone would not do:
today the ZIP is read into memory and every photo, shrunk to 48×48, stays
in memory for the whole training run (`internal/training/dataset.go`).
The plan follows how PyTorch (`DataLoader`, WebDataset tar shards) and
TensorFlow (`tf.data` over TFRecord shards) do it, where memory depends on
the batch, not on the dataset, but uses what mimir knows: every photo is
trained on at 48×48 (`schema.PhotoSize`), so each is exactly 6,912 bytes,
and a million photos are about 7 GB, on disk rather than in memory.

1. Upload in parts of 8 MiB that resume after a dropped connection,
   saved to the data folder as they arrive (as `POST /api/uploads`
   already does for model files), or read from the customer's S3
   bucket. A disk quota per team in place of the 200 MB and 30,000-photo
   caps, and several ZIPs can add to one dataset.
2. Keep the originals, as they came, in shards: for previews, and for a
   later model that trains at another size.
3. Decode each photo once into training shards that hold pixels only:
   48×48 photos, one byte a colour, packed photo, row, column, colour,
   stored once as they came (not flipped, not shifted). Each shard holds
   the same number of photos, 8,192 (about 57 MB), and the last one
   fewer, so photo i is in shard i / 8,192 at byte (i % 8,192) × 6,912.
   The labels of all photos go in a separate small file, kept in memory
   for the whole set. Each shard also keeps, per colour, the count, sum
   and sum of squares of its bytes, so training can skip its own pass for
   the colours' mean and spread. Unlike WebDataset's JPEGs, whose sizes
   vary so they are read in order and shuffled within a buffer, this
   gives training a true random order and never decodes a JPEG twice.
   Rebuilt from the originals if the training size changes.
4. Train by streaming the shards, with ferrostat's shard reader (to be
   written there once this format is used): a few batches read ahead,
   under a memory limit the server passes in, sized from the training
   memory budget it already keeps (`sample.Memory`). Ferrostat's image
   network does the random mirroring and shifts of up to 2 pixels
   itself. A batch of 64 is about 1.8 MB as floats, so the reader holds
   10 to 20 MB whatever the count.
5. Newer photos add shards rather than rewrite the set.

Gembit agreed to this design on 2026-12-28, to be built once the port is
done. What decided it: memory fixed whatever the size; uploads that survive a
dropped connection; fast reads (large reads, decoding once); the same
files on local disk and S3; no Python and no new dependencies; adding
photos without rebuilding the set.

Today those caps are:
a photo ZIP of 200 MB (`MaxArchiveBytes`), 30,000 photos and 100,000
files; an upload message of 256 MiB; a table of 1,000,000 rows
(`training.MaxRows`). From a database, at most 50,000,000 rows are read
for the sample (`sample.MaxScan`).

### Models and training runs

Served here (`models/`), the calls that read and write rows and files
only. Of `ModelService`: `ListArchitectures`, `ListModels`, `GetModel`,
`UpdateModel`, `ListModelVersions`, `DeleteModelVersion`,
`GetModelQuality`, `GetModelExample`, `StartModelTrial`, `GetModelTrial`,
`SetNewVersionShare`, `SetModelCutoff`, `ListKnownAnswers`,
`ListTestQuestions`, `SaveTestQuestion`, `DeleteTestQuestion`,
`SetReviewBelow` and `SetRetrainOnAlert`. Of `TrainingService`: `ListJobs`,
`GetJob`, `DeleteJob`, `SetRepeat`, `CompareJobs` and `GetStudy`. Of
`DatasetService`: `ListExampleFiles` and `SetRenewal`, which answer with
models (Go's `renew.go`). A model is answered as Go's `toProto` answers it
(`models/proto.rs`, once for every call), runs as `jobToProto` with the
whole run report; audit events, `model.updated` webhook events and files
on disk (a model's first version kept beside its weights, a run's
checkpoint folder removed with it) are Go's. The built-in model types are
in `models/architectures.json`, written by the Go code from `arch.All()`
with what `ListArchitectures` shows of each; write it again with
`datasets/architectures.json`. Types people describe are read from the
`architectures` table on each call.

Passed to the Go server, because Go holds what they read or change in
memory or they need its ML engine: `CreateModel` (converts weights),
`DeleteModel`, `SetModelWorker` and `UseModelVersion` (its loaded-model
cache, worker pool and trial state), `SaveArchitecture` and
`DeleteArchitecture` (its registry of types), `GetDeviceModel` (reads the
weights), `StopModelTrial` (its trial state), `SaveKnownAnswer` and
`DeleteKnownAnswer` (its known-answer cache), `RunTestQuestions` and
`CheckGroups` (they predict), `ListReviews` (it first flushes the answers
Go queues in memory) and `TeachAgain`; of `TrainingService`, `CreateJob`,
`QuickTest`, `StartStudy`, `ResumeJob` and `CancelJob` (the runner),
`AdviseKind` (its profile and quick-test cache) and `EstimateJob` (its GPU
fleet). `GetModelExample` passes a photo table's model to Go through
`Front::partly`.

What differs: Go keeps model rows for two seconds, so a change made here
can take that long to show in Go's own calls (as with datasets); a webhook
event written here waits for Go's next poll of the deliveries; proto maps
(a test question's fields) come out of the Rust API types in any order,
where Go's protojson sorts their keys; and a request enum number the
proto doesn't name can't be read here.

`tests/models.rs` checks the calls on rows written as Go writes them.
Side by side with the Go server (two teams set up through it: table,
number and PostgreSQL-query models, a pass that kept a second version,
a study, answers with feedback, a known answer, a model from before
versions were kept, a viewer limited to one model and an editor), 244
calls covering every served method with its errors and permissions gave
the same answers, audit events and webhook payloads, once times, ids, the
time a pass took and map key order were set aside.

### Visit plans and forecasts

Of `VisitService`'s 28 calls, these are served here (`visits/`):
`PlanVisits`, `ListVisitPlans`, `GetVisitPlan`, `ListPlanSalespeople`,
`GetSalespersonPlan`, `DeleteVisitPlan`, `ListVisitForecasts`,
`GetVisitForecast`, `SetVisitForecastRepeat`, `GetVisitForecastExample`
and `GetHistoryExample`, and through `Front::partly` `SetVisitPlanRepeat`,
`DeleteVisitForecast`, `GetVisitPlanResults`, `GetVisitPlanExample`,
`GetForecastCustomer`, `PeekHistory` and `CheckHistory` (the last four
in "Forecast and history reading" below).

`PlanVisits` is a port of internal/visit's route planner
(`visits/route.rs`): cheapest insertion with Go's own sin, cos and asin
(`gomath.rs`, the pure-Go Cephes code Go uses on amd64, so
distances come out to the same bits) and its messages, numbers in them
written as Go's `%g`. `testdata/visits.json` holds the Go planner's
answers for 220 requests and 50 refusals, written by a temporary Go
program (since deleted); a test checks each one. JSON numbers are read
with serde_json's `float_roundtrip`, as Go reads them to the nearest
float; without it some coordinates read one bit off and a stop moved.

The made-up examples (`visits/example.rs`) are drawn as internal/visit,
internal/forecast and internal/history draw them, from a port of Go's
math/rand/v2 (`gorand.rs`: PCG-DXSM, `IntN`, `Float64`, `Shuffle`
and `NormFloat64` with Go's ziggurat tables) and Go's amd64 `math.Log`
(log_amd64.s, in the assembly's order: with Rust's `ln` 3 in a million
normal draws came out one bit off). Their CSV is written as Go's
encoding/csv writes it. `testdata/visit_examples.json`, written by a
temporary Go program (since deleted), holds Go's draws for many seeds,
the hash of a million normal draws, and the examples for 18 days; a test
checks them. The day is today's date where the server runs, as Go's
`time.Now()` gives it (`TZ`, else /etc/localtime).

Plans, their salespeople and forecasts are read and changed through
stormbreaker as internal/store does: a plan whose model the caller may not
see reads as missing (one whose model was deleted still opens, but is left
out of the list, as in Go), salespeople are paged, searched (LIKE, escaped)
and ordered as `ListPlanSalespeople` does, a salesperson's days are worded
in the language asked with internal/forecast/reasons (read from the Go
tree's own JSON files, `visits/reasons.rs`), and a history forecast's spec
and findings are shown as historymodels.go shows them
(`visits/history.rs`). Viewing a forecast settles it as Go's
`settleForecast` does: the models of a finished teaching are put in use
and the teaching noted once in its proof. Deleting a plan or a forecast
removes its files under the data folder and writes the same audit events.

A schedule (`SetVisitPlanRepeat`) is worked out in the plan's time zone,
read from the system's zoneinfo files as `time.LoadLocation` reads them
(`visits/zone.rs`); one whose clocks change from the day before to 16 days
on, or a zone this host can't read (`Local`, Go's built-in copy), is passed
to the Go server. A forecast that taught models is deleted by the Go
server, which also deletes the models and forgets them where it keeps them
loaded. `GetVisitPlanResults` answers here when there are no results to
show (no forecast, not made, forecast deleted); the results themselves
read the forecast's orders (see "Forecast and history reading").
`GetVisitPlanExample`
for a model goes to the Go server, which checks the model against its ML
architectures (`scorable`, `arch.Resolve`) before adding the columns the
model reads.

Staying in the Go server, and why:

- `CreateVisitPlan` and `RunVisitPlan` wake Go's plan loop
  (`KickVisitPlans`), which makes the plan in memory and asks its model or
  forecast in the ML engine; `CancelVisitPlan` stops that running plan;
  `SimulateVisitPlan` asks the model.
- `CreateVisitForecast`, `TeachVisitForecast`, `RenewVisitForecast`,
  `SetVisitForecastQuery` and `SetVisitForecastHistory` read the order
  history with the forecast and history engines and start teaching in
  Go's trainer (worker pool, training limit); `GetVisitForecastProof`
  runs the forecast's models on the weeks kept aside.
- `GetVisitPlanExample` for a model: see above.

Side by side with the Go server (two teams, each making the same plans
from an upload, a PostgreSQL query and a forecast, and the same forecasts
from uploads, a query and a history), 132 calls and 27 checks of audit
events, files and a settled forecast's row gave the same answers, with
reasons in English and Indonesian, schedules in Jakarta, New York and UTC,
the three examples, and every refusal. One difference is left: the Rust JSON writer gives a
map field's entries (a reason's `values`) in hash order, Go's protojson
sorts them; the objects are the same.

### Forecast and history reading

`GetForecastCustomer`, the results of `GetVisitPlanResults`,
`PeekHistory` and `CheckHistory` are served here (`visits/reading.rs`),
through `Front::partly`. They read a forecast's orders or a history's
records with ports of Go's engines:

- `visits/forecast.rs`: internal/forecast's `Read` (columns found by
  name, order lines merged by order id, kinds and branches, the reasons a
  row can't be read), `ReadPromos`, `ReadDaysOff`, `Recent` and the
  outlook a customer's story and a plan's results read (features, trend,
  likely day, reason parts). `parseAmount` is Go's: currency signs by
  Unicode's Sc table, `(12)` negative, a dot or comma before three digits
  read as Go reads it.
- `visits/records.rs`: internal/history's spec checks (every message),
  `Read`, `Find` (findings, fixes for a short history, the day it will be
  ready) and `Examples` (dates, step, the sample table, leak checks).
- `visits/results.rs`: visitresults.go's customer story and plan results.
- `visits/gosort.rs`: Go's `slices.SortFunc` (pdqsort, not stable), so
  ties come out in Go's order.

Tables come from the forecast's files under the data folder, from
uploads, or from a query on the team's PostgreSQL or MySQL database
(`connections::fetch`, dbio), saved connection or not. A history's query
is served when internal/sample would keep every row (up to 10,000, with
exact copies left out once an id column is found); a forecast's up to
training's 1,000,000. Days off come from the forecast, a query asked for
(none read is a list of none), or else the company's from Settings.

Passed to the Go server: a query that gives more rows than that (Go
samples them by the machine's memory), another database (SQLite, a web
API), a table that isn't UTF-8 (Go reads it byte by byte and fails to
send a cell that holds such bytes), and an order amount of a lone `(`,
on which Go's `parseAmount` panics.

`testdata/visit_results.json`, `visit_histories.json` and
`visit_amounts.json` hold Go's own answers, written by temporary Go
programs (since deleted): 150 forecasts (the example on 7 days and cut
short, 110 made-up order tables written the many ways tables come, 23
that can't be read) with 684 customer stories and 244 plan results; 191
`CheckHistory` and `PeekHistory` requests (the history example on several
days and cut short, 61 spec variants and every refusal, 50 made-up
histories, 38 peeks); and 397 amounts and 108 dates. The unit tests in
`visits/reading.rs` compare every answer; `tests/forecast.rs` sends the
history cases through the server, and reads forecasts and histories from
files, uploads, queries and the company's days off.

Side by side with the Go server (`cmp_forecast.py`: each team makes the
same 27 forecasts from the example, made-up tables, PostgreSQL queries
with text and typed columns, a saved connection, broken queries, a
deleted file and a history, and 12 plans whose days are moved back), 308
calls gave the same answers: customer stories in four languages, plan
results, the company's days off by upload and by query, 86 history
checks and peeks from the testdata, and checks and peeks of PostgreSQL
and MySQL queries, typed columns, too many rows, other teams' and storage
connections, the server's own database and every refusal. One differs: a
PostgreSQL query with fewer than two columns that fails while it runs
(`select 1/0`). Go reads the columns before the failure and says the
query needs two; `connections::fetch` gets the failure first and gives
the database's error.

### Datasets: the rest

Served here besides the calls above: `CreateDataset` for an uploaded
table and the built-in digits, `CheckDataset` for a table (and for
writing, which Go doesn't check), `ProfileDataset`, `ProfileData`,
`FixDataset`, `TestQuery`, `ListModelData`, `RefreshDataset`'s refusals,
`GetDataset` for a history's examples and a dataset an order forecast
made, and `ListDatasetRows` for the rows a data finding picks.

- `CreateDataset` and `CheckDataset` (`datasets/create.rs`) are Go's, with
  `describeTable` and `parseMatched` (`datasets/check.rs`): the upload
  tidied by a port of internal/tidy (`datasets/tidy.rs`), read by the port
  of `training.ParseTable`, checked by a port of templates' `CheckTable`,
  `suggest`, `Match` and `Hints`, and pictured by a port of `Pictures`
  and `picture.Plane` (`datasets/pictures.rs`, with Go's math/rand/v2 PCG
  from `gorand.rs`, so the same table draws the same map). A
  template is a built-in one or one the caller's team made and can see,
  as Go's `template` finds it. The file is written as Go's
  `store.CreateDataset` writes it (`<id>.csv`, `writeFileAtomic`) before
  the row is inserted through stormbreaker, and removed when the insert
  fails; `dataset.create` and `dataset.columns` audit events as in Go.
  Go's `CheckDataset` has no case for writing (text): it answers no check
  and, when applied, keeps an empty description (no rows, no labels). That
  is kept, as Go does it; the file isn't touched.
- `ProfileDataset` and `ProfileData` (`datasets/profiles.rs`) are a port
  of package profile (`datasets/profile.rs`), the upload tidied first.
- `RefreshDataset` refuses a training run's version and an upload here;
  rows fetched again come from the Go server.
- `FixDataset` (`datasets/fixes.rs`) is internal/api's datafixes.go: the
  same checks and messages, the fixes made by a port of package cleanup
  (`datasets/cleanup.rs`) on the rows as they came (`<id>.before-fixes.csv`
  when the dataset has fixes, else `<id>.csv`), the table read again by a
  port of `training.ParseTable` and `Describe` (`datasets/table.rs`, with
  package leak), both files written as `writeFileAtomic` writes them (a
  `.upload-` file beside, synced, renamed; mode 0600), the row updated
  through stormbreaker as `RenewDataset` updates it, and a `dataset.fix`
  audit event. As in Go, a table whose file is missing answers Internal.
- `ListDatasetRows` with a match is Go's `matchedRows` and `cleanup.Rows`;
  "today" for a date in the future is the day in Go's `time.Local` (the
  zone in `$TZ`, else `/etc/localtime`), read from the zone file.
- `TestQuery` and `ListModelData` (`datasets/sources.rs`) read a saved
  connection through `connections/` and run the query with its PostgreSQL
  and MySQL readers. SQLite, web API and other sources still go to the Go
  server through `Front::partly`.
- `GetDataset` names a history's model and its log queries, or the
  queries of the order forecast that saved a dataset, as Go's
  `historyOfDataset` and `madeFromQueries` do.

Checked against the Go code's own answers, written into testdata by a
temporary Go program, every case in the unit tests:

- `testdata/tables.json`: Go's reading of 389 dates in five styles, 501
  number cells, 317 tables (91 of them refused; columns, features,
  profile, encoded rows and the rest compared, the encoded rows by hash),
  264 sets of fixes (checks, fixed CSV and counts) and 528 finding picks.
- `testdata/tidy.json`: 422 files through tidy (separators, decimal
  commas, thousands, day-first dates, BOMs), Go's sort order on ties for
  `sort.Slice` and `slices.SortFunc` (`datasets/gosort.rs`, a port of
  pdqsort), 3,000 PCG draws, and 908 profiles (tidy files, history and
  answer tables, the 317 tables, and two past the row and number limits).
- `testdata/check.json`: 699 checks with their pictures (the 317 tables;
  the 73 table templates' example data with the template, without it, and
  with columns renamed and paired by hand; 160 templates on tables they
  weren't made for; three larger tables, one past the 5,000 rows the
  pictures sample), and the model types whose learner reads cells. Go adds
  up entropies over its maps in a random order, so between two runs of
  the Go code itself a score of 0 can come out 1e-16 and a float32 one
  step off; the test allows 1e-5 and either order for scores of about 0.

Go's encoding/csv is ported whole (`csv.rs`: errors, `FieldsPerRecord`,
`LazyQuotes`, the writer, a separator other than a comma), as are the
parts of Go's `time.Parse` and `strconv.ParseFloat` the tables need
(`datasets/gotime.rs`, `dates.rs`, `schema.rs`) and Go's Unicode letter
and digit tables (`datasets/unicode.rs`). serde_json reads numbers with
`float_roundtrip`, so a column's numbers read from the database come back
as Go wrote them. Settings' days off read through the same tidy, csv and
time ports.

Side by side with the Go server (`cmp_datasets.py`), 192 calls gave the
same answers but one: 35 creates (tables with and without built-in, team
and private templates, photo-like file names, the digits, the refusals,
and the passed example, text, photos and query), 24 checks (templates,
pairs, dates, applied, writing, digits, refusals), 8 refreshes, 31
profiles and 21 profiled uploads, 33 fixes and their refusals (with the
files they left on disk and the audit events), 13 finding picks, 18 test
queries, model data as admin, editor and viewer, and histories and
forecasts. The one difference is the driver's own words when a database
can't be reached ("dial tcp 127.0.0.1:1: connect: connection refused"
against "Connection refused (os error 111)"), which come from the
database drivers, as for `TestConnection`. Of 90 answers compared byte
for byte, 88 are the same bytes; in the other two one double of a map
point is written `164.10000610351563` where Go writes `…562`: the value
is exactly halfway at 17 digits, the shared JSON writer rounds up and Go
to even, and both read back as the same number.

Still answered by the Go server, and why:

- `RenewExamples` and `TeachCheckedAnswers`: they start training (the Go
  ML engine) and take a lock the Go server keeps in memory.
- `MakeRows`: made-up rows from package synth, seeded from the clock, not
  ported yet.
- `TestBucket`, and creating, checking or refreshing from storage: there
  is no S3 client here.
- Creating or refreshing from a database query, and `ProfileData` on a
  query: package sample picks the rows with a bound from the machine's
  memory.
- Photos, sounds, boxes and photo tables (creating, checking, profiling,
  viewing a photo table): their ZIP archives are read by the Go server.
- Writing for a language model (`CreateDataset` with text): Go's
  encoding/json error words are part of the answer.
- A template's example data (`CreateDataset` with `example`): templates'
  `Example` isn't ported.
- Refreshing a history's dataset: built again by the Go server.

### Speed

What keeps a call cheap, and what to keep to when adding one:

- **Who is calling** is remembered on each core for one second after the
  database has said so (`seen.rs`), so a signed-in caller's next calls ask
  the database nothing. Any call that changes something, answered here or
  passed to the Go server, ends that memory at once (`Changes`); a change
  made by another server on the same database is noticed within the second.
- **Big files** are read with the runtime's file calls, and anything over
  64 KiB is worked through on a helper thread (`files.rs`), so one large
  table doesn't hold up the other calls on its core.
- **Stopping**: on the first SIGINT or SIGTERM the server takes no new
  connections, finishes the calls under way and exits 0; a second signal
  ends it at once.

Go's CSV reader, dates, sorting, random numbers and formatting live in
`rust/crates/mimir-data`, which the server and the coming model crates share.

### Known gaps upstream

- stormbreaker names a column-level `unique` `<table>_<column>_key`, where
  storm names it `uq_<table>_<column>`, and compares check expressions as
  written. The Rust models spell both the way PostgreSQL reports them.
- stormbreaker's query builder can't ask for a database's size
  (`pg_database_size`), so `GetDatabaseInfo` stays with the Go server.
- kinetio-http writes a Connect error's message without escaping `<`, `>`
  and `&`, where connect-go (Go's `encoding/json`) escapes them.
- kinetio-http writes a double of 1e21 or more as `1e21`, where Go's
  protojson writes `1e+21` (the same number once read).
- kinetio-http generates proto map fields as `HashMap` and writes them in
  its order, where Go's protojson sorts the keys: the same object, with its
  keys in another order (`SolutionInput.fields` in `LookupSolution`,
  `SolutionQuestion.matches` in a solution's steps, a test question's
  `fields`, a visit reason's values).
