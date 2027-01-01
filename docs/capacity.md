# Capacity of one console

How much one console takes, measured with `mimir-load` against the release
build of version 0.8 on one VM with 4 cores (Intel Xeon, 2.1 GHz) and 16 GB of
memory. PostgreSQL 16 with its default settings, the console's databases and
the load generator ran on the same machine, so every figure is what the console
gets while the others take part of the CPU. On a machine of its own it does
better. Timings on a cloud VM vary by up to 15% from one run to the next.

For **2 cores and 2 GB** the console was held to two of the cores and to 2 GB
of memory, with PostgreSQL and the load generator on the other two.

## Predictions

Two small image models for each of four teams (`mnist-mlp` and `mnist-cnn`),
asked with API keys over HTTP. Each caller asks its next question as soon as
the last one is answered:

| | callers at once | predictions a second | p50 | p99 | CPU | memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4 cores | 16 | 30,200 | 0.5 ms | 2.6 ms | 280% | 64 MB |
| | 64 | 35,300 | 1.7 ms | 5.7 ms | 292% | 107 MB |
| | 128 | 34,100 | 3.3 ms | 13 ms | 282% | 129 MB |
| | 256 | 39,500 | 6.1 ms | 16 ms | 295% | 149 MB |
| 2 cores, 2 GB | 16 | 21,200 | 0.7 ms | 1.8 ms | 193% | 66 MB |
| | 64 | 25,400 | 2.2 ms | 5.0 ms | 196% | 93 MB |
| | 128 | 24,700 | 5.0 ms | 8.8 ms | 196% | 109 MB |
| | 256 | 22,900 | 10 ms | 27 ms | 195% | 123 MB |

Two cores answer about **90 million predictions an hour**. The CPU is the
limit, so more callers only wait longer. The console asks the database nothing
for a key and a model it has seen in the last second, and it stores what was
asked and answered a thousand at a time. With 8 callers the p50 is 0.12 ms.

**Many teams.** 32 teams, each with an admin who looks at the models and runs
in the console every second, and 64 callers in all: 31,500 predictions a second
at a p99 of 7.7 ms, and a page of the console answered in 13 ms (p50) and 73 ms
(p99). The console took 126 MB.

## Training alongside requests

Teaching a table network (`table-mlp`, 20,000 rows, 18 columns) with nothing
else to do, the console goes through the table 10 times a second, and a run
takes about 5.5 seconds: it finds out how many times to go through the rows
while it holds some of them back, and then learns from all of them. It teaches
one model at a time and leaves the others in the queue; workers teach theirs
beside it.

Predictions go on while a model learns, because work that takes long keeps off
the threads that answer, and the two share the CPU. These ran beside one
another, with people looking at the console:

| | callers at once | predictions a second | p50 | p99 | the model goes through its rows in |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4 cores | 16 | 22,300 | 0.5 ms | 3.7 ms | 0.6 s |
| | 64 | 25,800 | 2.1 ms | 8.2 ms | 0.7 s |
| 2 cores, 2 GB | 16 | 18,400 | 0.7 ms | 4.9 ms | 0.2 s |
| | 64 | 23,400 | 2.3 ms | 7.9 ms | 0.2 s |

On the 4 cores PostgreSQL and the load generator run beside the console, and on
the 2 cores it is alone, so a pass takes less time there.

## Chat

A language model the size of TinyLlama 1.1B (22 layers, Q8_0, a file of 1.1 GB)
on 4 cores, with answers of 64 tokens:

| chats at once | tokens a second, all together | first word, p50 | whole answer, p50 |
| ---: | ---: | ---: | ---: |
| 1 | 25.6 | 0.3 s | 2.5 s |
| 2 | 22.4 | 0.4 s | 5.5 s |
| 4 | 25.6 | 1.2 s | 8.5 s |

This is the limit that matters most: one console suits a few people who chat
with a model of this size, not a chat product. Language models run on the
console itself, never on workers.

Up to four answers of a model are written at once, and the others wait their
turn. Each needs memory for what it has read, about 70 MB a chat for this
model, so chats that don't fit the memory together wait for one another too,
first come first served. What was read stays for the next turn as long as
nobody else needs the room: the second turn of a chat then reads only the new
message, and its first word came after 0.57 s instead of 1.05 s. OpenAI-style
answers count those tokens in `usage.prompt_tokens_details.cached_tokens`.

## Memory

| | memory of the console |
| --- | ---: |
| idle | 28 MB |
| predictions, 16 to 256 callers | 64 to 149 MB |
| teaching a table network | 58 to 66 MB |
| the 1.1 GB language model, one chat to four | 1.2 to 1.4 GB, of which 1.1 GB is the file |
| everything at once for half an hour | 150 to 240 MB |

