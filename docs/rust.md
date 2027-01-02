# mimir-server in Rust

mimir-server is written in Rust, in [`rust/`](../rust). Up to version 0.7 it
was a Go program. This page says what it is made of, how to work on it, and what
changed for people who ran the Go server.

## What it is made of

| Need | Made with |
| --- | --- |
| Networking: one thread per core, no locks between them | [kinetio](https://github.com/gsoultan/kinetio) |
| HTTP, gRPC, gRPC-Web, Connect and TLS | [kinetio-http](https://github.com/gsoultan/kinetio-http) |
| Services (transport, endpoint, service) | [beerus](https://github.com/gsoultan/beerus), the crate `kakarot` |
| The server's own database | [stormbreaker](https://github.com/gsoultan/stormbreaker) on [dbio](https://github.com/gsoultan/dbio) |
| Other databases people read from | dbio's PostgreSQL and MySQL drivers |
| Models and training | [ferrostat](https://github.com/gsoultan/ferrostat) |
| The API | `proto/mimir/v1`, made into Rust by `kinetio-http-build` |
| The web app | TypeScript in [`web/`](../web), built into the server |

Everything the server keeps goes through stormbreaker: no hand-written SQL and
no hand-written migrations. Encryption (TLS, signatures) is done by
aws-lc-rs under rustls, which has C and assembly inside; everything else is
Rust.

A connection belongs to the core that opened it, so each core keeps its own
database pool, and handlers and their state need not be `Send`. Work that takes
long (reading a large table, asking a large model, training) runs on helper
threads (`files::work`, `mimir_os::cpus::aside`), so a core always has time for
the next call. Each core stays on a CPU of its own, which is much of why it
answers fast, and on Linux a thread that a core starts would stay there with it.
`aside` lets its threads run on every CPU; one you start yourself calls
`cpus::roam` first.

| Crate | What it holds |
| --- | --- |
| `mimir-server` | The server: every service, the pages it serves, background work, the commands |
| `mimir-api` | The API's types and service traits, from `proto/` |
| `mimir-store` | The tables, as stormbreaker models, and how the database is brought up to date |
| `mimir-data` | Reading tables, dates and numbers, sorting, random numbers |
| `mimir-arch` | The kinds of model, their settings, and running them on rows, time and lists |
| `mimir-runtime` | Running nets: photos, sound, language, search |
| `mimir-training` | Training runs, from a dataset to a finished model |
| `mimir-teach` | Teaching nets on photos, sound, speech and text |
| `mimir-docs` | Reading documents and searching them |
| `mimir-visits` | Visit plans and visit forecasts |
| `mimir-cluster` | The link between a console and its workers, and rented GPUs |
| `mimir-worker` | A kit for a worker of your own, with your own kinds of model |
| `mimir-device`, `mimir-one`, `mimir-wasm` | Models that run on their own: on a device, as one program, in a browser |
| `mimir-log`, `mimir-trace` | Log lines and traces |
| `mimir-os` | What differs between Linux, macOS and Windows |
| `mimir-load` | The load tester behind [capacity.md](capacity.md) |

## Working on it

    ./scripts/dev.sh            # the server and the web app, both reloading

    cd rust
    cargo fmt --check
    cargo clippy --workspace --all-targets -- -D warnings
    MIMIR_TEST_DATABASE_URL=postgres://user:pass@localhost:5432/mimir_test cargo test --workspace

The tests that need a database use the one `MIMIR_TEST_DATABASE_URL` names, and
say so and pass without it. Make it once with
`mimir-server migrate -database-url … -secret-key-file …`. Those that start the
server as a program use the one cargo built, or the one `MIMIR_TEST_PROGRAM`
names, such as a release build.

**A change to a table** is a change to its model in `mimir-store`. Give the
schema the next number (`SCHEMA_VERSION` in `mimir-store/src/schema.rs`) and
write the expected one again with `MIMIR_WRITE_SCHEMA=1 cargo test -p mimir-store --test
fresh`; a test fails until both are done. On start the server brings the
database up to date by itself. A change that could lose data is refused, so an
older server won't start on a newer database.

**What keeps a call cheap**, and what to keep to when adding one:

- Who is calling is remembered on each core for one second (`seen.rs`), so a
  signed-in caller's next calls ask the database nothing. A call that changes
  something ends that memory at once.
- A model that answers within half a millisecond is run by the core that was
  asked, for all the questions it has at that moment together. A larger one goes
  to a helper thread. The server measures this as it runs
  (`mimir-runtime/src/batch.rs`).
- A call is one state machine that has room for the largest thing it may wait
  for, and is moved whole. So put what is rare and large, such as a first look
  in the database, in a `Box::pin(…)`.
- Files are read with the runtime's file calls, and anything over 64 KiB is
  worked through on a helper thread (`files.rs`). Deleting files is, too.
- A model's file of 8 MiB or more is mapped rather than read, except on
  Windows: the system reads the parts that are used and may take them back, so
  they don't count as the server's own memory. The `unsafe` line this takes
  (`open_weights` in `mimir-runtime/src/cache.rs`) holds because a model's file is
  never written to again once it has its name. As in Go, a disk that fails while
  such a file is in use ends the process.
- Memory that has been freed goes back to the system (`mimir-os/src/heap.rs`).
  Left alone, glibc keeps up to 64 MB of it for every thread, and all of that
  counts against the limit of a container. Blocks of 1 MiB and more go back at
  once, and the rest when the server has grown by 16 MB, every five minutes
  whatever it holds, and before it says that memory is short. That takes a
  thousandth of one processor's time at most, and a hundredth while memory is
  short. These calls and the line above are the only `unsafe` ones in the
  server's own code.
- Request messages are read up to a limit for each service (`limits.rs`): 256
  MiB for the ones that take files, 128 MiB for recordings and photos, 80 MiB
  for documents, 16 MiB for the rest and for every call that carries no file,
  64 KiB for those anyone may make.
  Past 64 KiB the server first looks at whether the caller may make the call.
  Past 1 MiB there has to be room at the gate (`uploads.rs`), which counts what
  is under way by its size: `-max-uploads` times 256 MiB, and 64 MiB more
  that only files of up to 16 MiB may use, so that a few large files that take
  long never shut out everyone's photos. While memory is critical, large ones
  wait where they are.
- The other lists a solution looks things up in are read once and shared by all
  cores (`solutions/shared.rs`), within an eighth of the server's memory. A file
  is read again when another is in its place, so a list is always replaced as a
  whole, never written into.
- Whatever unpacks what was sent (a photo, a recording, a table) takes a turn
  first (`predict/places.rs`), and the turn goes along into the work, so it is
  kept even when the caller has left. What an answer needs until it has been
  sent is kept with `keeping.rs`.
- A call begins once its request is here, and one that takes too long to arrive
  is cut off (`arrival.rs`). Only the way in is timed, never the answer.
- On the first SIGINT or SIGTERM the server takes no new connections, gives the
  calls under way up to 15 seconds to finish, and exits 0. A second signal ends
  it at once.
- What has to be kept, such as how a run or a scoring ended, waits for a database
  that is away (`background/insist.rs`). So storing it twice must do no harm: the
  answer to the first time may have been lost on its way.

## Moving from the Go server

Install the new version over the old one, or let the console update itself. The
flags, environment variables, configuration file, data folder, secret key, API,
webhooks and workers' tokens are the same. On its first start it brings the
database of any earlier version up to date and keeps every row. As always, make
a backup before you update; going back to a Go version means
[restoring it](deploy.md#rolling-back).

Version 0.7.1, the last one in Go, was filled with 61 models of every kind,
datasets, documents, people, keys, solutions, forecasts and schedules, and then
updated to 0.8.0 in each of these ways. Everybody stayed signed in, and what the
server says about all of it was the same, but for what is listed below.

| How | How long it doesn't answer |
| :--- | ---: |
| **Update now** on the About page | 0.2 s |
| `.deb` on Debian 13, then `systemctl restart` | 0.3 s |
| `.rpm` on AlmaLinux 9, then `systemctl restart` | 0.4 s |
| `.apk` on Alpine, then `rc-service restart` | 0.3 s |
| A new image on the same volume | 1.1 s |

Take the workers after the server or before it, whichever suits you: a worker of
0.7.1 works with the new server, and a new worker with a server of 0.7.1.

**Not in the Rust server**

- SQLite files as a source of rows. dbio has no SQLite driver yet. The server
  says so when a saved connection names one.
- Several GPUs for one training run. A run uses one GPU, so rented machines
  with more than one are no longer offered.
- Compression of the API. A few hundred kilobytes can unpack to gigabytes, so
  a compressed request is refused, and told so, before it is read. Answers go
  out as they are, apart from the web app's own files, which are packed
  already. The proxy in front can pack them for people far away: the examples
  in [deploy](../deploy) do.
- Training networks on a GPU. Boosted trees and fine-tunes of language models
  learn on one; networks for photos, sounds, text and tables learn on the
  processor for now, so no GPU is rented for them.
- bfloat16 matrix products on CPUs with Intel AMX. The server still takes
  `-bf16`, warns, and goes on without.
- The Go package `worker` for workers with your own kinds of model. The crate
  [`mimir-worker`](../rust/crates/mimir-worker) takes its place, with an
  example.
- Go's own metrics (`go_*`) on `/metrics`. The rest keep their names, labels
  and buckets.

**Models**

- Models trained by the Go server keep working and give the same answers, up to
  rounding in the last digits. For tree and linear models that pick a class,
  the raw `output` can be moved by the same amount for every class; the
  `probabilities` and `guesses` are the same.
- A model taught from now on is shown phone photos the right way up, by the note
  the phone saved with them, and shrunk with a filter that every dot counts in.
  The Go server showed them as they were saved, often on their side, and looked
  at 64 dots at most for each one it made. Its models learned them so, and are
  still shown them so; taught again, they get the better photos. Searching by
  photo turns photos upright for every model.
- Trees are grown by ferrostat, so a model trained again on the same rows isn't
  the same model. On our test tables the new ones were as good, or at most 5%
  worse in average error for forecasts.
- A run of any type learns from as many rows as fit the memory it may use: at
  least 2,000 on even the smallest server, or fewer of a table that is very
  wide. The Go server left rows out for some types only, and a large table for
  one of the others could take it down. The page says beforehand how many rows a
  run will learn from and how they are picked, and the run says how many it left
  out.
- The same goes for photos and sounds: each answer keeps its share of those that
  fit. Networks take a batch of them in parts where the whole would need more
  memory than there is. The ResNet and MobileNet kinds need a server of about 1 GB
  for that; on a smaller one the page offers the kinds that can learn there.
- Fewer than 600 photos or sounds are gone over up to four times as often, as a
  small set makes few steps a pass. Taught with 200 photos of stripes, the
  picture classifier tells 91% of new ones right, where the Go server's told
  71%. With 150 sounds, the sound classifier tells 90%, and Go's told 66%.
- Where memory is short, boosted trees that pick one of many answers grow one
  tree a round for all answers together instead of one for each, and the trees of
  a forest stay smaller.
- "Pick the best action", "Several answers at once", "Chance of closing at each
  discount" and "Time until it happens" read a column of a few words as one
  thing, as boosted trees do, not each of its words as a column. They learn 3 to
  16 times as fast from tables with such columns.
- Checkpoints of runs the Go server left half done aren't read. Those runs
  start from the beginning.
- Scores measured again may differ a little from the ones stored.
- A network that keeps learning starts from scratch when the version before
  knows some of the rows that the new one is scored or tested on. The Go server
  went on from it all the same, and the score came out too good. An older
  worker still does, so its pass is kept but not put live: update the workers
  together with the server.
- A fix that fills in the empty cells of a column keeps the value it put there.
  The Go server worked it out again whenever more rows came, which changed the
  rows there were.
- Go and Rust workers can both link to the server, but can't share one run
  that is split between workers. The server splits a run between Rust workers
  only, and gives it to a single worker when too few of those are free.

**Smaller differences**

- Refusals carry a `google.rpc.ErrorInfo` detail besides the code and message.
  Messages that come from a database driver or a file reader have its own
  words.
- In the connection string of a database people read from, a setting the driver
  can't follow (`passfile`, certificate revocation lists, `gssencmode=require`, a
  named MySQL TLS setup) is refused by its name. `~/.pgpass`, `PGPASSFILE` and
  `PGSERVICE` aren't read, and text is always UTF-8.
- A solution's answers may use rows of a connection's query that are up to a
  minute old. Runs, tries and what is saved ask the query anew.
- The database size in Settings is PostgreSQL's estimate, which is 75 to 90% of
  the exact size.
- RSA keys under 2,048 bits are refused for sign-in providers.
- A photo with marked areas may have at most 255 labels.

**New limits**

The Go server took in most of what it was sent. These keep one call from taking
the memory or the time of everyone else. Whoever runs into one is told what to
do instead.

| What | Limit |
| --- | --- |
| A request without a file | 16 MB, and 64 KB for calls that anyone may make, such as signing in |
| Files over 1 MB that arrive at the same time | What `-max-uploads` allows, for every kind of file. Go counted only models, datasets, examples and recordings |
| How long a request may take to arrive | 2 minutes, and a second more for each MB |
| The lists in a request, once unpacked | 16 MB of memory, 128 MB for a worker |
| A scoring or a visit plan whose rows come from a query | A sixteenth of the server's memory: 64 MB at least, 1 GB at most. In Go it was 1,000,000 rows, however wide |
| A solution's list that comes from a query | 64 MB |
| The lists one call of a solution reads, once in memory | An eighth of the server's memory, 256 MB at least |
| Columns in the rows an app sends to a solution, and in what its lookups bring | 1,001 |
| What one lookup in a solution's results gives | 64 MB |
| A table once its fixes are made | 128 MB |
| Taking the text out of one document | 2 minutes, and 160 MB of memory for a PDF |
| Writing down what is said in one recording | 12 hours |
| Making 16 passages of a document, or one photo, searchable | 30 minutes |
| A document whose model can't be loaded for lack of memory | It is tried again for an hour, while the others are read |
| Going down with the same training run twice, or with the same scoring, visit plan or run of a solution three times | It fails rather than taking the server down at every start. It can be started again |
| Going down with the same document three times | The document is left out |
| Losing the worker of the same training run 3 times | The run fails |
| One batch of MCP messages | 100 messages, and 16 MB of answers |
| What a web API answers | Objects more than 32 deep stay as JSON text in one column |

**Traces**

- They are always sent as protobuf. An endpoint has to start with `http://` or
  `https://`; without it the server warns and sends none. Baggage and client
  certificates for the collector aren't supported, and texts are cut at 2 KiB.

## Windows and macOS

Linux is what the server is made and measured for. It also builds for macOS and
Windows, with these differences.

| | macOS | Windows |
| --- | --- | --- |
| Cores that answer calls | all | one, since kinetio-http can't share a port between cores there yet. Models and training have threads of their own |
| Stopping | as on Linux | Ctrl-C and Ctrl-Break finish the calls under way. Closing the window, signing out or shutting down ends the server at once |
| `-memory-limit` | does nothing, with a warning | does nothing, with a warning |
| Disk space, CPU, memory and load in the console | 0 | 0 |
| Certificates it trusts | `/etc/ssl/cert.pem` | Mozilla's list, built in, or the file `SSL_CERT_FILE` names. Windows' own store isn't read, so name your company's root there |
| Files it writes | only the server's user can read secrets | the folder's access list decides |
| `-addr :8080` | IPv4 and IPv6 | IPv4 only |
| Updates | replaces itself | keeps the new version in `updates/` and starts it from there |

## Photo and table uploads of 1 GB and more

A photo ZIP may have 1 GB, 30,000 photos and 100,000 files, and a table
1,000,000 rows. One piece of a gigabyte in one request isn't how large files
are sent anywhere: a dropped connection starts it over, and S3, Google Cloud
Storage and Hugging Face all ask for parts that can be sent again. It is also
mostly dots that no model looks at. The plan of 2027-01-02, in this
order:

1. **Done: the browser makes photos smaller** before it sends them, when they
   come to more than 200 MB (`web/src/lib/shrink.ts`). Their longer side becomes
   1,024 dots, or 640 or 448 when they don't fit otherwise. A model looks at
   48×48 to 224×224 dots. 550 phone photos of 1,047 MB became 72 MB in 48
   seconds on 4 cores, with Chromium.
2. **Done: uploads in parts of 8 MB** that go on after a dropped connection, and
   after a restart of the server. They follow [tus](https://tus.io), an open
   protocol for this, so other programs can send files too. The parts go to
   one file in the data folder as they arrive (`downloads/parts.rs`). Its name
   holds how large it is going to be and whose it is, and its length is how
   much came, so nothing else has to be kept. A dataset takes that file as
   its own, without copying it.
3. **Done: the server reads large files from the disk**. A ZIP of 8 MB or more is
   mapped in place of read (`files::examples`), so that it takes no memory of
   its own, and the limit went from 200 MB to 1 GB. Moving, adding and sorting
   photos write the new ZIP straight to the disk, with what stays the same
   copied from the old one (`NewZip`), and a run reads its photos from there
   too. A ZIP sent by an app in one request to `/api/models/{id}/examples` is
   still held in memory and may have 200 MB.
   The dots a model learns from are decoded once. Where they don't fit in
   memory they go to a file in the data folder (`held.rs`, `room.rs`) in place of
   being left out, unless that takes more than half of what the disk has free.
   The file has no name while it is used, so the system takes it back however
   the run ends. PyTorch and TensorFlow do the same with sharded datasets.
   30,000 photos of 640 MB, on 2 cores with 2 GB for the server: the ready-made
   photo model learned from all 24,000 that weren't kept aside for its score,
   where it used to fit about 10,400. It took at most 794 MB of memory in place
   of 1,827 MB, and 2.2 GB of the disk, also in a container that may use 2 GB in
   all. One round over them took 20 minutes, and the whole run 43. The
   kinds that find and outline things keep their photos in memory as before. On
   a server with 2 GB about 10,000 photos with boxes fit, or 7,000 with masks,
   and a run says so when there are more.
4. **Done: many gigabytes are read from cloud storage**, such as S3, rather than
   sent through a browser (`FetchExamples`, `datasets/fetching/`). The server
   lists the folder, or reads only the list of files at the end of a ZIP, and
   then fetches the photos one by one. They need no more of the disk than the
   dataset that comes of them, and memory for a few photos at a time. When
   they come to more than 1 GB they are made smaller on the way, as in the
   browser, to 1,024, 640 or 448 dots. Where there are more than 30,000, each
   folder keeps its share. It goes on when the page is closed. When the
   server is stopped meanwhile, the page says so and it is started again from
   the beginning. One core stays free for everything else.
   3,000 phone photos of 5.4 GB became a dataset of 499 MB in 5.5 minutes on 2
   cores, with at most 129 MB of memory. One ZIP of the same photos took 6
   minutes and 167 MB. Nearly all of that time goes into decoding photos of 12
   million dots and making them smaller.

Newer photos are added to a dataset without sending the old ones again, which
works today for up to 1 GB in all.
