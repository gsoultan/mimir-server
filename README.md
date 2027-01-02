# mimir-server

A server for [mimir](https://github.com/gsoultan/mimir) models. Upload a
model's weights, then ask it questions from the web UI, over HTTP/JSON, or
over gRPC, all on one port.

One binary, a PostgreSQL database, a model store, prediction, training from
your own examples, accounts with roles and per-model access, API keys, an
audit log, webhooks, alerts, log retention, database backup and the web
UI, and workers on other machines that run and teach models for it.

## Run it

You need [Rust](https://rustup.rs) 1.100, [Bun](https://bun.sh), a C
compiler (the TLS library's cryptography is C and assembly) and PostgreSQL
(14 or later).

```sh
make            # builds the web UI, then bin/mimir-server with it embedded
createdb mimir
./bin/mimir-server -addr :8080 -data ./data
```

Open http://localhost:8080. A server started with no database opens
**first-run setup**, which asks for:

1. The one-time **setup token** the server prints in its log
   (`"setup_token"`); set `MIMIR_SETUP_TOKEN` (at least 16 characters) to
   choose it yourself. Every step that changes anything needs it, and wrong
   guesses are limited per address, so nobody who merely reaches the port
   can claim the server.
2. The **database**: host, port, username, password, database name and
   whether to use SSL, with a **Test connection** button. On the same
   screen, the **audit log database**: the same one, or a second database
   with its own fields.
3. The **secret key** (below): generate a new one, which the screen shows
   with a copy button so you can keep it safe, or give the key a database
   backup was made with.
4. **Log retention**: how long audit events and webhook deliveries are kept.
5. The **owner** account. A database that already has accounts keeps them,
   and you sign in with one of those instead.

Setup writes `<data>/mimir.json` (or the file `-config`/`MIMIR_CONFIG`
names) and the full server starts on the same port; from then on the server
starts from that file, and setup never opens again. The file holds database
passwords, so it is written atomically, readable only by the server's user
(mode 0600, in a 0700 data folder), and the server refuses to start from one
other users can read. The database URLs in it are also encrypted with the
secret key, so a copy of the file alone gives nothing away. A file you write
yourself may use `"env:NAME"` or `"file:/path"` for either URL to keep the
password out of it:

```json
{ "database_url": "env:MIMIR_DB", "log_database_url": "file:/run/secrets/mimir-log-db" }
```

For a scripted or SSH install, `mimir-server setup` does the same without
the browser; the owner's password comes from `MIMIR_OWNER_PASSWORD` or a file,
never a flag:

```sh
echo "$OWNER_PASSWORD" | ./bin/mimir-server setup -data ./data \
  -database-url 'postgres://mimir:secret@localhost:5432/mimir' \
  -owner-email you@example.com -owner-name 'Your Name' -owner-password-file -
```

`-database-url` (or `MIMIR_DATABASE_URL`) and `-log-database-url` (or
`MIMIR_LOG_DATABASE_URL`) still come first when set, so a container can skip
the file altogether. The server keeps its accounts, models, runs and
settings in PostgreSQL. On start it brings the schema up to date by itself
(only the first start or an upgrade changes anything), so the role needs
`CREATE` on the database. Model weights and uploaded examples stay as files
in the `-data` folder.

The server answers calls over at most 16 connections to its database, which
its CPU cores share; `pool_max_conns=32` in the URL makes that 32. Each core
has at least 2, and each of the six threads that work in the background
keeps up to 2 more. On 2 cores that makes at most 28 connections by default
and 44 with `pool_max_conns=32`. One more is open while old history is
trimmed, once an hour, and one while a backup is made. A log database can
get as many again, by the options in its own URL.

When the database is silent for 2 minutes after it was asked something, the
server gives that connection up and opens another; `pool_io_timeout=5m` in
the URL waits longer.

With a **log database** the audit log is written, read and trimmed there,
apart from the records it describes; events from before it was set stay in
the main database. **Download a backup** covers the main database only;
`mimir-server backup` (below) takes both.

Secrets the server keeps in the database (webhook signing secrets, dataset
and scoring connection strings, alert passwords and bot tokens, sign-in providers'
client secrets, and each person's two-step verification key) are
encrypted with
AES-256-GCM, so a copy or backup of the database does not reveal them. The
key is 32 random bytes as base64 or hex (`openssl rand -base64 32`), taken
from `MIMIR_SECRET_KEY`, else from the file `-secret-key-file` (or
`MIMIR_SECRET_KEY_FILE`) names, else from `<data>/secret.key`, which the
server makes on first start and logs. Secrets written by an older version
are encrypted in place on the next start. Keep the key with your backups
but apart from them: without it those secrets cannot be read, and the
server refuses to start with a key that does not open them. Every console
sharing a database needs the same key.

A server given its database by flag or environment but with no accounts
yet asks only for the token, the retention and the owner. Until the owner
exists, nobody without the token can claim the server. Then choose **Add a model**, pick the model type and upload a
`.mim` file of its weights, saved with `mim.Save` from mimir. Models the
server trains are stored the same way; the Mimir Model file is the only
format it reads or writes.

A model of any other shape can come as a whole Mimir Model file: choose the
**Mimir Model file** type and upload a `.mim` file written by mimir's
`mim.Export`, or converted once from PyTorch or safetensors with
`mim-import`. The file holds the whole model, so the server and its workers
run it as it is. It must take one float input of a fixed shape (a free
batch size is fine; questions come one at a time); its first output is the
answer, and a `mimir.labels` list in its metadata names the classes.

### ONNX and GGUF models

You can also upload an ONNX or a GGUF file as it is. The server converts it
to a Mimir Model file when you add it, stores only that, and runs it like
any other, so nothing downstream sees the original format.

- **ONNX**, under **Mimir Model file**: convolutional and fully connected
  networks in float32, opsets 7 to 22, built from Conv,
  BatchNormalization, Relu, Clip, Sigmoid, Tanh, MaxPool, AveragePool,
  GlobalAveragePool, Add, Sub, Mul, Div, Gemm, MatMul, Flatten, Reshape,
  Transpose, Concat, Softmax, Identity, Dropout and Constant. The graph
  and its weights carry over as they are.
- **GGUF**, under **Language model**: decoder-only language models of the
  `llama` architecture (Llama 1 to 3, TinyLlama, Mistral without sliding
  windows, SmolLM), `qwen2` and `qwen3` (Qwen 2, 2.5 and 3, the dense
  models), `gemma2` and `gemma3` (Gemma 2 and 3, text only) or `phi3` (Phi
  3, 3.5 and 4; not yet Phi 4 mini, whose tokenizer isn't supported), with
  F32, F16, BF16, Q8_0, Q5_0, Q4_0, Q4_K or Q6_K weights, so the common
  Q4_K_M and Q8_0 downloads work;
  Q5_K_M, Q3_K, Q2_K and the IQ types don't yet. The weights are kept as
  they are, and the server adds the forward pass GGUF doesn't carry, with a
  key-value cache of the model's context length, up to 4096 tokens.
  **Try a model** then chats with it, or gives it the start of a text to
  continue, with the answer appearing word by word. Apps call
  `PredictService.Chat`, `Generate` or `GenerateStream`, or the
  OpenAI-compatible API under `/v1` (see Use it from your app). Language
  models run on the console itself, not on workers, with up to four answers
  of a model at a time; workers can fine-tune them (see below).

  A chat is written out in the format the model was trained on: ChatML
  (Qwen, SmolLM), Qwen 3's with thinking off, Phi 4's, Llama 3, Zephyr
  (TinyLlama Chat), Phi 3's, `[INST]` (Llama 2, Mistral) or Gemma, picked
  from the markers in the model's chat template.
  The template itself is never run (running a GGUF Jinja template was
  CVE-2024-34359); a model with none gets a plain "User: / Assistant:"
  format. Each language model keeps default instructions (the system
  message), word choice and longest answer, set on its page or from the
  chat, which apps get when they don't send their own. Chats in **Try a
  model** are kept for 30 days in the browser, not on the server.

- **A ZIP of a Hugging Face folder** of one of the same language model
  families (Llama, Mistral, Qwen 2 and 3, Gemma 2 and 3, Phi 3), with its
  `config.json`, `tokenizer.json`, `tokenizer_config.json` and
  `.safetensors` weights, becomes the same language model a GGUF file
  would, without converting it to GGUF first. The weights keep their
  float32, float16 or bfloat16, and the chat format is picked from
  `tokenizer_config.json`'s chat template as it is for GGUF.

The server goes by what the file holds: a GGUF file added as a Mimir Model
file still becomes a language model.

### Fine-tune a language model on your own writing

**New model → Text**, or **Fine-tune it** on a language model's page, teaches
a language model from your own examples with LoRA: small trainable pairs next
to its attention projections learn, while the model's own weights stay as they
are, quantized or not. Type the examples in, or upload one of:

- a table (`.csv`) with the questions in one column and the answers in
  another, which the browser turns into chats;
- plain text (`.txt`, `.md`), such as documents or notes, which it learns
  whole, in passages of about 2,000 characters split at paragraphs; or
- JSON Lines, one example a line, in the formats OpenAI's fine-tuning
  takes: `{"messages": [...]}` chats, of which it learns the assistant's
  answers, `{"prompt": ..., "completion": ...}`, of which it learns the
  completion, or `{"text": ...}` passages.

The second step, **Clean**, looks through it before anything is taught, since
a model learns the mistakes in its examples along with the rest. It shows
every question with its answer, and what is worth fixing, as the dataset's own
page does:

- one question with different answers, where the fix keeps the answer most
  examples give, or the last in the file;
- the same example more than once;
- answers with nothing in them, or that stop in the middle of a sentence;
- private details: email addresses, phone numbers, the numbers of payment
  cards and Indonesian identity numbers (NIK), which a model could repeat to
  anyone. They become `[email]`, `[phone]`, `[card]` and `[id]`. Those that
  many answers give are probably your own, such as the shop's phone number,
  so they stay unless you hide them too.

**Show them** lists the examples behind each, one button fixes it, or all of
them at once, and **Take back** undoes a fix: the file is kept as it came. It
is all done on your server, 50,000 examples in under two seconds. In the API
these are the findings of `DatasetService.ProfileDataset`, the fixes of
`FixDataset`, and `examples` in `ListDatasetRows`.

A file can be up to 64 MB and 100,000 examples; each example counts up to
its first 512 tokens. A run defaults to 3 passes of 4 examples a step at
a learning rate of 2e-4, rank 8 pairs scaled by 16/8, and keeps a tenth
of the examples aside to score on: its score is how many tokens of those
it writes as they go on. A run that is stopped goes on from its last pass
when the same machine takes it again.

The fine-tune is a model of its own, with the base model's chat settings,
that answers in **Try a model**, `PredictService` and the OpenAI API like
any language model. Its file is only the adapter, a few megabytes, stored
next to the base model; it names the base by its SHA-256, so it is never
applied to another, and the base can't be deleted while it has
fine-tunes. Fine-tuning a fine-tune continues from its adapter.

A run trains on a worker when one is connected, so a rented GPU box does
the heavy part (see Console and workers), as long as the base model's
file is under 1 GB, the most a worker takes in one message; a larger
model trains on the console. The fine-tune then runs on the console, as
language models do. In the API, a fine-tune is a `TrainingService.CreateJob`
of architecture `language-model` on a dataset of kind
`DATASET_KIND_TEXT`, with `base_model_id` naming the model to start from.
The adapter format is mimir-model's `spec/adapters.md`.

Anything else, such as an ONNX model with an operator outside that list,
a recurrent or quantized ONNX model, a GGUF file of another architecture
or with RoPE scaling, or a safetensors file, is refused when you add it,
with a message that names what isn't supported.

To take only models from people you trust, sign .mim files with
mimir-model's `mim-sign` (`mim-sign -keygen team` once, then
`mim-sign -key team.key model.mim`) and start the console with
`-trusted-model-keys team.pub` (`$MIMIR_TRUSTED_MODEL_KEYS`), a file of
one or more public keys. A signed file is then refused when another key
signed it or when it was changed after signing, and the audit log records
which key signed each model added. Add `-require-signed-models`
(`$MIMIR_REQUIRE_SIGNED_MODELS=true`) to refuse unsigned files too,
including ONNX, GGUF and Hugging Face uploads, which can't carry a
signature: convert those to .mim with mim-import and sign that.

Uploads are limited to 256 MB by default, which fits ONNX models and small
language models. Start the console with `-max-model-mb 2048`, say, to take
bigger GGUF files, on a machine that has more memory than that. The console
sends a file straight from disk and the server writes it to disk as it
arrives, then converts it, one file at a time. It reads the file where it
lies on the disk, so that takes little memory of its own (on Windows as much
as the file is big), and for a compressed ZIP what its weights unpack to. A
1.1 GB GGUF takes about 7 seconds.

From an app or a script, send a large file the same way: post it as the
body of `/api/uploads`, then name the `upload` it answers with in
`CreateModel` instead of sending `weights`. `weights` reads the whole file
into memory first, about five times its size for a large one.

```sh
id=$(curl -sS --data-binary @model.gguf -H 'Authorization: Bearer mimir_...' \
  localhost:8080/api/uploads | jq -r .upload)
curl localhost:8080/mimir.v1.ModelService/CreateModel \
  -H 'Authorization: Bearer mimir_...' -H 'Content-Type: application/json' \
  -d "{\"name\": \"My model\", \"architecture\": \"language-model\", \"upload\": \"$id\"}"
```

An upload needs a key or person that may add models, can be used once, by
whoever sent it, and is removed if it isn't used within an hour.

A file can also come in parts, and go on where it stopped after a dropped
connection or a restart of the server. That is how the web app sends every
file, 8 MB at a time. `/api/uploads` speaks [tus 1.0](https://tus.io) for
this, so any tus client can send to it, such as tus-js-client:

```js
const file = new tus.Upload(createReadStream("photos.zip"), {
  endpoint: "http://localhost:8080/api/uploads", chunkSize: 8 * 1024 * 1024,
  uploadSize: statSync("photos.zip").size, headers: { Authorization: "Bearer mimir_..." },
  onSuccess: () => console.log(file.url.split("/").pop()), // the upload
});
file.start();
```

What came of a file stays for six hours after its last part. Tables, photo ZIPs
and sound ZIPs can be sent ahead in both ways too: `CreateDataset`, `AddMedia`
and `RenewExamples` take an `upload` in place of the file's bytes. In parts a ZIP
may have 1 GB, whatever the limit on models.

Photos and sounds that are in S3-compatible storage needn't pass through your
computer. An admin asks for them with `FetchExamples`, which answers at once,
and the server reads them in the background:

```sh
curl -H "Authorization: Bearer mimir_..." -H "Content-Type: application/json" \
  -d '{"dataset": {"name": "Flowers", "kind": "DATASET_KIND_PHOTOS",
       "bucket": {"connectionId": "..."}, "path": "flowers/"}}' \
  localhost:8080/mimir.v1.DatasetService/FetchExamples
```

The path is a folder, or a ZIP of any size, of which only the parts with photos
are read. `GetFetch` says how far it is and, at the end, which dataset it became,
and `StopFetch` ends it. What comes to more than 1 GB is made smaller on the way:
photos get a longer side of 1,024 dots, or 640 or 448 when there are many, and
of a sound the second that models hear is kept. When there are more than 30,000
photos or 20,000 sounds, each folder keeps its share. Photos with boxes are read
as they are, up to 1 GB, since the boxes are in dots of the photo. Without a
name for the dataset the fetch ends with an `upload`, for `AddMedia` or
`RenewExamples`.

### On a server

[docs/deploy.md](docs/deploy.md) runs the console under systemd behind an
HTTPS reverse proxy, with nightly backups and upgrades you can undo; the
systemd units and the Caddy and nginx configs are in [`deploy/`](deploy).
Each release also has `.deb`, `.rpm`, Arch and Alpine packages for amd64
and arm64 that install the binary, a system account and the services
(not started until you enable them); see
[From a package](docs/deploy.md#from-a-package).
Three commands help:

- `mimir-server backup -out /var/backups/mimir [-keep 14]` dumps the main
  database and the log database (with `pg_dump`) and archives the data
  folder into a new folder, with a manifest naming the version and the
  secret key's id. The key itself is left out.
- `mimir-server restore -from <backup>` puts one back into empty
  databases and data folder (with `pg_restore`), after checking the key is
  the one it was made with and the backup isn't from a newer version.
- `mimir-server migrate -check` prints the schema changes this version
  would make when it starts, and fails if it would refuse one;
  `mimir-server migrate` makes them without starting.

Each takes `-data`, `-config`, `-database-url`, `-log-database-url` and
`-secret-key-file` as the console does, and reads the configuration file
setup wrote.

### In a container, or from a release

The `Dockerfile` builds the web UI and the server on a distroless image
that runs as a non-root user, with the data folder at `/data`:

```sh
docker build --build-arg VERSION=$(git describe --tags --always) -t mimir-server .
docker run -p 8080:8080 -v mimir-data:/data --stop-timeout 60 \
  -e MIMIR_DATABASE_URL='postgres://mimir:secret@db:5432/mimir' mimir-server
```

`--stop-timeout 60` (`stop_grace_period: 60s` in a compose file) gives the
server the time it needs to stop: up to 15 seconds for the answers it is
giving, and up to 30 more for training runs, lists and documents to stop
where they are. Docker ends it after ten seconds otherwise. Runs, lists and
documents that were cut off carry on at the next start either way. An answer
has to be asked for again, and a benchmark scored again.

The image has no `pg_dump`, so download backups with `pg_dump` from
elsewhere.

On Kubernetes, the Helm chart in [deploy/helm/mimir](deploy/helm/mimir)
runs the console and pools of workers (answering and training) that
scale on CPU:

```sh
helm install mimir deploy/helm/mimir \
  --set image.repository=registry.example.com/mimir-server \
  --set database.url='postgres://mimir:secret@postgres:5432/mimir'
```

Pushing a `v*` tag runs `.github/workflows/release.yml`: it builds the
server for Linux, macOS and Windows on amd64 and arm64, makes release
archives and Linux packages with SHA-256 sums (`scripts/package.sh`), and
attaches them to a GitHub release with notes from the merged pull
requests. The usual Linux archives need glibc 2.28 or later and can use a
GPU; the ones named `_static` run on any Linux, without one. `make build`
and CI stamp the version (`git describe`) through `MIMIR_VERSION`;
workers report it to the console.

## Who can do what

| Role | Can |
| --- | --- |
| Viewer | See models and ask them questions |
| Editor | Also add, rename and delete models |
| Admin | Also manage their team's people and webhooks, read its audit log and teach from a database |
| Owner | Also manage admins, owners, teams, workers and every server setting |

Viewers and editors can be limited to chosen models. Admins and owners
reach every model in their team. Each person makes their own API keys
under **Connect your apps**; a key can never do more than its owner.

### Teams

One server can hold several teams that don't see each other's work. Each
person belongs to one team and sees only its models, examples, training
runs, webhooks, audit events and usage; asking for another team's model
by id reads as "not found". A server starts with one team, "My team", and
everything made before teams existed belongs to it.

Owners manage teams under **Settings → Teams**: add, rename, remove an
empty one, and **Move me here** to work inside another team. When adding
or editing a person, owners pick their team. Moving someone signs them out
and revokes their API keys, since those were for the old team. Owners see
every team's people and audit events; workers, limits and the other
server-wide settings are theirs alone.

### Keeping accounts safe

- **Two-step verification.** Under **Security** in the account menu,
  anyone can add an authenticator app (Google Authenticator, Authy,
  1Password and the like) to their sign-in, and gets eight one-time
  recovery codes for a lost phone. Under **Settings → Security** an owner
  can require it for admins and owners, or for everyone; people without it
  can only set it up until it's on. Turning it off, or setting up another
  authenticator, takes the password and a current code (or a recovery
  code), so a stolen cookie and password aren't enough. An admin can reset
  it for someone who lost their phone.
- **Sign in with Google, GitHub or a company account.** Under
  **Settings → Sign-in** an owner adds Google, GitHub, or any OpenID
  Connect provider (Microsoft Entra ID, Okta, Keycloak, Authentik and the
  like): the page shows the redirect address to register there, and takes
  the client id and secret it gives back. The sign-in page then has a
  "Continue with" button for each. Someone who already has an account
  signs in with the email address the provider checked, and is tied to
  that provider's id for them from then on, so a later change of address
  at the provider keeps the same account. Someone new gets an account only
  when one of the provider's rules matches their email domain or a group
  (a GitHub organization, or the groups claim of an OpenID Connect token),
  as a viewer, editor or admin in the rule's team; everyone else is turned
  away. Two-step verification still asks for its code after the provider,
  and the policy under **Settings → Security** still applies. The sign-in
  uses PKCE and a nonce, and is checked against a short-lived cookie set
  when it started, so a link can't sign you in to someone else's account.
- **Sessions.** Each browser gets its own session, listed under
  **Security** with a sign-out button and a "sign out everywhere else"
  button. A session ends after 30 days, or 7 days without use, and is tied
  to the browser that started it: a cookie replayed from a different
  browser ends the session instead of opening it. A new token is minted at
  every sign-in, after the second factor and after a password change;
  a password change, a smaller role or a disabled account signs the person
  out everywhere. When an admin sets someone else's password, that
  person's API keys are revoked too.
- **Guessing and forgery.** At sign-in, after five wrong passwords for
  an account from one address, each further one doubles the wait before
  that address may try that account again (1 second, 2, 4, ... up to 15
  minutes); and ten wrong passwords from one address, for any accounts,
  hold that address back for 15 minutes. Neither touches the account from
  anywhere else, so nobody can lock its owner out by failing on purpose.
  Ten wrong second-step codes, or wrong passwords when changing account
  security, hold that account back for 15 minutes. Cross-site requests
  that carry the session cookie are refused, and the UI ships with a
  Content-Security-Policy, `X-Frame-Options: DENY` and friends.
- **Behind a proxy.** The console believes `X-Forwarded-For` and
  `X-Forwarded-Proto` only from the proxies you list with
  `-trusted-proxies` (or `$MIMIR_TRUSTED_PROXIES`), a comma-separated list
  of addresses and CIDR ranges such as `127.0.0.1,10.0.0.0/8`. By default
  it trusts none and uses the address of the connection itself, so a
  client can't pick the address that keys rate limits and goes in the
  audit log, or claim it used HTTPS. Behind a reverse proxy, list it:
  otherwise every request seems to come from the proxy.
- **Storage.** Passwords are hashed with argon2id; session tokens, API
  keys and recovery codes are stored only as hashes. The cookie is
  HttpOnly and SameSite=Lax, and becomes `__Host-` prefixed and Secure,
  with HSTS on every response, over HTTPS: when the console serves TLS
  itself, or behind a trusted proxy that sets `X-Forwarded-Proto: https`.

## How models load

A mimir model is code plus weights, so the server keeps a registry of
known model types in `rust/crates/mimir-arch`: handwritten-digit networks
(`mnist-mlp`, `mnist-cnn`), table and photo networks (`table-mlp`,
`text-mlp`, `number-mlp`, `photo-cnn`, `photo-table`), and models fit to a
whole table at once: boosted
trees (`table-boost`, `number-boost`, and `table-xgboost`, `number-xgboost`
with XGBoost's own default settings), random forests (`table-forest`,
`number-forest`) and logistic and linear regression (`table-linear`,
`number-linear`), support vector machines (`table-svm`, `number-svm`, on
up to 10,000 rows), nearest neighbours (`table-knn`, `number-knn`) and
naive Bayes (`table-bayes`). `table-either` and `number-either` teach
boosted trees and a network on the same rows and keep the one that does
better on rows held back from both, as models from a history do. `table-auto` and `number-auto` try them all
with a range of settings, score each on rows held out by
cross-validation, and keep the best; they are
the default for tables.
Photos can also be read by an 18-layer ResNet (`photo-resnet`) or a
MobileNetV2 (`photo-mobilenet`). `photo-pretrained` is that ResNet at 160
by 160 pixels, starting from weights torchvision learned on ImageNet rather
than from nothing, which needs far fewer photos. Those weights aren't part of
mimir: the machine that teaches downloads them the first time (47 MB, from
huggingface.co), checks their SHA-256 and keeps them in `starting/` in its
data folder, and they come under their own license, BSD 3-Clause, which the
teach page shows together with ImageNet's terms. A machine without internet
finds them there if you put the file in that folder yourself. A network whose
file comes to a megabyte or more is kept with 8 bits for each weight in place
of 32 when it answers as well so, which the run tries on the examples it held
back: 11 MB for that ResNet in place of 45. Sounds are read
by `sound`, a small convolutional network over each second's log mel
spectrogram; a sound is asked about as a WAV
file in Predict's `sound` field. `find-things` finds things in photos, read
whole at 192 by 192, and Predict answers with `boxes`, each a label, a score
and where it is as shares of the photo. `outline-things` says what is at
every dot of one. Both start from nothing and are small; models from before
read photos at 128 by 128 and still answer. `find-pretrained` and
`outline-pretrained` start from the ready-made ResNet of `photo-pretrained`
instead. A finder scores itself by its
mean average precision at an overlap of 0.5 on the photos held out. Five more
read a table's cells themselves and answer questions that aren't its rows:
`find-groups` sorts rows into groups by k-means with no answer column,
`odd-one` scores how unusual a row is with an isolation forest,
`recommend` lists the items a person is likeliest to want from who picked
what (the answer column is the item), and `forecast` says what comes next
for each series of a dated table, any number of days, hours, weeks or
months ahead (the answer column is the value), and `best-action` learns
from a log of what was tried and how it turned out which action is likely
to turn out best in a new case, with the reward it expects of each (the
answer column is the action, and a column such as reward, revenue or
converted says how it turned out). A fitted
model is saved as a Mimir Model file of buffers with its shape in the
metadata, so it is served, kept on devices and moved between workers like
a network. An upload names its type, and the server checks the weights
fit that type before storing them. To serve a model type of your own without changing
the server, write it in Rust and run it on a worker (see Your own model
types).

## Eight steps

Every model is made, and kept good, in the same eight steps, whatever it
learns from: **collect**, **clean**, **split**, **prepare**, **train**,
**evaluate**, **serve** and **monitor**. Each step is one page with one
question, filled in already, so **Next** is always a fine answer, and you can
stop after the first one and go on later from Home.

**New model** in the menu is where they start. It asks what you have: your
data (databases, files and other apps, mixed as you like), photos or sounds,
text, or nothing yet, which opens the templates. **I don't know what I need**
shows everything mimir can answer, with an example of each: yes or no, a
group, a number, groups without answers, writing, recommendations, forecasts,
the odd one, the best action, things in photos and more. A model file trained
elsewhere and a model in your own code start there too.

**Find** in the menu, or Ctrl K, finds any model, dataset, solution or
connection, and every part of mimir by what it is for or by the name experts
use.

## Teach a new model

Under **Models → Teach a new model** (or **Training**), anyone who can add
models first says what their data looks like, then trains in three steps:

- **A table**: rows and columns from a spreadsheet or a database.
- **Text**: reviews, messages or notes, one per cell next to the answer.
- **Photos in folders**: one folder per answer, as a ZIP or a dropped folder.
- **Photos with details**: a ZIP with `data.csv` and the photos it names.
- **Photos with boxes**: a ZIP of photos and a `boxes.csv` with one row per
  thing in them: the photo, what it is, and its box in pixels (`left`,
  `top`, `width`, `height`, or `right` and `bottom`). A row with `what`
  empty is a photo with nothing in it.
- **Sounds in folders**: WAV recordings, one folder per answer, as a ZIP or
  a dropped folder. Each is heard as one second at 16 kHz, from its middle,
  whatever its rate and channels.

1. **The examples.** Upload a `.csv` with a header row and pick the column
   that holds the answer, upload photos, query a database, or use the
   built-in handwritten digits (MNIST, downloaded once into the data
   folder). Columns can hold numbers, categories (a word from a short
   list), yes/no, free text, or a photo's file name; the server tells
   them apart and turns each into numbers. CSVs go up to 64 MB, a million
   rows and a thousand columns; ZIPs up to 1 GB and 30,000 photos or
   20,000 sounds. Photos in folders that come to more than 200 MB are made
   smaller in the browser before they are sent, so many gigabytes of them
   work too: their longer side becomes 1,024 dots, or 640 or 448
   when there are many. Press *Send them as they are* to keep every dot, for
   tiny defects. Photos with boxes are always sent as they
   are, since the boxes are in dots of the photo.
2. **What kind.** The model types that fit the examples, plus a name:
   a table or text classifier, a **number predictor** when the answer is
   a number, a **picture classifier** for photo folders, a **photo
   and table classifier** when each row has a photo too, and a **sound
   classifier** for sound folders, and a **finder** for photos with boxes. A table model
   can be Small, Medium (the usual) or Large, or **designed** step by
   step: up to 8 "learn patterns" (dense, 1 to 1024 units) and "forget a
   little" (dropout) steps, with how many numbers it learns and how many
   examples that wants shown as you go. The design is saved in the model
   file, so any server or worker rebuilds it the same way.
   A network can also **start from an earlier model** of the same type:
   it keeps what that model learned and learns the new answers on top
   (transfer learning), so a photo model for new folders needs fewer
   photos and less time. ResNet and MobileNet models get a new last layer
   for the new answers; other types start from the earlier weights only
   when the answers are the same, and otherwise learn from scratch, which
   the run's note says. The earlier model is left as it is.
3. **How long.** Quick look (3 passes), Normal (10) or Thorough (30), and up
   to four times as many for fewer than 600 photos or sounds, with batch
   size, learning rate and the share kept aside for scoring under *Expert
   settings*. When one folder has five times as many photos or sounds as
   another, *Learn the small folders as well as the big ones* is on: each of a
   small folder then counts for more. For a table with several rows of one customer or
   machine, *Keep rows of the same one together* has the model scored on
   customers it never met. This step says about how long the run takes and how
   much memory. When the table is too large for the server, it also says how
   many of its rows the run would learn from, and which model types or how many
   workers together would learn from all of them.

A number predictor can't be exactly right, so its score counts answers
within a tenth of the real one, and the run page shows how far off it
usually is.

### Templates

**Templates** lists 58 business problems across manufacturing, quality
control, sales, shops, finance, people, logistics and support: "which
customers won't renew", "is this weld OK", "how much energy will the
next shift use". Some answer with a ranked list instead of one answer:
which products to offer each customer (the **Recommend** model type),
what businesses of the same kind within N km buy (**Recommend from
nearby customers**, asked with a customer or a lead's place and
category, and `radius_km`) and the best next step for a lead (**Pick the
best action**). Sales
teams also get **Who to visit next**, the chance that each customer or
lead orders within the next 1 to 30 days, which ranks the accounts to
visit when scored as a list. Other model types answer with several
numbers at once: **Look-alike leads** scores how alike a lead is to your
best customers, **Several answers at once** gives the chance of each
product line a customer will buy, **Chance of closing at each discount**
gives the chance at each discount level and the one that keeps the most
revenue, and **A range for a number** gives a low, likely and high value
that holds about 8 in 10 real values, fitted directly for each row.
**Counts and amounts with many zeros** answers numbers like orders a week
or the cost of a claim, never below 0. Boosted trees and forests read a
column of a few values, like region or plan, as one column of categories,
and **Best of several** keeps a mix of its best three when the mix does
better. A forecast of something that sells only now and then, like a
spare part, gives a steady amount per day to plan stock for. **Find duplicate accounts** lists
the accounts likely to be the same business written another way, and
**What goes together** lists, for a product, the ones bought in the same
orders far more often than chance.

Each template lists the columns it needs and optional ones that make
answers more specific, and any other column of the data is used too,
except by recommenders and forecasts. Its page names the algorithm that
teaches it, such as gradient-boosted trees. Each says exactly what data to bring, with a
downloadable made-up example (a CSV, a ZIP of photo folders, or a ZIP
with `data.csv` and photos) and a starting SQL query. **Use this
template** opens the wizard with the template filled in; **Try it with
the example data** teaches from the example in a few clicks.

Before anything is uploaded, the wizard reads the first rows of a table in
the browser and shows what each column holds (numbers and their range, yes
or no, one of a few values, free text, dates, or an ID that is different in
every row), how full it is and a few example values. The answer column is
picked from that list, and the wizard says what the model would answer with
it ("yes or no; 23 of 100 rows say yes") or why it can't be the answer: an
ID, a date, free text, an empty column or one with a single value. The same
look is given to the rows a database query or a storage bucket returns.

When a table has a date column, such as `order_date`, the rows held out
to score a model are the latest ones, not random ones, so its accuracy is
what to expect when it learns from the past and answers the future. The
data check says so.

When data comes in, the server checks it against the template before
anything runs: which columns were found, the answer column and how its
answers are spread, empty or unreadable cells, too few rows, missing
photos. A column under another name can be matched to the template's
from a list. Someone's own table also gets a list of how each column is
read, and a note on any column that looks like an ID (and whether it comes
back, as a customer's does who orders again), never changes, or
gives the answer away (every value of it goes with exactly one answer, so
it is the answer under another name or only known once the answer is).
The same check is in the API as `CheckDataset`, and the catalog as
`TemplateService` (`proto/mimir/v1/template.proto`).

On the next step the kind of model that suits most tables is marked
recommended, with the others behind a button. When a run finishes, its
report opens with what the scores mean: how the model compares with
always guessing the most common answer, the answer it misses most and
what would help, and a warning when a perfect score points to a column
that gives the answer away. Models fit in one go (boosted trees, the
automatic pick and the rest) get the same report as trained networks.

Runs queue up and train one at a time in the server process. The run page
shows the pass and step, a chart of right answers and loss per pass, and
the score on examples the model never saw while learning. A run can be
stopped and resumed: a checkpoint is written after every pass. When a run
finishes, the model appears under **Models** with its columns and answers,
so **Try a model** shows one input per column (a list for categories,
yes/no, a text box, a photo picker). Apps send the row by column name in
`fields` and a photo in `photo`, and the server turns them into numbers
the same way it did while teaching. Table models standardize their
columns inside the model, so apps send the raw values.

### A photo or sound in the wrong folder

Open a saved dataset of photos or sounds under **Datasets** to see what is
in each folder. Tap the ones that don't belong and move them to another
folder or a new one, or leave them out. Undo takes back the last step, and
every photo keeps a note of where it came from, so it can be put back later.
Models taught before stay as they are; teach again to use the change. When a
newer ZIP is uploaded, the photos already moved stay where they were put.

The same page says when photos look almost the same as another, which makes
a model seem better than it is: one button keeps the best of each
(`DatasetService.FindAlike`). One that is in two folders is shown with both
names, to tap the right one.

**Check the folders** finds the photos that are probably in the wrong one,
before anything is taught. Each comes with a question, "Is this rose or
tulip?", and a typical photo of both; tapping one moves the photo there or
says that it is fine where it is, and it isn't asked about again. The
ready-made network of `photo-pretrained` looks at the photos on the server
itself, about 35 in a second on four cores, and is downloaded the first time as it is for
teaching. A photo is asked about when the other photos say it is nearly as
much more like another folder as photos mostly are more like their own. With
5 in 100 put in a wrong folder on purpose, it found about 9 in 10 of them,
and asked about fewer than 3 in 100 of the others (`DatasetService.FindMisplaced`).

The moves are kept in the dataset's own ZIP: a moved file gets its new name
and a comment with the old one, and one left out goes under `.left-out/`,
which nothing reads while teaching (`DatasetService.ListMedia` and
`MoveMedia`).

### Photos that are in no folder yet

A heap of photos straight from a camera or a phone teaches nothing until each
is in a folder. Save it under **Datasets** all the same, or add it to the
photos that are there with **Add photos**: a ZIP or a folder from the
computer. Photos in a folder of a name that is there go in that one, a new
name makes a new folder, one that is there already isn't added twice, and the
rest wait **To sort** (`DatasetService.AddMedia`). Sounds can be added too.

Name the kinds there are, and mimir shows a few photos at a time and asks
where each belongs, with its guesses first. It asks about those it knows least
about, as these teach it the most. As soon as it is sure of some, it shows the
ones of them that look least usual, and one tap puts all of them in once you
have marked those that don't belong (`DatasetService.SortMedia`). Every step
can be taken back. The photos are looked at on the server itself, as for
**Check the folders**.

| Photos in no folder at all | Kinds | Taps to sort them | In a wrong folder |
| :--- | ---: | ---: | ---: |
| 400 of flowers | 10 | 139 | 0 |
| 1,020 of flowers | 102 | 889 | 0 |
| 2,996 from a satellite | 10 | 941 | 4 |

It helps most with few kinds and many photos of each. With 102 kinds and 10
photos of each, the first are put in together only after 276 taps
(`crates/mimir-training/examples/sorting.rs` plays these through).

### Too few rows, or a rare answer

When a table has too few rows, the second step of teaching offers **Too
few rows? Make up more like these**. The server learns how the values in
each column spread out and how the columns go together, the way SDV's
Gaussian copula does, and draws as many new rows as asked into a new
dataset marked made up. Numbers stay between the real ones, categories
keep their shares, dates keep their format, IDs are made new and text
cells are reused from the real rows. Before relying on a model taught on
made-up rows, try it on real ones (`DatasetService.MakeRows`).

When one answer is much rarer than the others, switch on **Make up extra
rows of the rarer answers** on the last step. While it learns, the
server makes rows of each rarer answer between a real row and one of its
five nearest neighbours with the same answer, as SMOTE does: numbers are
blended, categories, yes-or-no and text are copied from one of the two.
Every answer then has as many rows as the most common one. Where the
server's memory can't hold them all, made-up rows get up to a quarter of
it. The rows kept aside for scoring stay real, and the run's report says
how many were made (`TrainingSettings.balance`).

### Connections

Databases, storage and web APIs are set up once under **Connections** and
then picked wherever data is read: teaching a model, scoring a list,
planning visits and sales forecasts. Adding one asks what to connect
first (PostgreSQL, MySQL, Cloudflare R2, AWS S3, other
S3-compatible storage, or a web API), then only the fields that kind
needs, such as server, port, database, user and password, with **Paste a
connection string instead** for those who have one. **Test the
connection** says whether it works, how many tables the user can read, or
what a web API answered. A connection can also be made from the picker on
any of those pages with **New**; it is saved under Connections too.

Passwords and keys are sealed on the server and never sent back. Each
connection lists what reads through it, and editing it (a new password,
say) reaches all of them at once; it can be deleted once nothing uses
it. Connection strings typed in before Connections existed are moved
into saved connections when the server starts, one per team and string.

A web API connection has an address and a way to sign in (none, an API
key in a header or the address, a bearer token, or a user and password),
plus any headers it needs. Reading from it takes a path; the answer can
be CSV or JSON, and in JSON mimir finds the first list of objects, such
as `data.orders`, and flattens nested fields to `customer.city`.

### From a database, and keeping it learning

Admins can also pick **From a database or web API** in the first step,
pick a connection, and give a `SELECT`: **Pick it** builds one from the
tables (columns, a linked table, conditions, order and how many rows),
and **Write SQL** takes it as typed. Beside it, **How fast it is** plans
the query without running it, says about how many rows it reads and
returns, and lists ways to make it faster: an index for a filter, sort
or link that reads a whole large table (as a `CREATE INDEX` to copy for
whoever runs the database; mimir never changes it), naming columns
instead of `*`, leaving out rows with no answer, and reading only recent
rows when it keeps learning. **Try the query** shows the columns to pick
the answer from. The query runs in a read-only transaction, may take 5
minutes, returns up to a million rows, and can't point at the server's own
database.

Examples from a query can **keep learning** every hour, day or week. When
a pass is due the server runs the query again, then teaches the same
model further from where it left off. The model keeps its id, so apps
keep working, and it is only replaced when the new pass scores at least as
well on held-out rows; otherwise the run says it kept the previous
version, and the pass is kept as a version you can still choose. In a table
with a date column the latest rows are held out. In any other one it is
decided by what each row holds, so nearly every row held out once stays held
out in later passes, however many are added. Either way both versions are
scored on rows neither learned from. A version that learned from every row in
the end, or was taught by mimir 0.7.1 or before, is held to the score it had
when it was made. If the columns or answers changed, the pass learns from
scratch. So does a network's when the version before knows some of the rows
that the new one is scored or tested on, as what it learned goes along: that
happens once after an update from 0.7.1 or before and once after a benchmark
was made from its table, and in every pass of a network that learns from every
row in the end.
The run page shows the schedule, the next pass and what each pass did,
and the schedule can be changed or turned off there.

A run can also **wait for new rows**: with "Wait for new rows" set to, say,
500, each look runs the query again and starts a pass only once it returns
at least 500 more rows than the last pass learned from; otherwise the run
page says how many new rows it found. Such a run may look as often as every
15 minutes, so a model follows a table that keeps filling up without
retraining on nothing. Due passes are claimed in the database, so several
servers never start the same one, and their queries run in the background,
at most two at a time, so a slow database never holds up the training
queue. Passes go to training workers like any other run, and the run page
lists every pass of the model with its rows, score and outcome.

Datasets and runs are also in the API (`DatasetService`, `TrainingService`
in `proto/mimir/v1/training.proto`), and webhooks can listen for
`training.queued`, `training.finished` and `training.failed`.

### Score a whole list

**Score a list** answers every row of a table with one model at once,
for when the questions come as a list rather than one at a time: this
month's customers, every open order. Pick a model that reads a row of a
table and where the rows are: a CSV file (up to 64 MB; it needs no answer
column), a table of examples, or, for admins, a database query or a
.csv file or folder in S3-compatible storage, read the same way as for
training. A query may give a million rows and, as CSV, a sixteenth of the
server's memory: 64 MB on a small server, a gigabyte at most. The rows are
checked as the scoring is made: at least one of
their columns has to be one the model reads, and other columns come along
untouched, so an id column lets you match the answers up.

Scorings run in the background, two at a time, each asking the model 16
rows at once so it answers them in batches, on a worker when the model
runs on one. The page shows progress, the first rows and **Download
results**: a CSV of every row, in order, with the model's answer after
it: `predicted`, then `confidence` for a model that picks a label or
`suggestions` (the top ten, best first) for one that ranks items, and
`problem`, which says why a row couldn't be answered, such as a word in a
number column; one bad row never stops the rest. A scoring from a database
or storage can run again every hour, day or week, fetching its rows afresh
and replacing the results; the results of a run only replace the last
ones once it finishes. **Score again** runs it now. Scorings of a model
go with it when it is deleted.

The results download from `GET /api/scorings/{id}/results` with a session
or an API key that may add models, and the rest is in the API
(`ScoringService` in `proto/mimir/v1/scoring.proto`). Webhooks can listen
for `scoring.finished` and `scoring.failed`. Rows scored this way don't
count toward the prediction limits under Settings.

### Plan visit routes

`PlanVisits` (`VisitService` in `proto/mimir/v1/visit.proto`) turns a
list of customers to visit into each salesperson's days: who they see on
which day, in what order, and when they arrive. Give each stop its place,
how long the visit takes, when it is open, and a priority, such as the
chance from **Chance they order within N days** or **Who to visit next**
scored as a list. Give each salesperson where their day starts and ends
and their hours. The plan fits must-visit stops and then the most
valuable ones, earliest days first, with the least driving, keeps every
opening time and day end, and lists the stops that didn't fit. Distances
are straight lines times a road factor (1.3 unless set) at an average
speed (30 km/h unless set). It plans up to 2,000 stops over up to 31
days, and needs the permission to ask models.

For a whole sales team, open **Plan visits** (from **Try a model**, a
model's page, or search). A visit plan reads every customer and
salesperson, asks a model how likely each customer is to order (or uses a
`priority` column), and plans each salesperson's next 1 to 7 days on
their own. It takes up to 1,000,000 customers and 5,000 salespeople.

- **Customers**: a CSV, a table of examples, or a database query. They
  need `customer_id`, `latitude`, `longitude`, and `salesperson_id` when
  there is more than one salesperson; without a model, `priority`.
  Optional: `name`, `must_visit`, `open_minute`, `close_minute`,
  `visit_minutes`, `days_since_last_visit`, and `order_value` (or
  `avg_order_amount`): with it, customers rank by the chance they order
  times what they order, and coverage is of that expected amount. A model's own columns come
  along; a model that reads `visit_window_days` is told the plan's days.
- **Salespeople**: a CSV, a query on the same database, or a list in the
  API, with `id`, `start_latitude`, `start_longitude` and optionally
  `name`, `area`, `day_start_minute`, `day_end_minute`, `max_visits`.
  Rotations need nothing special: the query joins this month's
  salesperson to each customer, and the next plan follows it.
- **Leave out customers visited in the last N days**, by anyone, reads
  `days_since_last_visit`; a `must_visit` customer is always planned.
  Days off (such as Sundays), the first day, the time zone and how long
  a visit takes are settings too.

`SimulateVisitPlan` tries a plan and keeps nothing (up to 20,000
customers and 100 salespeople); **Try it** on the page calls it.
`CreateVisitPlan` makes a plan in the background, and one read from a
database can be made again from fresh rows, starting that day: at a
time of day on the weekdays you pick, in the plan's time zone
(`schedule`, such as 05:30 Monday to Saturday so routes are ready
before the day starts), or every day or week from when it was set
(`repeat_seconds`). `SetVisitPlanRepeat` changes or stops it. `ListPlanSalespeople` pages
through the salespeople by area, name or id, and those that need a
look; `GetSalespersonPlan` gives one salesperson's days, route and the
likely customers that didn't fit (without a `plan_id`, from the latest
plan that has them, so a salesperson's app needs only their id); `GET /api/visit-plans/{id}/visits.csv`
downloads every visit, or one salesperson's with `?salesperson_id=`. On a
plan's page, **Try the API** makes these calls as you and shows the
records, the JSON and the curl for an app. `RunVisitPlan`, `CancelVisitPlan`,
`SetVisitPlanRepeat` and `DeleteVisitPlan` manage it. Reading plans needs
the permission to view models; trying and making them, the permission to
change models, and a database source, the permission to query databases.
Webhooks fire `visit_plan.finished` and `visit_plan.failed`.

### Ask your documents

**Ask your documents** answers questions from a team's own files: handbooks,
policies, notes. Make a collection, pick the language model that answers
and the one that reads the documents (it makes an embedding of each
passage; it can't change later, as the passages were read by it), and drop
in files. The one that reads is best a **document search** model, a small
embedding model made for finding passages (upload a ZIP of a Hugging Face
folder such as `BAAI/bge-small-en-v1.5`, or `intfloat/multilingual-e5-small`
for Indonesian): it is many times quicker than a language model and finds
better passages, and the server puts the model's own query and passage
prompts before each text. A language model can read too. Files can be
PDF (with text, not scans), Word (.docx), Markdown, web pages
(.html) or plain text, up to 64 MB each. The server reads them in the
background: it cuts each into passages of a few paragraphs (a Markdown
passage starts with its heading) and keeps them in PostgreSQL with their
embeddings and a full-text index.

A question is matched two ways, by meaning (its embedding against the
passages', held in memory for the collections asked last, in up to an
eighth of the server's memory; a collection holds up to 50,000 passages,
and one of 2,000 or more is searched through an HNSW graph built in the
background, which finds the nearest without comparing every passage) and
by words (PostgreSQL's full-text search, English stems), and the two
rankings are merged by reciprocal rank fusion. A collection can also have a
**search re-ranker**
(a cross-encoder such as `cross-encoder/ms-marco-MiniLM-L6-v2`, or
`BAAI/bge-reranker-v2-m3` for Indonesian), which reads the question
with each of the best 20 passages, puts them in order of how likely each
answers it, and leaves out those under a 10% chance, so the language model
says the documents don't hold the answer rather than guessing from
passages about something else. The best five passages go to the language model
with the collection's instructions and the rule to answer only from them,
citing each as [1], [2]; a question too long for the model with all five
is asked with fewer. The page streams the answer with each citation
linked to its passage, and a short follow-up is searched together with the
question before it. Nothing leaves the server.

Apps ask a collection through the OpenAI-compatible API by sending its
name (shown on its page, such as `shop-handbook`) as the model to
`/v1/chat/completions`; it is listed in `/v1/models`, and an API key needs
access to both of its models. The rest is in the API (`DocumentService`
in `proto/mimir/v1/document.proto`), including `Search`, which returns the
matching passages without an answer. Deleting the model that reads a
collection's documents deletes the collection.

**Recordings.** Choose a speech to text model in a collection's settings
(or when making it) and it takes recordings too: calls, meetings, voice
notes. WAV and MP3 go up as they are; the page turns M4A, AAC, OGG, Opus,
WebM and FLAC into a 16 kHz WAV in the browser first. The speech model
writes each down in the language spoken, and its stretches are grouped
into passages of about the same size as a document's, cut at long pauses,
each knowing when it was said. Searches and answers then find them like
any other passage, and a source from a recording says when it was said
("at 1:02"). Click a recording to read what was written down, and play it
from any passage.

**Photo collections.** A collection can hold photos instead (JPG, PNG or
GIF, up to 20 MB each), with a photo search model (CLIP) as the model
that looks at them. Each photo is embedded when it is added, and a small
thumbnail kept. **Find photos** shows the best matches for a few words,
such as "a cracked phone screen"; **Sort into labels** gives every photo
the label that fits it best, from labels you type, with how sure the
model is, without teaching it first. A photo collection is searched, not
asked: it has no language model and isn't offered to the OpenAI API. In
the API, `Search` returns its photos with their similarity as the score,
`SortPhotos` sorts them, and `GetThumbnails` and `GetDocumentFile` return
the photos to show.

### Ask your data

**Ask your data** (under Solutions) answers questions such as "Which
customers in Surabaya will likely leave?" in plain words. A language
model on the server reads the question and uses the same tools as MCP,
in the same process: it looks at the models and datasets the person may
use, picks a tool, writes its arguments, reads the result and answers.
Every step is shown, with the rows it found as a table.

Each step is written in a JSON shape, so a small model can't make up a
tool, a model, a dataset or a label: the choices are the ones
`list_models` found. It stops after six tools, and a step the model
doesn't finish ends with the table found so far. Qwen 2.5 1.5B answers
simple questions on a CPU in under a minute; a bigger model picks better
steps. The page posts to `POST /api/ask-data`, which streams each step
and the answer as lines of JSON; it needs a signed-in person who can
chat with the language model.

### Why did it answer that

For a model taught on a table, the Try page has **Why this answer?** under
each answer. It shows how much each column moved the answer, compared with
a typical row (each number column at the value training filled gaps with,
each category at its most common value, the rest empty): for a category,
in points of the chance of the answer given; for a number, in the answer's
own units. The effects are Shapley values, so they add up to the
difference between this row's answer and the typical row's. Only the
columns that differ from the typical row take part; with up to ten of them
every combination is tried and the result is exact, and above that (up to
sixty) the server samples orderings, seeded by the row so the same
question gets the same explanation.

A model's page shows **Columns that matter**: the average size of each
column's effect over up to 24 rows, taken from its recent questions or,
when it has none, from the examples it learned from. In the API these are
`Explain` and `ExplainModel` on `PredictService`, and need permission to
ask the model. Models that rank, and models of photos, sound or text,
aren't explained.

### Fair across groups, and the model report

A table model's page has **Fair across groups**: pick a column of its
examples (a region, a branch, an age band; it need not be one the model
reads) and see how often the model was right for each group, on the rows
its run kept aside for scoring, with the range each share likely falls in.
The server splits the examples again exactly as the run did, so these are
the same rows the run's score came from, and scores up to 2,000 of them.
Rows added since are asked too, as the model never learned from them. A
model that learned from every row in the end has none left to check it on,
and says so. A number column is split into four bands of about as many rows each, and
values past the twelve most common are gathered as others. A group of at
least 20 rows that gets at least 10 points fewer right than the other
rows, by more than chance explains, is called out. In the API this is
`ModelService.CheckGroups`, which needs permission to ask the model.

**Model report** on a model's page puts on one printable page what the
model does, what it learned from, its scores with their ranges, the group
check, whether its recent questions look different, and its limits.
**Save as PDF** prints it without the app's menus.

### Versions

Every model keeps the weights it has had as numbered versions: version 1
is its upload or the run that taught it, and each keep-learning pass adds
one, including a pass that scored worse and so wasn't put live. The
model's page lists them, newest first, with where each came from, its
score and the run that made it; **Use this one** puts an earlier (or a
held-back) version live. The model keeps its id, so apps carry on, and the
next question is answered with that version's weights, by the console and
by workers alike. A model keeps its 20 newest versions, and always the
live one. The files sit under `models/versions/` in the data folder,
hard-linked to the live weights where the disk allows, so the live
version takes no extra space.

In the API, `ModelService.ListModelVersions` lists them and
`ModelService.UseModelVersion` puts one live; the switch is in the audit
log and sends a `model.updated` webhook with the version.

#### Try a version on part of the questions first

**Try it first** on a version puts it on trial instead of live for
everyone. It either answers a share of the questions (5, 10, 25 or 50%),
and those apps get its answer, or answers a copy of every question **on
the side**, while apps keep getting the live version's answers. The
Versions tab then shows both versions next to each other since the trial
began: how many answers each gave, how many of those your apps sent the
right answer back for, and how many it got right; on the side, also how
often the two agreed. With 20 checked answers each it says whether the new
version looks ready. **Answer every question with version N** puts it live
(ending the trial), and **Stop trying it** goes back to the live version
alone. Only answers from `Predict` take part: scoring a list, explanations
and on-device answers use the live version.

A model can also try what keep-learning makes: set **When it keeps
learning and does at least as well** to try new versions on 10, 25 or 50%
of the questions first, and a better pass starts a trial instead of going
live.

In the API: `ModelService.StartModelTrial` (a version, and a `share` or
`shadow`), `StopModelTrial`, `GetModelTrial` for the results, and
`SetNewVersionShare` for keep-learning. A model's `trial` field says what
is on trial. Feedback (`SendFeedback`) on a live answer also judges the
shadow answer to the same question.

#### Say yes more or less readily

A yes/no model (one that picks one of two answers) says whichever is
likelier, which is the same as saying "yes" from a 50% chance. When a
missed "yes" costs more than a false alarm, such as a customer about to
leave, it can say it sooner; when false alarms cost more, later. Under
**Look closer** on the run that made the live version, the **How sure it
must be** picture shows what every cut-off would have done on the examples
scored; **Answer with 30%** (after a check that says what changes) makes
the model say that answer whenever its chance is at least 30%, and the
other one otherwise. Its chances stay the same; only the answer changes.

The cut-off holds everywhere the model answers: `Predict` (and the apps,
Try page and MCP tools that use it), scoring a list, trials, explanations
of an answer and copies in people's browsers, which update to it. It is
kept on the model, so a new version keeps it; a version whose two answers
are different ones leaves it unused until it fits again. The model's
settings show it, with **Back to the likelier answer**.

In the API: `ModelService.SetModelCutoff` with a `label` and a `percent`
from 1 to 99, or 0 to turn it off; a model's `cutoff` field says what it
answers by. The change is in the audit log and sends a `model.updated`
webhook.

### How a model does in use

A held-out score says how a model did on examples it was trained with;
in use, the questions drift. Every prediction comes back with a
`predictionId`, and the server keeps the answer (with the question's
fields, not a photo) for 30 days. When your app learns what the right
answer was, it sends it back:

```sh
curl https://mimir.example.com/mimir.v1.PredictService/SendFeedback \
  -H 'Authorization: Bearer mimir_...' -H 'Content-Type: application/json' \
  -d '{"predictionId": "01a1...", "label": "yes"}'   # or "value": 42.5
```

The answer counts as right when the label matches, or a number is within
10% of the real one. Sending it again replaces it. The model's page shows
the last 7 days' answers and how many of the checked ones were right
against its score when trained, and a bar for each of the last 30 days.
When, over at least 20 checked answers in 7 days, a model gets more than
10 points fewer right than when trained, the server alerts owners by
email or Telegram and sends a `model.accuracy_dropped` webhook, at most
once a day per model; its versions and the keep-learning schedule are the
places to act. `ModelService.GetModelQuality` returns the same counts.
Answers are written in batches every few seconds; daily counts are kept
for 400 days.

A model that picks a label can also have its unsure answers checked by
people: on its **Check answers** tab, turn on the review queue and set how
sure it must be (say 70%). Answers it was less sure of wait there for up
to 30 days, and **Right** or **It should be…** sends the same feedback an
app would. **Teach it these answers** adds every checked answer, from the
queue or from apps, to its examples as rows (the right answer in the
answer column) and queues a keep-learning pass, put live only if it does
at least as well; rows already in the examples are added once. In the API
these are `ModelService.SetReviewBelow` and `ListReviews`, and
`DatasetService.TeachCheckedAnswers`. A model that reads its examples from
a database learns from the rows added there instead.

Most apps never send the right answers back, so the server also watches
the questions themselves. Every hour it compares the last 7 days'
questions to each table model (up to 2,000 of the newest, from at least
100) with the examples its live version learned from, column by column:
how often a column is empty, which ranges its numbers fall in, how often
each value comes up and how often one it never saw does. A column whose
recent questions differ a lot (a population stability index of 0.25,
after taking off what chance alone gives a sample that size) shows on
the model's page in plain words, such as "Mostly 20 to 80 in the
examples it learned from; mostly 150 to 400 in recent questions", alerts
owners and sends a `model.data_changed` webhook. Each change alerts once,
and again after a week if it lasts. `GetModelQuality` returns the check
in its `data_*` fields. Uploaded models, whose examples the server never
saw, aren't checked.

Photos and sounds are compared too. A photo isn't kept with its answer,
only five numbers told of it as the model is given it: how light it is,
its contrast, how colourful it is, whether it is redder or bluer, and
how sharp it is. For a sound they are how loud it is, its pitch and how
much of it is silence. The same numbers are told of up to 1,000 of the
examples, and each photo is compared with the examples of the answer it
got, so asking more about one kind of thing is no change. A dirty lens,
a light that broke or another microphone shows as "Darker than the
examples: 21% on average, against 60%", with what to check first. Tried
with four models, it warned of 22 of the 23 ways of spoiling photos
that cost a model 10 or more points, and never about good photos. The
numbers can't tell what is in a photo, so for these models the server
also watches how sure they are: when the answers of the last week are
much less sure than the version's first 1,000 (it takes 300 to begin),
something it doesn't know may have turned up.

When no app sends answers back, the model's page says plainly that how
often it is right in use is unknown; when some do, it shows how many
points above or below its score when trained it is.

Either alert can also teach the model again on its own. Turn on **Teach
it again on its own when it gets worse** under *How it does in use*
(`ModelService.SetRetrainOnAlert`): a model that reads its examples from
a database or storage fetches its rows again, and one taught from an
uploaded table adds its checked answers to its examples. It happens at
most once a week per model, the pass goes live only if it does at least
as well as the version answering now, and the alert and its webhook (a
`retrain` field with the run's `job_id`) say what was done.

### Scores that hold up in use

A score is only worth what the rows held out for it are like. When a
table has a column that says when each row happened, the latest rows are
held out, so the score is what to expect when the model learns from the
past and answers the future. mimir picks a column named like a time, or
the table's only date column; on the last step of teaching (or in the
template's data check) **When each row happened** picks another, or says
the rows are scored at random. The pick stays with the dataset
(`CheckDatasetRequest.date_column`).

A column only known once the answer is gives the answer away: the model
scores well and does poorly in use. The data check flags a category
column whose every value goes with one answer, and a number column that
alone sorts a yes-or-no answer right in 99.5% of rows (such as *days until closed*
beside *closed*) or lies almost on a straight line with a number answer.
Teaching waits until someone ticks that they checked such columns, and
with *Stop teaching when the data has a serious problem* on, the server
refuses the run. A number that goes along with the answer a little less
closely, such as a total the answer is a part of, only gets a warning.

## Use it from your app

Every method works over Connect (HTTP/JSON), gRPC and gRPC-Web. The API is
in `proto/mimir/v1/model.proto`. Send requests uncompressed; one that is
compressed is refused.

From Go, [mimir-server-sdk](https://github.com/gsoultan/mimir-server-sdk)
wraps it: models, predictions, streamed chats, training runs, webhooks,
people and workers, with retries and paged lists
(`go get github.com/gsoultan/mimir-server-sdk`).

```sh
curl localhost:8080/mimir.v1.PredictService/Predict \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"modelId": "<id>", "input": {"values": [/* 784 numbers from 0 to 1 */]}}'

# In a checkout of this repository, whose .proto files say what to send.
grpcurl -plaintext -import-path proto -proto mimir/v1/model.proto \
  -H 'Authorization: Bearer mimir_...' \
  -d '{"model_id": "<id>", "input": {"values": [...]}}' \
  localhost:8080 mimir.v1.PredictService/Predict

# A model taught from a table: the row by column name.
curl localhost:8080/mimir.v1.PredictService/Predict \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"modelId": "<id>", "fields": {"seats": "25", "plan": "team"}}'
```

A number predictor answers with `number: true` and the answer in `value`.

A language model takes a prompt instead and answers with what it wrote:

```sh
curl localhost:8080/mimir.v1.PredictService/Generate \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"modelId": "<id>", "prompt": "Once upon a time", "maxTokens": 128, "temperature": 0.7}'
```

`maxTokens` is up to 1024 (128 by default) and `temperature` from 0, which
always picks the likeliest word, to 2. `GenerateStream` takes the same
request and sends the text piece by piece as it is written, and `Chat`
answers a list of `{role, content}` messages the same way, using the
model's default instructions, temperature and answer length unless the
request sets them.

### On people's own devices

A model can also answer in the browser, with no server and no network.
Turn on **Run on people's devices** on its page; then anyone who may use
it can pick **On this device** in Try a model. The first question saves
the model in their browser, and after that it answers there, offline too.
Their questions never reach the server, so they don't count in usage.
**On this device** in the menu lists what a browser has saved, offers the
new version after a model learns again, and opens with no network.

Table, photo and digits models up to 50 MB can run on devices. Language
models and models in your own code stay on the server. The browser runs
the same Rust code as the server, built for WebAssembly
(`rust/crates/mimir-wasm`), so a model answers the same in both places. Apps can download a model
someone allowed onto devices with `ModelService/GetDeviceModel`.

### OpenAI-compatible API

Apps and libraries made for OpenAI work with the language models: point
their base URL at `/v1` and use a mimir API key. A model's name there is
its name in lower case with dashes (Tiny Llama is `tiny-llama`); its id
works too. Keys, per-model access and limits apply as for every other call.

```sh
curl localhost:8080/v1/chat/completions \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"model": "tiny-llama", "stream": true, "messages": [{"role": "user", "content": "Hello!"}]}'
```

```python
from openai import OpenAI
client = OpenAI(base_url="http://localhost:8080/v1", api_key="mimir_...")
print(client.chat.completions.create(model="tiny-llama", messages=[{"role": "user", "content": "Hello!"}]).choices[0].message.content)
```

It serves `GET /v1/models`, `POST /v1/chat/completions`,
`POST /v1/completions`, `POST /v1/embeddings`, `POST /v1/rerank`,
`POST /v1/audio/transcriptions` and `POST /v1/audio/translations`.
Completions take
`stream` (server-sent events, ending in `data: [DONE]`, and
`stream_options.include_usage`), `max_tokens` or
`max_completion_tokens`, `temperature`, `seed` and `stop` (up to four
strings). System and developer messages become the instructions. Images,
`n` above 1 and log probabilities aren't supported and are refused with a
400.

Chats take `tools` (functions with a JSON schema), `tool_choice` (`auto`,
`none`, `required` or one function) and `parallel_tool_calls`, so agent
frameworks work too. The model is shown the tools in the format most open
chat models learned (`<tools>` and `<tool_call>`, as Qwen and Hermes write
them; a bare call object, as Llama 3.1 writes it, is read too). Its calls
come back as `tool_calls` with `finish_reason` `tool_calls`, streamed as
one `tool_calls` delta once the call is complete; earlier calls and `tool`
messages with their answers are passed back to the model. How well a model
calls tools depends on whether it was taught to: Qwen 2.5 and later, Hermes
and Llama 3.1 and later do it well; small models often don't. Collections
call no tools: they leave offered tools unused and refuse a chat that
requires one.

Chats take `response_format` too: `{"type": "json_object"}` for any JSON
object, or `{"type": "json_schema", "json_schema": {"name": ..., "schema":
{...}}}` for an object of that JSON Schema. The model is told the shape,
and while it writes, every token that would break the shape is left out,
so the answer is always valid JSON of that shape (unless it runs into
`max_tokens`, when `finish_reason` is `length`). Schemas may use `type`
(one or a list), `properties`, `required`, `additionalProperties`,
`items`, `minItems`, `maxItems`, `enum`, `const`, `anyOf` whose choices
start differently (an object or a string, say) and `$ref` to `$defs`;
formats, patterns, lengths and ranges aren't enforced. A chat can't ask
for both tools and a JSON shape.

Each answer reports in `usage.prompt_tokens_details.cached_tokens` how many
of its prompt's tokens the model had already read for an earlier answer:
a model keeps what each of its four chat slots read, so the next turn of a
chat reads only the new message (see docs/capacity.md).

`/v1/embeddings` turns `input`, a string or a list of up to 256, into an
embedding each, for search and grouping, scaled to length 1, so the dot
product of two says how alike they are: from a document search model, as
the model makes it (texts go as they are, so add the prompts the model
wants, such as E5's `query: `), or from a language model, the mean of its
last hidden states over the text's first 512 tokens. A fine-tune embeds with
its adapter. It takes `encoding_format` `float` or `base64`; `dimensions`
must be left out or match the model's width, and lists of tokens aren't
taken.

```sh
curl localhost:8080/v1/embeddings \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"model": "tiny-llama", "input": ["Where is my order?", "Shipping times"]}'
```

`/v1/rerank` takes a search re-ranker's `model`, a `query` and up to 100
`documents` (strings, or objects with a `text`), as Cohere's, Jina's and
vLLM's do, and returns `results` best first: each document's `index`, its
`relevance_score` (the chance it answers the query, from 0 to 1) and,
unless `return_documents` is false, the `document`. `top_n` keeps the
best few.

```sh
curl localhost:8080/v1/rerank \
  -H 'Authorization: Bearer mimir_...' \
  -H 'Content-Type: application/json' \
  -d '{"model": "ms-marco-minilm", "query": "How long does delivery take?", "documents": ["Orders arrive in 3 to 5 days.", "We are closed on holidays."], "top_n": 1}'
```

`/v1/audio/transcriptions` writes down a recording with a speech to text
model, and `/v1/audio/translations` translates it into English. Send a
multipart form with the recording as `file` (WAV or MP3, up to 64 MB;
convert others first, such as with `ffmpeg -i call.m4a -ar 16000 -ac 1
call.wav`) and the model's name or id as `model`. `language` (such as
`id`) skips detecting it. `response_format` is `json` (the default:
`text`, and `usage` in seconds), `text`, `verbose_json` (with `language`,
`duration` and `segments` with their times), `srt` or `vtt`. `prompt` and
`temperature` are taken and left unused.

```sh
curl localhost:8080/v1/audio/transcriptions \
  -H 'Authorization: Bearer mimir_...' \
  -F file=@call.mp3 -F model=whisper-small -F response_format=verbose_json
```

### MCP: models for AI assistants

Claude, ChatGPT, Cursor and other assistants that speak the Model Context
Protocol can use the models at `/mcp` (the Streamable HTTP transport) with
a mimir API key sent as `Authorization: Bearer mimir_...`. Keys,
per-model access and limits apply as for every other call. The tools are:

- `list_models`: the models and document collections the key may use,
  what each model answers, and its columns.
- `predict`: ask a model about one case, given by column name (and a
  photo, in base64, for a model that looks at photos).
- `score_table`: ask a model about up to 1,000 rows at once; a row it
  can't read gets an error of its own.
- `score_dataset`: ask a model about the rows of a saved dataset, with
  filters on its columns (`where`), a label to keep (`answer`), and the
  surest answers first; up to 5,000 rows are scored and 100 returned.
  The key needs to be able to edit datasets.
- `search_documents`: the passages of a collection that best match a query.
- `ask_documents`: an answer written from a collection, with its sources.

Models and collections are named by name or id. For Claude Code, for
example:

```sh
claude mcp add --transport http mimir http://localhost:8080/mcp \
  --header "Authorization: Bearer mimir_..."
```

The server keeps no session: it answers POST only, and GET is refused with
a 405 as the transport allows.

gRPC runs over unencrypted HTTP/2 here; put a TLS proxy in front for
anything public.

### Health, metrics and request ids

- `GET /healthz` answers 200 while the process serves HTTP (a liveness
  probe; it checks nothing else).
- `GET /readyz` answers 200 when the database, and the log database when
  there is one, answer a ping within two seconds, 503 otherwise (a readiness
  probe). `grpc.health.v1.Health` reports the same, for the whole server and
  for each service.
- `GET /metrics` serves Prometheus metrics: `mimir_http_requests_total`,
  `mimir_http_errors_total` (5xx) and `mimir_http_request_duration_seconds`
  by method and route; `mimir_rpc_requests_total`, `mimir_rpc_errors_total`
  and `mimir_rpc_duration_seconds` by Connect/gRPC procedure and status
  code; the models, `mimir_models_loaded`, `mimir_model_cache_bytes`,
  `mimir_model_loads_total` and `mimir_model_load_seconds` by kind; the
  predictions, `mimir_predictions_total`, `mimir_prediction_batch_size`,
  `mimir_prediction_batch_seconds` and `mimir_prediction_queue_seconds`
  (how long a prediction waited for its batch) by engine; plus process
  metrics. Set `-metrics-token` (or `MIMIR_METRICS_TOKEN`) to
  require `Authorization: Bearer <token>`; without it anyone who can reach
  the port can read them, and the console warns at start when it listens
  beyond loopback.

### Helper models for faster chat

A language model can answer faster with a helper: a much smaller language
model of the same team (at most a quarter of its size, not a fine-tune)
that writes with the same tokens, such as Qwen 2.5 0.5B beside Qwen 2.5
7B. The helper guesses the next four tokens and the model checks them in
one run, keeping the ones it would have written itself, so answers are the
same as without it, only sooner. Upload the small model to the same team
and the server finds it. On a GPU, where checking four tokens costs about
as much as writing one, this is on by default. On processors it made a
1.5B model slower when version 0.7 was measured (15.3 tokens a second with
0.5B guessing, 19.5 alone), so it is off there; `-helper-models`
(`MIMIR_HELPER_MODELS`) is `auto` (the default), `on` or `off`.

### Batching predictions

Predictions to one model queue up and run together as one forward pass,
a row per request, when they arrive faster than the model answers them:
while the model is idle a request runs at once and alone, so a lone
request pays no latency for it, and a small model answers a batch of 32
in little more time than one request. `-predict-batch` (or
`MIMIR_PREDICT_BATCH`, default 32) is the most requests in one batch and
1 turns batching off; `-predict-batch-wait` (`MIMIR_PREDICT_BATCH_WAIT`,
default 0) makes a runner that found fewer than that waiting hold them
for up to that long for more, trading latency for bigger batches, for a
server whose throughput matters more than each request's time. The
batch sizes and waits show in the metrics above.
- Every response carries `X-Request-Id`: the caller's own when it sends a
  sensible one (up to 128 letters, digits and `-_.:+/=`), otherwise a new
  UUID. Log lines written while handling the request carry it as
  `request_id`.

### Tracing

The console, its workers and rented GPUs send OpenTelemetry traces when
an OTLP/HTTP collector is named with the standard variables (Jaeger,
Grafana Tempo, Honeycomb, Datadog and the OpenTelemetry Collector all
take them):

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://otel-collector:4318   # or ..._TRACES_ENDPOINT
OTEL_EXPORTER_OTLP_HEADERS="x-honeycomb-team=..."         # optional
OTEL_TRACES_SAMPLER_ARG=0.1                              # optional: keep 1 in 10
```

Each request is a span named by its method and route, continuing the
caller's trace when it sends a `traceparent` header; the response's
`Traceresponse` header names the trace. A prediction a worker answers
adds `worker predict` on the console and `predict on worker` on the
worker, in the same trace, and a training run is a trace of its own
(`training run`, then `train here`, `worker train` or `worker train
group`, and `train on worker` on each worker). Renting a GPU is a `rent
a GPU` span, and a rented GPU sends its own spans to the same collector
as `mimir-rented-gpu`, so the collector must be reachable from the
provider's network. Services are named `mimir-standalone`,
`mimir-console` and `mimir-worker` unless `OTEL_SERVICE_NAME` says
otherwise. With tracing on, log lines also carry `trace_id` and
`span_id`. `OTEL_SDK_DISABLED=true` turns it off.

### Webhooks

Under **Connect your apps** you can add a webhook: an address of yours
that mimir calls when a model is created, updated or deleted, when a
person is added or removed, or when a training run is queued, finishes or
fails. A webhook hears only its own team's events. Each call is a JSON
POST signed with the webhook's secret:

```
Mimir-Event: model.created
Mimir-Event-Id: <id>
Mimir-Delivery-Id: <id>
Mimir-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "<t>.<body>">
```

Failed calls are retried with backoff for about a day, and every attempt
shows in the webhook's history with a **Redeliver** button. Addresses on
private networks are refused unless the server runs with
`-allow-private-webhooks`.

## Console and workers

mimir-server comes in two parts, both in the same binary:

- **The console** (`-role=console`) is the web app and the API: people,
  teams, models, examples and the training queue. It runs no models itself.
- **Workers** (`-role=worker`) are the machines that run and teach the
  models for it: a bigger box, a GPU, or several.

The default, `-role=standalone`, is both in one process for a single
machine; it can take workers too. (`-role=server` still works as the old
name for `console`.)

Under **Settings → Workers**, **Add a worker** gives a token and the
command to run on that machine:

```sh
mimir-server -role=worker -server https://mimir.example.com -token mimirw_...
```

The worker connects out to the console (no ports to open on its side),
says what it can run, and shows as online. Weights travel to a worker once
per connection. A stopped worker's runs go back to the queue.

### Training machines and serving machines

Training is the heavy work: a run holds CPUs or a GPU for minutes, while a
prediction wants an answer in milliseconds. To keep one from slowing the
other, give each worker a job with `-tasks` (or `$MIMIR_WORKER_TASKS`):

- `-tasks all` (the default) takes predictions and training runs alike.
- `-tasks train` takes training runs only. The console sends it no
  predictions, and a model it trains is left on *Automatic*, so the
  serving workers answer it. Its page says **Teaches only**.
- `-tasks serve` answers predictions only. The console sends it no runs,
  and the teach wizard won't offer it. Its page says **Answers only**.

```sh
# on the GPU box
mimir-server -role=worker -tasks train -server https://mimir.example.com -token mimirw_...
# on each box that answers the API
mimir-server -role=worker -tasks serve -server https://mimir.example.com -token mimirw_...
```

No GPU of your own? Under **Settings → Workers**, **Rent a GPU for
training** has the console start a GPU on Modal, AWS EC2, Google Cloud,
RunPod, Lambda Cloud or Vast.ai when a training run waits that learns on
one, and remove it a few minutes after the last one; you pay only while
it runs. Boosted trees and fine-tunes of language models learn on a GPU;
the other types learn on the processor for now, so none is rented for
them. See
[Training on a rented GPU](docs/deploy.md#training-on-a-rented-gpu).

You can also decide this from the console, with no flag on the machine.
**Add a worker** asks **What should it do?** (*Teaches and answers*,
*Teaches only* or *Answers only*), and the worker takes that as soon as
it connects. Each worker's page under **Settings → Workers** has a
**What it takes** choice (*As started*, *Teaches and answers*, *Teaches
only*, *Answers only*) for changing it later, which applies at once
to a connected worker. Told to teach only, the models placed on it go back
to *Automatic*; told to answer only, the runs waiting for it do.

When a run finishes, the console hands the new weights to every worker
that answers for the model (and loads them itself when it answers)
before anyone asks, so the first prediction is as quick as the rest. A
worker keeps answering with the version it has until the new one is
loaded, so apps calling the API see no error and no pause when a model
is retrained. A worker that connects gets the models placed on it the
same way.

The console itself runs no models with `-role=console`, so the API stays
quick whatever the workers are doing. A `standalone` console answers
small models itself and, by default, trains runs no worker takes; the
**Training on this console** switch under **Settings → Workers** turns
that off so every run goes to a worker and training never shares the
machine the API is served from (`-train-here=false`, or
`MIMIR_TRAIN_HERE=false`, is the default before anyone has chosen). A run
with no worker to take it waits in the queue, and starts when one
connects.

### Where work runs

- **Each model has a "Runs on" choice** on its page: *Automatic* sends
  questions to the least busy worker that can run it, or pick one worker,
  such as the one with the GPU. A model on an offline worker answers with
  a clear "offline" error rather than moving elsewhere.
- **The teach wizard has a "Train on" choice.** A run placed on an offline
  worker waits for it without holding up other runs, and the model it
  makes runs on the same worker.
- Removing a worker puts its models and waiting runs back on Automatic.

### One run on several workers

A big run can be split between several smaller machines that teach.
Choose **Train each run on → Up to N workers** under **Settings →
Workers**; when at least two such workers are free, a run with no "Train
on" choice goes to as many as are free, up to N, and otherwise trains on
one as before. The run's page names every worker it trained on.

Every worker reads the whole dataset, so they all turn rows into numbers
the same way, then learns from its own share of the batches: with three
workers each takes every third batch, so an epoch takes a third of the
steps. Every 8 steps, and at the end of each epoch, the console averages
their weights and sends the average back, so they carry on from one
model. The first worker scores the model, reports progress and sends the
finished weights. If one worker drops out the others stop and the run goes
back in the queue, starting over; a split run keeps no checkpoints.

Measured on one machine with each worker a process of its own pinned to
one CPU, with the server as it was before it moved from Go to Rust:

| Run, 3 epochs | 1 worker | 2 workers | 3 workers |
| --- | --- | --- | --- |
| table-mlp, 200,000 rows: whole run | 8.4 s | 6.0 s (1.4×) | 5.2 s (1.6×) |
| table-mlp: an epoch | 2.1 s | 1.26 s (1.7×) | 0.88 s (2.4×) |
| photo-cnn, 2,000 photos: whole run | 15.0 s | 10.5 s (1.4×) | 8.3 s (1.8×) |

Accuracy stayed the same (98.9% and 98.8% on the table). The whole run
gains less than an epoch does because reading the dataset and scoring it
happen once per worker however many there are, so the longer the run,
the closer it gets to the per-epoch speed-up. Splitting a run makes it
faster; it doesn't make it smaller: each worker still holds the whole
model and dataset, about as much memory as one worker training alone.

The built-in model types train this way. A model type of your own takes
part when its `Train` says so with `in_groups` and averages its weights
with `run.group()`'s `mean`.

### GPUs

A server or worker on a machine with a GPU has its models compute there:
an NVIDIA card on Linux, with its driver and the CUDA 12 runtime compiler
(`libnvrtc.so.12`; cuBLAS is used when it is there), an AMD card on Linux
with ROCm, or the GPU of a Mac. The log says at start which one it uses,
or why one that is there can't be used. `-gpus -1` keeps to the processor.

These answer on the GPU: language models and their fine-tunes, models
that search text or photos by meaning or write down speech, and models
that come as a whole Mimir Model file. The others made here, from tables,
photos, sounds and text, answer on the processor.

These learn on it: fine-tunes of a language model, and boosted trees with
the types built on them, when the table has more than about 16,000 rows
to learn from and no category column. Everything else learns on the
processor for now, networks for photos, sounds, text and tables included.

A run uses one GPU, however many the machine has. To teach several runs
at once, start a worker for each GPU (with `CUDA_VISIBLE_DEVICES`).
Workers that share one run, as above, learn on their processors.

### Dashboards

**Settings → Workers** shows every worker as a card: a status light, CPU,
memory and storage bars, and tasks running, plus totals across them all.
A card turns amber when the machine is over 90% full, and a warning names
models or runs stuck on an offline worker.

Click a worker for its own page: live gauges, charts of CPU, memory,
storage and tasks over the last hour, day or week (one reading a minute,
kept for a week), what it is running now, what is placed on it, and how
it is connected.

### Keeping the link secure

- **Encrypted.** A worker refuses a plain `http://` console on another
  machine, and the console refuses unencrypted workers from other
  machines. Serve the console with TLS (`-tls-cert` and `-tls-key`, or
  `-tls-auto` to make a certificate in the data folder) or put it behind an
  https proxy listed in `-trusted-proxies`. For a private network you trust, `-insecure` on the worker
  and `-allow-plain-workers` on the console turn this off.
- **The worker checks the console.** When the console serves a
  certificate nobody vouches for (such as `-tls-auto`), tokens carry its
  key's fingerprint and the worker accepts only that key. Otherwise it
  checks the certificate the usual way.
- **The console checks the worker.** On its first connection a worker
  makes an Ed25519 key (kept in its data folder) and the console records
  it. Every connection after that must sign a fresh challenge with it, so
  a copied token is useless on another machine.
- **Tokens** are stored only as hashes and shown once. **New token** on a
  worker's page cuts the old one off and forgets the key, for a leaked
  token or a rebuilt machine. Joins, refusals, new addresses and new
  tokens go in the audit log and on the worker's page.

Workers authenticate with their token and key only; they never see
people's credentials.

### Your own model types

For a model type mimir can't build itself, such as one that calls your
own code or another library, write the model in Rust with the
[`mimir-worker`](rust/crates/mimir-worker/src/lib.rs) crate and run it as a
worker. **Build a model → Write your own model** walks through it:

1. **Describe it**: the name your code runs it under, what people send
   (a row of columns, a photo or a list of numbers) and what it answers
   (one of a few groups, a number, or a ranked list of a set number of
   items). This is `ModelService.SaveArchitecture`; the type then shows
   up wherever model types do.
2. **Write it**: the page gives a starting `src/main.rs` that implements
   `Predict`, and `Train` to teach it here, and runs a `Worker` that
   answers for that name:

   ```sh
   cargo new my-model && cd my-model
   cargo add mimir-worker --git https://github.com/gsoultan/mimir-server
   ```

3. **Connect it**: make a worker token and run it. The page waits and
   moves on when a worker running that type joins.
4. **Teach it or upload what you trained**: teaching sends the examples
   to that worker's `train`; an upload keeps the file as it is, with how
   many numbers the model reads and the answers it picks from.

Its models answer only on workers that run its code, even on a console
that runs models itself, and a ranked answer lists the type's number of
items, best first. A type can be changed by whoever described it or an
owner, and deleted once no model uses it.

## Settings

Owners find these under **Settings**; admins see their team's
**Audit log** and **Usage** there:

- **Alerts**: an email (SMTP) and/or Telegram message when a webhook keeps
  failing. Each has a test button.
- **Log retention**: how long audit events and webhook deliveries are kept.
  A cleanup runs every hour.
- **Database**: engine, server and audit log database (passwords hidden),
  size and counts, plus
  **Download a backup** (`GET /api/backup`, owners only): a consistent
  `pg_dump --format=custom` copy, restored with `pg_restore`. The server
  needs `pg_dump` on its `PATH` for this (same major version as the
  database or newer); without it the download fails with HTTP 501 and you
  run `pg_dump` yourself. Model weights live in the data folder; back that
  up too. Stored secrets are encrypted in the dump; restoring needs the
  same secret key.
- **Limits**: how many predictions each API key or person may make a minute,
  how many each person may make a month (all their keys together), and how
  many training runs each person may have waiting or learning at once. 0
  means no limit. Over a limit, calls fail with `resource_exhausted` (HTTP
  429) and a `Retry-After` header, and the message says when to try again.
- **Usage**: predictions per person and per key, month by month. Everyone
  sees their own use under **Connect your apps**.

## Develop

You need [Rust](https://rustup.rs), [Bun](https://bun.sh), and a container tool running (Apple's
[container](https://github.com/apple/container) on a Mac, Docker or
Podman) or a PostgreSQL database of your own. Then:

```sh
make dev        # or ./scripts/dev.sh
```

Open http://localhost:5173. The web app reloads as you edit it, and the
server rebuilds and restarts whenever a Rust file changes (a build
error is printed and the old server keeps running). Webhooks may point at
local addresses. Stop everything with Ctrl+C.

Without `MIMIR_DATABASE_URL`, the script starts PostgreSQL 16 in a
container (`mimir-dev-postgres` on port 55432) and stops it again
on Ctrl+C; the server creates its tables at start. To use a database of
your own, set `MIMIR_DATABASE_URL` to its PostgreSQL URL. Files go to
`data/dev` and the container's database to a volume, so both survive
restarts; `make dev-reset` deletes both to start over. On a Mac the
script uses Apple's container when its services are running (`container
system start`), and Docker or Podman otherwise. On Windows, run it in WSL.

| Setting | Default | What it does |
| --- | --- | --- |
| `MIMIR_DATABASE_URL` | a PostgreSQL container | The server's database |
| `MIMIR_DEV_DATA` | `./data/dev` | Data folder |
| `MIMIR_DEV_ADDR` | `localhost:8080` | Where the server listens |
| `MIMIR_DEV_ARGS` | | Extra server flags, such as `-role console` |
| `MIMIR_DEV_PG_PORT` | `55432` | Local port of the PostgreSQL container |
| `MIMIR_DEV_ENGINE` | the first one running | `container`, `docker` or `podman` |

Tests that need a database use the PostgreSQL database that
`MIMIR_TEST_DATABASE_URL` names. Make its tables once with
`mimir-server migrate -database-url … -secret-key-file …`; its role must be
allowed to create databases too, because some tests make one of their own
and drop it after. Without it those tests are skipped.

```sh
make test       # format, clippy, tests, web typecheck and unit tests
make gen        # regenerate the web app's API code after editing proto/
make wasm       # rebuild the browser runtime into web/dist/wasm
```

`make web` builds the browser runtime too. The Rust code of the API is
made from `proto/` whenever it is built. After changing the runtime, or
what models are made of, `node scripts/wasm-check.mjs web/dist/wasm` asks
it what the models kept with the tests answer; a browser has no threads,
files or clocks, which the other tests can't notice.

| Path | What's there |
| --- | --- |
| `rust/crates/mimir-server` | The server: accounts, models, datasets, training, solutions, documents, visits, the web app |
| `rust/crates/mimir-api` | The API, made from `proto/` |
| `rust/crates/mimir-store` | The tables (through [stormbreaker](https://github.com/gsoultan/stormbreaker)) |
| `rust/crates/mimir-arch` | Known model types |
| `rust/crates/mimir-data` | Turns a question by column name into the numbers a model reads |
| `rust/crates/mimir-training`, `mimir-teach` | The queue of runs, and teaching |
| `rust/crates/mimir-runtime` | Loads language, speech and photo models and runs them |
| `rust/crates/mimir-cluster`, `mimir-worker` | Workers and rented GPUs; the kit for model types of your own |
| `rust/crates/mimir-docs`, `mimir-visits` | Documents; visits and forecasts of orders |
| `rust/crates/mimir-device`, `mimir-wasm` | Models answering in the browser |
| `rust/crates/mimir-one`, `mimir-load` | A model packed to run on its own; the load tester |
| `web` | React 19, Mantine 9, TanStack Router and Query, Connect, PWA |

### The database schema

The tables are Rust structs in `rust/crates/mimir-store`, one per file.
Every query and every migration goes through
[stormbreaker](https://github.com/gsoultan/stormbreaker); the server runs
no statement of its own. At start it brings the database up to the
structs, in one transaction under an advisory lock, so several servers
starting together are safe, and refuses any plan that drops a table or a
column. `mimir-server migrate -check` lists what a start would change, and
`mimir-server migrate` makes the changes without starting.

## License

Free for personal and noncommercial use, nonprofits, and companies with
fewer than 100 people and under 1,000,000 USD in yearly revenue, under the
PolyForm Noncommercial and PolyForm Small Business licenses. Other use needs
a commercial license. See [LICENSING.md](LICENSING.md) and [LICENSE](LICENSE).