The file of a model of 8 MB and more is mapped into memory rather than copied
there: the system reads the parts that are used, and takes them back when
another program needs the room. So a language model needs its size in memory to
be fast, but it doesn't count as the console's own. (On Windows it is read into
memory.) Memory that the console no longer needs goes back to the system.

Adding that model, a GGUF file of 1.1 GB, takes 3.4 seconds from the first byte
to a model that answers, and at most 18 MB of memory beside the file. One file
is converted at a time.

### How many rows a run learns from

A table is no longer limited by its file alone: before a run starts, the
console works out how much memory each type of model takes to learn from it,
and if the whole table doesn't fit, the run learns from as many of its rows as
do. Where you teach a model, the last step says so beforehand, with the types
that would learn from all of them. A run may use about two thirds of the
machine's memory. So many rows fit, of at most a million:

| a row has | model type | 1 GB | 2 GB | 4 GB | 8 GB |
| --- | --- | ---: | ---: | ---: | ---: |
| 10 numbers | any | 730,000 or more | all | all | all |
| 10 numbers and 4 columns of words, each with 20 different ones | boosted trees | 120,000 | 420,000 | all | all |
| | random forest | 140,000 | 460,000 | all | all |
| | network | 500,000 | all | all | all |
| | automatic | 59,000 | 260,000 | 690,000 | all |
| 10 numbers and 10 columns of words, each with 50 different ones | boosted trees | 19,000 | 56,000 | 150,000 | 370,000 |
| | random forest | 26,000 | 85,000 | 200,000 | 440,000 |
| | network | 89,000 | 230,000 | 510,000 | all |
| | automatic | 7,600 | 39,000 | 100,000 | 250,000 |

Workers that share a run each learn from a part, so together they learn from
more.

### Staying up when memory runs short

The console and every worker keep within a memory budget, so they slow down and
turn work away rather than run out and be killed. The budget is `-memory-limit`
(`$MIMIR_MEMORY_LIMIT`), such as `6GiB` or `75%`; without it, `$GOMEMLIMIT`
(which older setups may have), else 85% of the container's memory limit, else
85% of the machine's memory.

| memory in use | what happens |
| --- | --- |
| under 80% of the budget | everything runs |
| 80% (high) | half of the loaded models are let go, and so is most of what ended chats have read, the passages of every collection of documents but the one asked last, and the lists solutions read that no answer uses just then; no new training run starts here, and a worker this high is given none |
| 92% (critical) | all loaded models but the last used are let go, and the passages of all collections, which the next question reads again; added documents wait to be read; training goes on with less memory for each step: a batch that no longer fits runs in smaller pieces that add up to the same step; no new model is loaded ("try again in a minute"), large uploads wait where they are, and loaded models keep answering; a chat that needs more memory than is left waits for up to 30 seconds, and is then asked to try again in a minute |

A level is left 5 points under where it starts. Before one starts, the console
first gives back what it holds without using it. A run plans to use at most 80%
of the budget, and its steps get by with a fifth of it while memory is
critical. Only if memory stays critical for a full minute even so is a run
stopped: it goes back in the queue and resumes from its checkpoint after a
minute's wait. After three such stops it fails with an explanation rather than
starting over for ever.

Whatever the console sends to a worker, such as a run with its rows or a model,
is in the console's memory once until it has left, and counts against the
budget. A run or a new model is sent only while it fits under 80%, and a model
that someone is asking under 92%; workers that share a run get it one after
another where there isn't room for all at once. Where there is no room, the
console first lets go of what it only keeps for later: what ended chats have
read, lists that no solution uses just then, and the passages of every
collection but the one asked last. A run there is still no room for waits in
the queue. It fails with an explanation if it could never fit. If there was no
room for half an hour in which nothing else trained, the console teaches it
itself where training is on there and the run doesn't need a worker, and
otherwise it fails with an explanation.

You can watch it in `/metrics` (`mimir_memory_used_bytes`,
`mimir_memory_limit_bytes`, `mimir_memory_pressure`), in `/readyz`, which stays
200 but adds a `memory:` line, in the logs, on each worker's card, and by
alert: owners hear when the console turns critical, at most once an hour.

A fault in one request, prediction, training run, webhook or background loop
fails only that piece of work: it is logged with its place in the code, counted
in `mimir_panics_recovered_total`, and the console carries on. A worker that
loses its link reconnects with backoff, and a run it was training goes back in
the queue. The same worker resumes it from its checkpoint, another starts it
again, and it fails after losing its worker three times.

## Database connections and storage

The console had at most 26 connections to its database open, with the audit log
in the same one: up to 16 for the calls, and the rest for what works in the
background. PostgreSQL's default of 100 is plenty.

What takes room in the database is the answers that are kept to tell how good a
model is in use: about 370 bytes for each prediction, for 30 days. A million
predictions a day come to 11 GB. Up to 20,000 answers are stored every five
seconds. Above 4,000 predictions a second for more than a few seconds, the
others are answered and counted all the same, but nobody can say later whether
they were right.

## Everything at once, for half an hour

Four workers on the same machine joined the console, two that teach and two
that answer. Then, for 30 minutes, all of this ran at once:

- 16 callers asking 8 image models (4 teams), and 4 more asking the models that
  the runs below had just made, each as fast as it got its answers;
- two training runs at all times (`table-mlp`, 20,000 rows), each split between
  two workers, the next starting as one ended, and the oldest model deleted
  once there were more than 10;
- two models that keep learning from a database table, which grew by 200 rows a
  minute;
- a script that went through the rest of the console again and again: tables
  made, taught, scored and deleted, solutions, visit forecasts and plans,
  documents read and asked about by a small language model, backups, and broken
  requests, which have to be refused;
- every 3 minutes a worker killed without warning and started again.

| | |
| --- | --- |
| predictions | 27.8 million, 15,400 a second; p50 0.8 ms, p99 7.5 ms; none failed |
| training runs | 516 split between workers, and about 1,000 smaller ones of the script; none failed |
| a whole split run | p50 6 s, longest 18 s |
| workers killed | 9; the runs they had went back to the queue and finished |
| memory of the console | 150 to 240 MB, going up and down; 151 MB a minute after the load |
| memory of a worker | 54 to 66 MB for one that teaches, 15 MB for one that answers |
| memory of PostgreSQL's connections | 180 to 195 MB |
| connections to the database | at most 26 |
| stopping it | 0.1 s |

## What limits a console, in order

1. **Language models.** The CPU has to go through the whole model for every
   word, and they run on the console itself. More cores help, and so does a
   smaller model.
2. **The CPU, for predictions.** They grow with the cores.
3. **The CPU, for training.** One run at a time on the console; workers add
   more.

PostgreSQL, the connections to it and the number of teams were not limits at
these loads.

## Compared with the Go server

The same loads on the same machine against the last version written in Go:

| | Go | Rust |
| --- | ---: | ---: |
| predictions a second, 4 cores, 16 callers | 12,900, p99 6.0 ms | 30,200, p99 2.6 ms |
| predictions a second, 4 cores, 64 callers | 14,400, p99 17 ms | 35,300, p99 5.7 ms |
| predictions a second, 2 cores and 2 GB, 64 callers | 10,800, p99 22 ms | 25,400, p99 5.0 ms |
| the same while a model learns | 9,100, p99 24 ms | 23,400, p99 7.9 ms |
| 32 teams, 64 callers and 32 people in the console | 12,500 a second, pages in 7 ms | 31,500 a second, pages in 13 ms |
| times through the table a second, teaching alone | 2.9 | 10 |
| a whole run of that | 11 s | 5.5 s |
| tokens a second, one chat with the 1.1 GB model | 17.6 | 25.6 |
| memory, idle | 52 MB | 28 MB |
| most memory, predictions on 2 cores and 2 GB | 238 MB | 123 MB |
| most memory, with the 1.1 GB model | 1,734 MB | 1,396 MB |

## Running it again

`cargo build --release -p mimir-load` in `rust/` builds the load tester.

```sh
MIMIR_SETUP_TOKEN=loadtest-setup-token-123 ./bin/mimir-server -data /tmp/d \
  -database-url 'postgres://...' -max-model-mb 2048
./rust/target/release/mimir-load -setup-token loadtest-setup-token-123 \
  -teams 4 -predict 2 -train 2 -lm model.gguf -chat 4 -duration 90s
```

`-predict` is the number of callers for each team and model, so this is 16.
Later runs against the same server reuse its teams, models and language model.
`-h` lists what can be set; a count of 0 leaves that part out.

The half hour above starts its own workers from the same program, and needs
something to add rows to the table that the keep-learning runs read (here a
loop that adds 100 rows every 30 seconds):

```sh
./bin/mimir-server -data /tmp/d -database-url 'postgres://...'
./rust/target/release/mimir-load -setup-token loadtest-setup-token-123 \
  -teams 4 -predict 2 -worker-bin ./bin/mimir-server -train-workers 2 \
  -serve-workers 2 -group 2 -train 2 -churn -train-epochs 5 \
  -predict-trained 4 -keep-learning 2 -keep-new-rows 1000 \
  -source-dsn 'postgres://...' -source-query 'select * from rows' \
  -kill-every 3m -report-every 5m -duration 30m
```

`-report-every` prints each stretch on its own, which is where memory or
waiting times that creep up show.