# Changelog

## Unreleased

### Many gigabytes of photos from storage

- **The server reads photos and sounds from S3-compatible storage in the
  background.** A folder, or one ZIP of any size, becomes a dataset without
  passing through your computer, and you can close the page meanwhile. Before, it
  took up to 200 MB, and the request had to last until all of it was there.
- **Photos that come to more than 1 GB are made smaller on the way**, as your
  browser does, so that as many as a dataset holds fit. Of more than 30,000 each
  folder keeps its share.
- **You see how far it is, and can stop it.** When the storage is away or busy
  for a moment, mimir asks again by itself.
- In the API: `FetchExamples`, `GetFetch` and `StopFetch`.

### ZIPs of photos and sounds of up to 1 GB

- **The limit is 1 GB, up from 200 MB**, for photos, photos with a table or
  with boxes, and sounds.
- **The server's memory stays small.** It reads large ZIPs from the disk, also
  while you move, add or sort photos and while a model learns from them.
- **A model learns from all of them, however little memory there is.** What
  doesn't fit in memory goes to the disk while it learns, in place of being left
  out. With 30,000 photos on a server with 2 GB it learned from all of them
  rather than about 10,400, and took 794 MB of memory rather than 1,827 MB.
- **Send photos as they are** when every dot counts, such as for tiny defects:
  when they come to more than 200 MB, your browser still makes them smaller, and
  one button sends them whole instead.
- **More photos fit.** So many photos that even the small ones come to more than
  200 MB were refused, and now work.
- **A newer file for a model** goes in parts too, with its progress shown, and
  large photos in it are made smaller the same way. In the API, `RenewExamples`
  takes an `upload`.
- A file the server's disk has no room for is refused before it is sent.

### A new look, in eight steps

- **Every model is made in the same eight steps**, whatever it learns from:
  collect, clean, split, prepare, train, evaluate, serve, monitor. Each step is
  one page with one question, filled in already, so **Next** is always fine.
- **New model** asks what you have: your data, photos or sounds, text, or
  nothing yet. Databases, files and other apps can be mixed.
- **Home shows where you stopped**, what is worth a look and your newest
  models, each one press away.
- **Find** (Ctrl K) finds every model, dataset, solution and part of mimir, by
  what it is for or by the name experts use.
- **Text is checked before it teaches**: type examples in or bring a table, a
  document or JSON Lines, and mimir shows what is worth fixing first.
- **The menu is narrow, and opens wide** when you want it. On a phone it sits
  at the bottom.
- **Everything fits**, from a 360 pixel phone to a wide screen, in English and
  Indonesian, light and dark. Nothing that was there before is gone.

### A smooth update from 0.7.1, the last version in Go

- **Tried in every way you can take**: the **Update now** button, the Linux
  packages on Debian, AlmaLinux, Alpine and Arch, and a new image. A 0.7.1 with
  61 models of every kind was updated each time. Everybody stayed signed in,
  nothing was lost, a model that was learning went on, and mimir was away for
  0.2 to 0.4 seconds, or about a second in a container. [What to do and what to
  expect](docs/rust.md#moving-from-the-go-server).
- **It stays on the new version.** Stopping it three times within its first
  minute brought 0.7.1 back, which can't start with a database that the new
  version changed. Now the new one stays.
- **The packages ask nothing.** The `.deb` asked which settings file to keep if
  you had changed yours, and stopped halfway when nobody was there to answer.
  Your file stays as it is, and the package says which command starts the new
  version.
- **The server isn't taken for started too soon.** It used to listen for a
  moment to see whether its address is free, and a proxy that came by just then
  was cut off.
- The Helm chart is for this version (it still named 0.4.1) and says how to
  update.

### A lost connection no longer starts an upload over

- **Models, photos, sounds and tables are sent in parts of 8 MB.** When the
  connection drops, mimir waits for it, tries again by itself and goes on from
  the last part that came. It does so after a restart of the server too.
- **You see how far it is**, also for photos and tables, and can stop it.
- **From an app**, send files with any client for [tus](https://tus.io), and
  name the upload in `CreateModel`, `CreateDataset` or `AddMedia`.
- The server writes each part to the disk as it comes, and a dataset takes that
  file as its own, so a large one is never in the server's memory whole to
  be saved.

### A gigabyte of photos works

- **Pick a folder or a ZIP of photos of any size up to 30,000 of them.** When
  they come to more than 200 MB, your browser makes them smaller before it
  sends them, and shows how far it is. 550 phone photos of 1,047 MB became 72 MB
  in 48 seconds. Before, mimir said no to them.
- **The model learns about as well.** Two kinds learned from 2,900 photos of
  flowers, as they were and made smaller, and were then shown 770 others.
  `photo-pretrained` got 92.2% of them right after the photos as they were and
  90.9% after the smaller ones; `photo-cnn` got 63.5% and 64.3%. Luck alone
  makes differences of this size.
- The longer side of each photo becomes 1,024 dots, which is still more than
  any model looks at. Photos that come to less than 200 MB are sent as they are,
  so for tiny defects, pick fewer of them.
- It works on the teach page and for **Add photos**. Photos with boxes are sent
  as they are, since the boxes are in dots of the photo.

### Things in photos are found and outlined far better

- **More of them are found.** mimir learned from some photos of a set and was
  asked about the others, which it never saw. This many of 100 came out right
  (mean average precision at an overlap of half):

  | Photos to learn from | Before | `find-things` | `find-pretrained` |
  | --- | ---: | ---: | ---: |
  | 110 of people in a street | 47 | 81 | 85 |
  | 292 of blood cells | 52 | 88 | 88 |
  | 600 of safety gear | 6 | 15 | 21 |
  | 30 of people in a street | | 41 | 80 |
  | 50 of blood cells | | 85 | 86 |

  Boxes sit closer to the things, too: averaged over overlaps from half to
  nearly whole, people went from 13 to 35 and 40, blood cells from 24 to 54
  and 50. A photo of many things can now have 100 boxes, where it had 20 at
  most.
- **Outlines fit better.** They overlap the real ones of people by 63 of 100
  (62 before) and of lumps in ultrasound photos by 56 (39 before), and
  `outline-pretrained` comes to 74 and 59.
- **Two new kinds start from a ready-made network, and need fewer photos.**
  `find-pretrained` and `outline-pretrained` start from the same ResNet-18 as
  `photo-pretrained`, which the machine that teaches downloads once; the teach
  page shows where it comes from and its license. They are the recommended kinds
  for fewer than 300 photos.
- `find-things` is a network of another shape now, which also looks at the finer
  details of a photo, learns from every dot around the middle of a thing and
  sees photos at 192 by 192 in place of 128 by 128. They are shown mirrored,
  nearer and further away while it learns. Teaching takes about as long as it
  did.
- Models taught before stay as they are and still answer.
- The API: the kinds `find-pretrained` and `outline-pretrained`, and a finder
  answers with up to 100 `boxes`.

### The ResNet that starts from nothing learns much better

- **More photos come out right.** `photo-resnet` now takes steps a tenth the
  size. Taught as before it knew 60% of 500 satellite photos it never saw, and
  now 71%; of 400 flowers it knew 52%, and now 66%. Teaching takes as long as
  it did.
- It was the only one to gain. Other steps and batch sizes were tried on the
  other photo networks and on those for tables, and none did better on examples
  they never saw than the usual ones, which stay.
- A rate typed in under *Expert settings* counts as before.
- The API: `learning_rate` in `Architecture`.

### Photo models take a quarter of the room

- **A photo model of 45 MB is now 11 MB.** A network whose file comes to a
  megabyte or more is kept with 8 bits for each weight in place of 32. It
  downloads sooner onto someone's device and into the pack that runs on its
  own, and each version takes less room on the server.
- **It answers as well.** Six models were asked 500 satellite photos or up to
  1,020 photos of flowers they never saw. In 8 bits at most 0.4 points fewer
  came out right (81.1% for 81.5%), and once 0.2 points more. Every run checks
  this on the examples it held back, and keeps a network as it is when more
  than half a point of them would come out wrong. The score in the report is
  that of the model as it is kept.
- Models made before stay as they are. An app with a copy of the browser
  runtime of its own needs the new one to read these models.

### Small folders of photos are learned too, and copies don't flatter the score

- **Learn the small folders as well as the big ones.** A model taught with 290
  photos of rivers and 15 of highways said "river" to nearly everything. Each
  photo or sound of a small folder can now count for more. The ready-made
  network then found 53 of 100 new highways, where it had found 1, and 90 of
  100 rivers in place of all of them.
- It is on by itself when one folder has five times as many as another, and the
  teach page says so. For a table, rows of the rarer answers are made up
  instead, as before.
- **A photo that looks almost the same as one the model learned from isn't
  scored any more.** Saved twice, or taken a moment later, it only tests the
  model's memory. With 154 of 1,020 photos of flowers saved twice the score came
  out 6 points too high, and is now the same as without them. The run's report
  says how many there were. When most photos look alike, as from a camera that
  never moves, they all count.
- The API: `balance` in `TrainingSettings` for photos and sounds, and
  `counts_rarer` in `Architecture`.

### Add photos, and sort them with mimir's help

Photos straight from a phone or a camera aren't in folders, and a model learns
from nothing else. Now a heap of them can be saved as it is, and mimir helps
to sort it.

- **Add photos** or sounds to a dataset you have, from a ZIP or a folder. What
  is there already isn't added twice, and a new folder can be one on purpose
  or be taken apart again.
- **Name the kinds and answer a few questions.** mimir asks about the photos
  it knows least about and guesses where the others belong. Those it is sure
  of go in together, after a look at the ones most likely to be wrong.
- **Far fewer taps than photos:** 139 for 400 photos of 10 flowers, none of
  them in a wrong folder, and 941 for 2,996 from a satellite, with 4 in a
  wrong one. Each step can be undone.
- Photos that are all in one folder can be taken out and sorted as well.
- The API: `DatasetService.AddMedia` and `SortMedia`, and `no_folder` in
  `MoveMediaRequest`.

### A table's codes and IDs are read for what they are

- **Long codes that come back**, such as a `sales_person_id` of
  `0191d2c5-ff2b-7659-959b-799f262dedb8`, were called "text, about 5 words".
  Up to 200 of them are now read as one of a few values, like a name, and
  more are called codes. Models taught before answer as they did.
- **An ID that comes back**, such as the `customer_id` of someone who orders
  again, was said to only tell rows apart once there were over 1,000. The
  check now says in about how many rows each one is, and that it knows which
  rows belong together.
- **Nearly the answer.** A number that goes up and down with the answer, such
  as a `total_amount` the answer is a part of, gets a warning.
- Dates and sentences that are never the same aren't called IDs any more, and
  the columns a model learns from are counted without the IDs.
- The API: `values` and `codes` in `ColumnCheck`.

### Hear when photos or sounds stop looking like the examples

A camera gets dirty, a light breaks or a microphone is changed, and a model
goes on answering, only worse. The model's page and an alert now say so for
models of photos and sounds, as they did for tables.

- **In plain words, with what to check first:** "Darker than the examples: 14%
  on average, against 40%. Check the light." It watches how light, colourful,
  tinted and sharp photos are and how much contrast they have, and how loud,
  high and silent sounds are.
- **Less sure than at first.** When something turns up that the model doesn't
  know, its answers become less sure. The last week's are weighed against
  the first ones it gave.
- **Tried with four models on 19,600 photos** of flowers and from a satellite.
  Of the 23 ways of spoiling photos that cost a model 10 or more points it
  warned of 22. Good photos raised no warning, not even when nine in ten were
  of one kind.
- **Nothing to set up, and photos aren't kept:** a few numbers stay with each
  answer. Answers from before this version have none, so the first check
  waits for 100 new ones.
- The API: `of`, `way`, `was` and `now` in `DataChange`.

### Check your writing before a language model learns from it

**Check the writing first**, where you fine-tune a language model, looks
through your examples and says what is worth fixing. Saved texts under
**Datasets** have the same page.

- **It finds** questions with different answers, repeated examples, answers
  that are empty or stop halfway, and private details: email addresses, phone
  numbers, card numbers and Indonesian identity numbers (NIK).
- **Show them** lists the examples behind each. One button fixes one thing,
  **Fix them all** the lot, and each can be taken back: the file is kept as it
  came.
- **Your own phone number stays.** What many of the answers give, such as the
  shop's address, isn't hidden with the customers' details unless you ask.
- Tried on 93,000 public questions and answers: of 15,011 answers written by
  people it called 11 cut off. 50,000 examples take it under two seconds.
- The API: `text` in `DataProfile`, `examples` in `ListDatasetRows`, and
  `FixDataset` takes text datasets.

### Find photos in the wrong folder

**Check the folders**, on the page of a dataset of photos, looks at every
photo and asks about the ones that seem out of place. Wrong answers teach a
model wrong things, and nobody looks through a thousand photos by hand.

- **One question at a time:** "Is this rose or tulip?", with a typical photo
  of each beside it. Tap the right one: the photo moves there, or stays and
  isn't asked about again. Undo takes it back.
- **Before teaching, and without a model of your own.** The ready-made
  network that photo models can start from looks at the photos on your own
  server. It is downloaded once, 47 MB.
- With 5 in 100 photos put in a wrong folder on purpose, it found 90 in 100
  of them among 700 photos of 10 kinds of flowers and asked about no other.
  Among 2,996 photos from a satellite it found 85 in 100 and asked about 22
  others; among 2,040 of 102 kinds of flowers, 94 in 100 and 48 others.
- When the folders can't be told apart by looking, it says so instead of
  guessing.
- The API: `DatasetService.FindMisplaced`, and `stay` in `MoveMedia`.

### Photos checked for cropping and resizing mistakes

How photos are cut and shrunk decides what a photo model can see, so
mimir now checks it for you.

- **On upload,** a photos or boxes ZIP is checked for photos smaller than
  48 pixels a side (blown up and blurred), photos that aren't square (a
  picture classifier reads the middle square, so their ends are cut off,
  and the note says how much), and photos taken at very different sizes.
- **Boxes in the wrong pixels** are caught: boxes past the edge of their
  photo, boxes drawn on a phone photo as saved on its side rather than the
  right way up, and boxes that all lie in the top left, as boxes drawn on a
  shrunk copy do.
- **When you ask,** the photo is shown as the model reads it: the ends a
  picture classifier cuts off are darkened, with how much of the photo that
  is. A model that looks closely says the size of its pieces.
- The API: `Model.piece`.

### Find photos that are almost the same

A dataset of photos now says when some of them look almost the same: saved
twice, made smaller or brighter, or taken a moment later. A model tested on
a copy of a photo it learned from seems better than it is.

- **Look at them side by side, and keep the best of each** with one button,
  or tap the ones to leave out. Undo brings them back.
- **The same photo in two folders is a question:** "Is this cat or dog?"
  Tap the right one and the other is left out.
- It compares the details of the photos, not their bytes. Among 2,040
  photos of flowers and 2,996 from a satellite it found two pairs, both the
  same flower twice, and no two different ones. It finds at least 89 of 100
  copies that were saved again, made half as large, brighter, or cut a
  little. When most photos look alike, as from a camera that never moves, it
  says that this can be fine.
- **Too much of one answer.** An upload, and the dataset's page, say when one
  folder has five times as many photos or sounds as another.
- The API: `FindAlike`, and `copies` in `MoveMedia`.

### Move a photo to the right folder

A dataset of photos or sounds now opens like a folder on your computer, so
one in the wrong folder can be put right in mimir, without making a new ZIP.

- **Open a folder, tap the photos that don't belong, pick where they go.**
  That can be another folder, a new one, or nowhere: a blurry photo can be
  left out. All the photos of a folder can be picked at once. Sounds work
  the same way, and can be played first.
- **Nothing is lost.** Undo takes back the last step, and each photo keeps a
  note of the folder it came from, so it can be put back at any time. The
  ones you moved and the ones you left out each have a list of their own.
- **A newer ZIP keeps your moves.** When new photos are added to the
  dataset, the ones you already moved stay where you put them.
- Models taught before stay as they are; teach again to use the change.
- It is all kept inside the dataset's own file, so nothing changes in the
  database, and older workers read it too.
- The API: `ListMedia` and `MoveMedia`.

### Good photo models from few photos

A new model type, **Picture classifier (ready-made start)**
(`photo-pretrained`), starts from a network that already knows how things
look rather than from nothing, so it needs far fewer photos. On photos no
run saw, taught with the usual settings:

| Photos | Ready-made start | Picture classifier (ResNet) | Picture classifier |
| :--- | ---: | ---: | ---: |
| 10 kinds of flowers, 30 photos of each | 98% right | 46% | 43% |
| 10 kinds of land from a satellite, 50 of each | 91% right | 60% | 47% |
| 102 kinds of flowers, 10 of each | 81% right | 17% | 9% |

It teaches about as fast as the ResNet: a minute for the 300 flowers on 4
processors.

- **Recommended for few photos.** With fewer than 300 photos of each answer
  the teach page picks it first; the other kinds are one click away.
- **It is downloaded on first use,** not shipped with mimir: 47 MB from
  huggingface.co, by the machine that teaches, which checks its SHA-256
  and keeps it. A machine without internet says where to put the file.
- **Its license is shown first.** The teach page says who made it, under
  which license it comes and what it learned from, with links.
- It reads photos at 160 by 160 pixels rather than 48 by 48, so it can't
  look closely as well, and its models are 45 MB.
- The API: `Architecture.starts_from`.

### Small defects in big photos

Picture classifiers can now **look closely**: each photo is cut into
pieces at full detail, overlapping by half, instead of the whole photo
shrunk to 48 by 48 pixels, where a scratch a few pixels wide disappears.

- **Teach it on photos with boxes.** Upload photos and a boxes.csv, as for
  "Find things", and pick a picture classifier. The pieces with a box
  learn what the box says; the rest of each photo learns to be "normal".
  Rows with an empty `what` add photos with nothing wrong. The piece size
  fits the boxes, or you set it.
- **Draw the boxes in mimir.** No boxes.csv? "Draw the boxes here" on the
  teach page lets you pick photos and drag a box over each defect; a photo
  with no box counts as one with nothing wrong.
- **Or on folders,** with "Look closely" under the teaching settings, for
  things that fill much of a photo.
- **The answer says where.** A photo is as far from normal as its least
  normal piece, and the answer has boxes around the pieces that show
  something, drawn on the photo in the Ask panel.
- A photo's pieces are all learned from or all kept aside for scoring, so
  the score is of photos the model never saw. Teaching takes up to 64
  pieces of each photo; answering looks at every piece, which takes longer
  on big photos.
- The API: `TrainingSettings.look_closely`, and `PredictResponse.boxes`
  for such a model.

### Learn from good photos only

A new model type, **Spot the odd photo** (`odd-photo`), learns what good
looks like from good photos alone and says whether a new one is normal or
odd: a scratch, a stain or a missing part it has never seen. Flaws are
often too rare to collect, and this needs none.

- **One folder of good photos is enough.** A photos ZIP with a single
  folder can now be uploaded; only this model type learns from it. Folders
  of bad photos beside one named `normal` or `good` are optional: they are
  never learned from, only used to check the model and to pick where odd
  begins.
- **How it works.** A small convolutional autoencoder, trained from
  scratch, squeezes each photo through a narrow middle and draws it again.
  It draws good photos well and anything else badly. A photo's oddness is
  its worst 8 by 8 window of error, so a small flaw counts as much as a big
  one. Good photos kept aside set where odd begins.
- **With Look closely, or on photos with boxes,** it works piece by piece
  and the answer boxes the pieces least like the good photos.
- Answers are the chance of `normal` and of `odd`, so they read like any
  picture classifier's.

### The server is written in Rust

The console, its workers, `mimir-one` and the browser runtime are now one
Rust program each, on ferrostat, kinetio, stormbreaker, dbio and beerus.
There is no Go left.

- **Update as you always do.** Flags, environment variables, the
  configuration file, the data folder, the secret key, the API, webhooks
  and workers' tokens are the same. The first start brings the database of
  any earlier version up to date and keeps every row. Make a backup before
  you update: going back to an older version means restoring it.
- **Trained models keep working** and give the same answers, up to rounding
  in the last digits. Workers of the versions before still link to the
  server, and the new ones to a server of the versions before.
- **Phone photos the right way up.** A phone saves a photo as its sensor saw
  it, often on its side, with a note of how it was held. Models taught from
  now on learn from photos turned by that note and are asked about them so,
  and every dot of a large photo counts when it is made small. A photo model
  taught before is shown photos as it learned them: teach it again to have
  this too.
- **Faster and smaller.** On the same computer it answers more than twice as
  many predictions a second as 0.7.1, trains twice as fast and starts in half
  the memory. [capacity.md](docs/capacity.md) has the measurements.
- **Solutions with long lists answer at once.** A list that a solution looks
  things up in is read once and kept in memory, not read again for every
  question an app asks.
- **Harder to bring down.** Small files and requests that unpack to gigabytes
  are refused, large uploads take turns, and a document, training run, scoring,
  visit plan or run of a solution that the server goes down with again and
  again is left alone, instead of taking it down at every start.
- **Large tables and photo sets on small servers.** A run of any model type
  learns from as many rows, photos or sounds as fit the server's memory, where a
  large table or a large photo network could take it down before. The last step
  of teaching says how many rows that is and which types would learn from all of
  them, and when a server is too small for a type of photo model at all. The run
  says how many it left out, and why it failed when it did, in a plain sentence.
- **Files from Excel.** "CSV UTF-8" files and tables with semicolons are read
  everywhere a table is taken, also in ZIPs of photos. A fix to a column works
  when its name in the file has a space beside it. Workers of 0.7.1 and before
  can't read such lists in ZIPs of photos with boxes or masks: update them too.
- **Backups** no longer fail when something is deleted while one is made. What
  you restore rents no GPUs until you turn that on again, so that a trial copy
  leaves your console's machines alone.
- **In Docker**, give it time to finish when it is stopped:
  `docker run --stop-timeout 60`, or `stop_grace_period: 60s` in a compose file.
- **Not there any more:** SQLite files as a source of rows, training one
  run on several GPUs at once, and the Go package for workers with your own
  kinds of model, whose place the crate `mimir-worker` takes. Networks for
  photos, sounds, text and tables learn on the processor for now; boosted
  trees and fine-tunes of language models still use a GPU. Requests sent
  compressed are refused, so that a small one can't fill the memory.
- [What changed for people who ran the Go server](docs/rust.md#moving-from-the-go-server)
  has the rest.

### Models that score well but do poorly in use

A model can score well when taught and much worse once it answers real
questions. mimir now does more to catch that, and to put it right:

- **Scored on the latest rows.** A table's only date column now says when
  each row happened even when its name doesn't look like a time, and on
  the last step of teaching **When each row happened** lets you pick the
  column, kept with the dataset. With one, the model is scored on the
  latest rows, as it will be used; without, the data check says the rows
  are scored at random.
- **Number columns that give the answer away.** A number column that
  alone sorts a yes-or-no answer almost every time (days until a ticket closed
  beside whether it closed), or moves with a number answer almost on a
  straight line, is now flagged like a category column that does. Teaching
  waits until you tick that you checked such columns, and *Stop teaching
  when the data has a serious problem* refuses the run.
- **The gap in use.** The model's page says how many points above or
  below its score when taught it is this week, and says plainly when no
  app sends answers back, so how often it is right in use is unknown.
- **Taught again on its own.** *Teach it again on its own when it gets
  worse* has a model whose accuracy drops, or whose questions change a
  lot, fetch its database rows again or add its checked answers, and
  learn from them: at most once a week, live only if it does at least as
  well.
- **A pass over more rows is compared fairly.** Which rows are kept aside
  used to depend on how many there were, so the version that answers was
  scored on rows it had learned from, and a better pass could be refused for
  good. Now it depends on what a row holds, or in a table with dates on which
  rows are the latest, as before. Models taught before are held to their own
  score once. A network starts from scratch when the version before knows some
  of the rows the new one is scored on, so the first pass after this update
  takes longer for some.
- **Empty cells that a fix filled in** keep their value when more rows come.
- **Fair across groups** asks only rows the model never learned from, and says
  so when there are none.
- **Benchmarks tell who knows the answers.** A model taught before a benchmark
  was made has seen most of its rows. Its score is now marked, has no place and
  is never the best until you teach it again, for which the same file will do.
  Copies of a benchmark's table leave its rows out too.
- **Teaching a model its checked answers** works for examples with fixes.
- **The rows kept aside choose nothing.** They used to pick the pass a
  network kept and whether boosted trees or a network won, and were then
  scored on, so the score came out a little better than in use. Those
  choices now go by some of the rows it learns from, held back for them; a
  small table's model then learns once more from those too, and one of up to
  500 photos or sounds goes over all of them a little longer. Average and
  spread, which numbers are put on one scale with, also come from the rows
  it learns from alone. Scores can come out a little lower than before for
  the same model: they are nearer to what it does in use.
- **Small sets of photos and sounds learn much better.** What a network
  learns goes by its steps, and a few photos make few steps a pass. Fewer
  than 600 photos or sounds are now gone over up to four times as often as
  before. Taught with 100 photos of stripes, the picture classifier tells
  86% of new ones right instead of 41%, and with 200 it is 91% instead of
  52%, in a second or two. The sound classifier tells 90% right after 150
  sounds instead of 67%. The teach page shows the passes, and the expert
  settings change them.
- **Keep rows of the same one together.** When a table has several rows of
  one customer, machine or patient, pick that column on the last step of
  teaching: all rows of each are then kept aside or all learned from, so the
  model is scored on customers it never met.
  `TrainingSettings.keep_together` in the API.
- **As sure as it is right.** A model that picks a category turns its
  chances up or down so that of the answers it is 80% sure of, about 80% are
  right. The run's page says when it had to. Networks, and most other table
  models taught on up to 20,000 rows, do this; the answer itself stays the
  same. Models taught before do so once taught again.

### Table networks train until they stop improving

A table network used to train for exactly 10 passes. On some tables that
stopped it well short of what it could learn, and on others it went on
learning the rows by heart. It now trains for up to 40 passes and stops
once some rows held back from it have gone 8 passes without doing better,
then keeps the pass that did best, as PyTorch and Keras users usually set
theirs up. Its learning rate halves each time those rows go 3 passes
without doing better, and still eases off over the run. A number of
passes you set yourself is still the most it trains. On 15 public
datasets it did better than before on 10 and worse on 5, and takes about
3 times as long to train.

### Recommendations say why they came out empty

A recommendation from similar customers could finish with no rows and
no reason. It now says why, on the result and the preview:

- **The list of who bought what has no column to match on.** When
  *Share the same* is, say, country, but the order lines have no country,
  each customer was only compared with the other customers in the
  solution's own rows, so one customer on its own got nothing. It now
  says to add the column to that list or stop matching on it.
- **Nobody got a recommendation**, and how many customers had no one
  like them to compare with, already had everything the others have, or
  got nothing because no item reached the *at least % have it* share.

### Say what a worker does when you add it

**Add a worker** now asks **What should it do?**: *Teaches and answers*,
*Teaches only* or *Answers only*. The worker takes that as soon as it
connects, so there's no `-tasks` flag to set on the machine, and the
token dialog says what it will do. Worker cards show the choice too, and
the cards and pages now use the same three names.

### More accurate tables, networks and text

Found by scoring every table model against XGBoost, LightGBM,
scikit-learn, PyTorch and TensorFlow on public datasets, on rows none of
them learned from.

- **Nearest neighbours no longer let rare categories decide.** A
  category column is a set of 0/1 columns; scaling them like numbers made
  a rare category's column huge, so one mismatch outweighed every other
  column. They are left as 0 and 1 now, as scikit-learn's usual recipe
  does. On credit-g the AUC went from 0.70 to 0.81.
- **A network keeps its best pass.** When a network starts to
  overfit, the model kept is the one from the pass with the lowest loss
  on the rows kept aside, not the last one. The chart still shows every
  pass, and the run's score is that of the one kept. On credit-g the table
  network's log loss went from 1.36 to 0.51.
- **Text is read into 1,024 numbers per column instead of 128**, so
  fewer words share a number (up to 2,048 across all text columns).
  On the SMS spam set, accuracy rose from about 94-95% to about 97-98%.
  Models taught before keep reading text the way they learned it.

### Models taught on a worker answer from tables with text

A model taught on a worker from a table with a text column could not
answer: every question came back with "Send 1151 numbers; got 255". The
server and the worker did not tell each other how wide the text was. They
do now, and models already taught that way answer again without teaching
them anew. Update the workers along with the server.

### Workers behind Cloudflare

A worker pointed at a console behind Cloudflare kept reconnecting with
"HTTP status 505 HTTP Version Not Supported": Cloudflare passes requests
on to the console over HTTP/1.1, and a worker's link needed HTTP/2 all
the way. When the console turns HTTP/2 down that way, the worker now
links with a WebSocket instead, which Cloudflare and other proxies that
speak HTTP/1.1 pass, and keeps to it. Update the console and the workers
together. [The deploy guide](docs/deploy.md#1-install) says what an
older worker can do meanwhile.

### Smaller fixes to data checks

- An order number that repeats on each of the order's lines is read as an
  ID, not as text, when it is a UUID.
- **Profile** no longer calls dear things' prices "a code for no value".
  A value is one only when it is all nines, or stands alone far from the
  rest.
- A worker that only answers is no longer offered a guess of how long
  teaching on it would take.
- **Use from your app** shows a date in a date column's example.

### History models keep a network when it does better

A model made **From a history** now teaches boosted trees and a neural
network on the same examples, and keeps the one with the lower error on
the latest of the dates it learns from, which neither saw. The run's
**How it learns** card shows how both did. It also no longer learns from
the id or the date a row is described on, only from what the past says:
a model that did would remember one shop in one month. On the 1,115
Rossmann shops, the next month's sales came out 4.5% off instead of
10.5%. An amount still never comes out below 0. Both are also on the
teach page, as *Boosted trees or a network* (`table-either`,
`number-either`). A run split between several workers teaches the trees
alone.

### Recommendations go by how often, not how many

A **Recommend** model counted pieces, so a customer who once bought 1,000
napkins looked like someone who only wants napkins. It now goes by how
often someone picked an item, and by the amount only in a table with one
row per person and item. On two years of real shop orders, 35% of
customers bought one of its ten new suggestions within a month; it was
22%, less than for simply suggesting the most popular products (23%).
Its score hides the last *new* item each person picked, by date when the
table has one; hiding a repeat purchase made every score look worse than
it was.

### Bigger history files

**From a history** and a solution's list now take files up to 256 MB, as
datasets do. A solution's other lists, such as who bought what, hold up to
1,000,000 rows, up from 100,000. They stopped at 16 MB, so the daily sales of a chain of
shops were turned away.

### Which rows a model learns from, said plainly

Some rows were left out of training without a word. Now each one is
counted, and two of them can be changed.

- **Rows used, on every run.** A run's Scores tab says how many rows the
  model learned from, and how many were left out and why: left out of a
  big query's sample, no answer, kept for a benchmark, too many for the
  server's memory, kept aside to score it, and the 10% held back to know
  when to stop. Runs from before show it once taught again.
- **Learn from every row at the end.** A new switch when teaching a
  table model: once it is scored on the rows kept aside, it learns once
  more from all of them, so none go unused. The scores stay the ones from
  before. Not for runs split between workers.
- **Datasets from a query say when they are a sample.** A query that
  gives more rows than a model learns from at once keeps a sample, as
  before; the dataset's page now says how many of how many and how they
  were picked, and so does each refresh.
- **Order forecasts no longer stop at the first 1,000,000 rows.** A
  query that gave more kept the first million in whatever order the
  database sent them, which could drop the newest orders. Now it keeps
  the newest, of every customer, with the visits starting on the same
  day, and the forecast's page says so.
- store: datasets.sample and training_jobs.learn_all (storm migrations
  0051 and 0052).

### Data is read the way people write it

New data, from a file, a query or a bucket, is now put in plain form when
it comes in, and mimir remembers how each column was written.

- **Numbers.** `1.250.000`, `1.250,50`, `Rp 1.250.000`, `$40`, `(500)`
  and `12%` are numbers. Whether `1.250` is a thousand or one and a
  quarter is read from the rest of the column and the file; when that
  doesn't tell, *Look at your data* shows how it was read.
- **Dates.** `31/12/2026`, `31-12-2026`, `31 Desember 2026`, `20261231`
  and the day numbers Excel keeps are dates. The day comes before the
  month unless the column shows otherwise.
- **Files.** Semicolons, tabs and bars between the cells work as commas
  do, and so does Excel's `sep=;` line.
- **Yes and no.** `ya` and `tidak` work in any capitals. In a history,
  the average of a yes or no column is the share of yes, and a condition
  on `yes` also finds `ya`, `true` and `1`.
- **Unknown is not zero, or no.** `NULL`, `N/A`, `-` and the like count
  as empty. A number or yes or no column that is often empty tells the
  model so, and such a question can be left open when asking. An average
  over no rows is empty instead of 0.
- **Models and datasets from before read as they did.** They learned from
  numbers read the old way, so nothing they answer changes. Bring the
  data again as a new dataset, or build the history again, to have it
  read the new way. A list scored with an
  older model gains only the new separators.

### Models from a history: clearer picks, reasons and amounts

- **mimir no longer picks a row id as who a history is about.** An
  order, invoice or reading id comes back on one row, or a few lines of
  one order, so it has no history. The column a history is about now
  needs at least two rows per id on average, and one with more values
  than are counted is never it. Orders with an `order_id` and a
  `customer_id` are now read as each customer's history.
- **The reason names every history.** Next to the main rows it says, for
  each other history such as visits or payments, how many there were
  lately, how many each counted clue keeps ("2 where outcome is no
  order") and the last one. When the question counts only some rows,
  such as one product, the reason counts those.
- **How much and how many are taught for many zeros.** Many ids have
  nothing in the days ahead, so these models now use the boosted trees
  made for counts and amounts that are often 0. Ids that stopped get an
  amount near 0 instead of one their own chance says they won't reach,
  and on the example orders the amount was off by less (848,456 instead
  of 906,110).
- **An amount says what it beats.** Its page shows how far off always
  guessing the average is, on the same weeks.
- **A history added on the first step gets its clue.** Visits or payments
  added after the orders came from the first page start with a count of
  their rows, as when they are all added together.
- **Days between two dates.** A clue can now be the days from one date
  column to another on each row, such as from a due date to a payment
  date, or from opened to closed: averaged, added up, or the highest or
  lowest, below 0 when the second date comes first. A row counts only
  once both dates have passed, so a ticket still open on a past date
  doesn't tell the model when it will close.
- **Moving a clue to another history keeps its condition.** The column is
  kept when that history has it, else picked again.
- **Deleting a model from a history deletes the models it taught.** They
  no longer stay on Models and in solutions' pickers under its name.

### Look at your data: easier to read

- **One row of facts, then what matters.** The figures along the top share
  one panel, panels are white with soft boxes inside, and each picture
  is as large as what it says.
- **The cycle of a history, in pictures.** For any history of customers,
  machines, patients or accounts:
  - *How long until they come back* shows the usual time between two rows
    and how soon 8 in 10 return.
  - *Where each one is now* counts who is on time, due about now, late,
    gone quiet or too new to tell, each against its own usual time.
  - *How many are active each month* shows who had rows, who was new and
    who went quiet after that month, against the same month a year before
    when there is one.
  - *Time of year* shows the busy and slow months against a usual one,
    once every month of the year has been seen, and says when some were
    seen only once.
- **Columns are a list, not cards.** Each line says what is in the column,
  such as "Drinks 69%, Snacks 20%" or "35,000 to 6,145,000, half are
  under 628,000", with a small picture, and mentions empty cells only
  when there are some. A wide table shows 12 columns first.

### Solutions

- **No Chance × Amount for an amount that already counts the chance.**
  When the amount comes from a model from a history, Put together says
  it is already the expected amount instead of offering to multiply.
- **A percent condition starts at the 50% it shows.** Before, the slider
  showed 50% but was empty until moved, and Next stayed off.

### Read a database only a worker can reach

- **A database on a private network the console can't reach is read
  through a worker on that network.** Turn on **Read databases on its
  network** on the worker's page in the console (no flag or restart on
  the worker), and pick it under **Who connects to it** on the
  PostgreSQL or MySQL connection. Tables, previews, the query builder,
  datasets, keep-learning and scoring all read through it; the worker
  only needs outbound internet.
- **Several workers can read one database.** The least busy one
  connected reads; one that drops part way hands the read to the next,
  which starts over. With none connected a read waits 30 seconds and
  then says so; it never hangs.
- **The rows can train anywhere.** They reach the console in chunks as
  the database gives them, and a run on them trains on any worker, a
  rented GPU or several workers together, on that network or not.
- A worker that only reads data needs no models, and the console now
  welcomes a worker before it hands it any task.

### One dataset per question, kept fresh and reused

- **A model from your history keeps one dataset.** Before, each time such
  a model learned it saved a new copy of its examples, named with the
  day, so the Datasets page filled up with look-alikes. Now it has one
  dataset named after the model, built again from the history each time
  it learns. Refresh now on the dataset's page builds it again without
  teaching. Models, solutions and scored lists that pick it read the
  newest rows.
- **Runs keep what they learned from.** A run learns from a version of
  the dataset: its rows as they were when the run started. Versions are
  listed on the dataset's page, with the run that learned from each, and
  go once no run needs them. A refresh never changes what a run learned
  from.
- **Older copies are tidied up.** At start, the copies a model from a
  history saved before become versions of its new dataset, and copies
  nothing uses any more are deleted. Datasets of your own are left alone.
- **A clearer Datasets page.** Each row says where its rows come from,
  what uses it (the first one, then "+ N more", which lists them all)
  and when its rows were last read. A dataset's page groups what uses it,
  shows its versions, and has Use it, to teach a model, build a solution
  or score a list from it.
- API: Dataset.version_of and versions; GetDatasetResponse.versions,
  version_uses, history_model_id and history_model_name; RefreshDataset
  builds a history dataset again. store: datasets.version_of and
  forecast_id (storm migration 0050).

### Standard JSON for a solution's API

- **A second, standard API under /api/v2/solutions.** Every key is
  camelCase, as in protobuf's JSON and the rest of mimir's APIs ("Next
  Order amount" is nextOrderAmount, sales_person_id is salesPersonId), and values are
  typed: numbers as numbers, yes or no as true or false, an empty cell as
  null. Rows come under data, what each key is (its name for people, its
  type, where it comes from and which one is the answer) under fields,
  and the run under meta. An error is {"error": {"code", "message",
  "status"}}. It looks up one id (GET .../results/{key}), gives the
  newest or one run's whole result (GET .../results,
  .../runs/{run}/results) and answers rows now (POST .../answers). The
  first API under /api/solutions stays as it was.
- **You pick what the API gives.** A Fields tab in Try the API turns each
  column on or off, renames its key and sets its type. Mimir only
  suggests: a column that repeats another, such as a plan's Person when
  it is the rows' sales_person_name, and a column that looks like yes or
  no (only yes and no, or only 0 and 1 with a name like has_ or is_).
  Nothing changes until you save, and Keep hides a suggestion. Results
  and downloads keep every column.
- **Try the API reads like a table.** Numbers get separators (96,170,512
  in English, 96.170.512 in Indonesian), yes or no read as Yes and No,
  and dates as dates. Results tables give separators from 1,000 up.

### Build your own, redesigned

- **Set it on the left, see it on the right.** All four steps now have two
  equal halves: what to set, and a preview of your first 20 rows that
  follows every change. Each setting is one line that says in plain words
  what it is set to, and opens when you want to change it.
- **Every kind of result has its own preview:** bars for a ranked list and
  a summary, each person's days (and a map) for a plan, a card for each
  customer's recommendations, a trend for a timeline, and so on for all
  nine.
- **Names instead of ids.** The builder finds the column with the names,
  such as customer_name for customer_id, and shows those. You can pick
  another. Long ids are cut short in results; hover to see one whole.
- **Lists with many columns stay readable.** The preview shows a name and
  up to three values; open a row to see the rest, or see every column in
  the full table.
- **More room.** The sidebar folds to icons while you build, and comes
  back as it was after.

### Recommend what similar customers nearby have, with no model

- **Recommendations from what similar ones have.** In step 4 of Build your
  own, Recommendations can now count instead of reading a model's
  answer: for each customer, the products that customers of the same
  kind (such as the same customer_category) within N km buy and they
  don't yet, best first. Give it your customer list and a list of who
  bought what, such as order lines. With a quantity column each pick
  says how much the others usually take an order. N can be one number
  or each customer's own column, such as radius_km; with nobody that
  close, it compares with everyone similar and says so.
- **Distances are exact great-circle km.** Latitude and longitude are
  read as maps write them, decimal commas and N/S/E/W included, and a
  run whose latitude and longitude look swapped says so instead of
  measuring wrong.
- **The builder goes on to step 4 without a question,** since this result
  needs no model. Step 2 says so.
- **Look up an id shows a customer's recommendations as a card,** not as
  rows cut off in the middle.

### Try the API answers without setup or a new run

- **Per id looks up any result.** A result made with no id column picked
  is looked up by its columns that name ids (customer_id, machine id),
  the first that holds the id asked for. No new run is needed.
- **Per row always gives the row's answers.** The per row API answers
  every row it is sent. When a whole run would leave a row out (a keep
  step, or a looked-up list with no row for it), the answers still come
  back, and the row says why.

### Try the API works again for every solution

- **Per id works when no id column was picked.** When every question asks
  about the same column (customer_id for a model from a history), that
  column is the result's id, so `GET /api/solutions/{id}/results/{key}`
  and the Per id tab work without picking one in step 4. Run the solution
  once to get a result an app can look up.
- **Per row no longer leaves out the row it was sent.** A keep step that
  compares with the whole list ("in the top 20%", "above the average")
  can't judge a row sent alone, so the per row API skips those steps and
  answers the row. Keep steps with a fixed limit still apply.

### One row for each id when a solution runs on a history

- **A solution run on a log (orders, readings) no longer repeats each id.**
  When every question is a model from a history, its answers depend on
  the id alone, so a customer on 30 rows used to come back 30 times with
  the same answers, ranked 1, 2, 3 and so on. Now each id is asked about
  once, on its last row, and the result, its download and the per id API
  (`GET /api/solutions/{id}/results/{key}`) give it once. Run the
  solution again to replace a result made before.

### A profile of any table dataset

- **Datasets have a Profile next to their rows.** It works for any table,
  not only orders: a few key numbers, **Worth a look**, how the rows move
  over time, what goes with the answer, and a card for each column with
  its spread or most common values. Pick a column for its details.
- **mimir tells a history from a table.** A table with a date column and
  an ID that repeats (customer_id, machine_id) is read as a history: it
  gets the usual time between rows, the things with the most rows and
  the ones gone quiet, plus rows by day of the week and hour of the day.
- **Worth a look** finds a column that gives the answer away, repeated
  rows, stretches with no rows, things gone quiet, rows slowing down or
  picking up, a short last week, codes like −999 among numbers, one value
  written several ways ("Jakarta", "jakarta"), mostly empty columns,
  columns that never change, days that never have rows and dates in the
  future.
- **`DatasetService.ProfileDataset`** returns the profile. It is worked
  out from the stored rows when asked and isn't saved, so nothing in the
  database changes.

### Delete several datasets at once, and see a forecast's queries

- **Tick datasets on the Datasets page and delete them together.** Each
  row has a checkbox, with "Select all shown" above the list. One
  confirmation lists the picked datasets and what else changes, the same
  way deleting one does. A dataset a run is learning from right now
  can't be ticked. Only datasets in view are deleted, so a search never
  removes one out of sight.
- **`DatasetService.DeleteDatasets`** deletes up to 500 datasets in one
  call. Each goes on its own, so one that can't go yet doesn't stop the
  rest; the answer lists the ones deleted and why the others stayed.
- **A forecast's tables show the queries they came from.** When an order
  forecast or a model from a history reads from a database, the page of
  a table it saved now shows the database and each query, as a table
  read from a query already did. `GetDataset` returns them as
  `made_from_queries` and `made_from_driver`.

### Tree models answer far faster, and XGBoost is a model type

- **mimir v0.4.9.** The server uses the latest mimir.
- **Tree models answer 5 to 28 times faster.** Boosted trees, random
  forests and isolation forests now answer by walking their trees on the
  CPU, as mimir's `tree.Model.Predict` does, instead of through tensor
  operations: one question to a two-class model takes about 7 µs instead
  of 100 µs, and 50,000 rows about 80 ms instead of 2.3 s. The answers
  are the same. Models already taught get it when they load; nothing
  needs teaching again.
- **XGBoost is offered when you pick a model type.** XGBoost and XGBoost
  for a number (`table-xgboost`, `number-xgboost`) teach boosted trees
  with XGBoost's own default settings (learning rate 0.3, trees 6 deep,
  an L2 penalty of 1, 255 bins), with categories, column rules and early
  stopping as boosted trees have.

### Solutions read their list from a query

- **A solution's list can come from a database or a web API.** Step 1 of
  Build your own has a third way to bring the list, From a database:
  pick a saved connection and write (or pick) the query, or the path for
  a web API, as when teaching a model. The list is read again every time
  the solution runs, so it always answers about the rows as they are
  then. The connection lists the solution as reading through it, and a
  changed password reaches it.
- **Step 1 says what the list is for.** Its hint now explains that the
  models already learned, and that this is the rows to answer about now.
  "One of your datasets" is now "A table already here", with a line on
  what such a table is, and the tables an order forecast makes to teach
  its own models are no longer offered there (`made_for` on datasets).

### Hardening

- A panic while answering a row, scoring a list, running a solution,
  planning visits, explaining an answer, scoring a benchmark, warming a
  model or building a search index no longer stops the whole server: the
  row or job fails with a message, and the panic is logged and counted.
- **Email alerts can't hang.** An SMTP server that accepts the connection
  and then goes quiet used to hold the sender, such as the solution
  runner reporting a failure, forever. Each email now has 30 seconds.
- **Sign-in floods use far less memory.** Password checks take turns, as
  many at once as there are CPUs: 200 sign-ins at once peaked at 3.7 GB
  and now at 0.2 GB, and finish sooner.
- **Solutions that ask solutions can't multiply without end.** A solution
  may reach at most 10,000 questions per row through the solutions it
  asks, counted before anything is planned, so a solution past it is
  refused at once; its own questions stay unlimited. Each model and
  solution a plan names is read once.
- **Faster predictions with API keys.** A key that just signed a call in
  is trusted for 2 seconds instead of read again on every call: about
  48% more predictions per second. Revoking a key, or changing or
  disabling its owner, takes effect at once on that server.
- Order histories that solutions use are read once for callers that ask
  together, and dropped from memory once stale.
- Web build dependencies updated past known advisories.

### Kubernetes

- A **Helm chart** (`deploy/helm/mimir`): the console with its data
  volume, probes and an optional ingress and ServiceMonitor, and pools of
  workers (answering and training by default) that share one token and
  key and scale on CPU with a HorizontalPodAutoscaler. The keys it makes
  are kept across upgrades. CI lints and renders it and checks it
  against Kubernetes' schemas.

### Tracing

- **OpenTelemetry traces** across the console, workers and rented GPUs,
  sent over OTLP/HTTP when `OTEL_EXPORTER_OTLP_ENDPOINT` is set: a span
  per request (continuing a caller's `traceparent`), the worker that
  answered a prediction or trained a run in the same trace, renting a
  GPU, and `trace_id` on log lines. See README, Tracing.

### Known answers and test questions

- **Known answers** (model page → Settings): answers a business already
  knows for some questions, such as "customer 1042 is always VIP". A
  question whose fields match one gets it at once, without asking the
  model, from every version and trial; Predict says which one with
  `known_answer_id`. Each counts how often it was used. They take effect
  as soon as they are saved, with no retraining. API: `ListKnownAnswers`,
  `SaveKnownAnswer`, `DeleteKnownAnswer`.
- **Test questions** (model page → Versions): questions with the answer
  people expect. **Run them now** shows how the version answering now
  does on each. A version keep-learning makes that gets fewer of them
  right than the version answering then is kept aside, and is neither put
  live nor tried on part of the questions. API: `ListTestQuestions`,
  `SaveTestQuestion`, `DeleteTestQuestion`, `RunTestQuestions`.
- Fixed: a keep-learning pass trained here was compared with itself
  rather than with the version answering then, because it learned in the
  bytes of that version's weights; the earlier version is now read again
  before it is scored.

### Fairness, a model report and a review queue

- **Fair across groups** on a table model's page: how often it is right
  for each group of a column you pick (region, branch, age band), on the
  rows kept aside when it was taught, with a warning when a group does
  much worse.
- A one-page **Model report** to print or save as a PDF: what it does,
  what it learned from, scores with their ranges, groups, changed
  questions and limits.
- A **review queue** for unsure answers: answers under a percent sure you
  set wait on the model's **Check answers** tab to be confirmed or
  corrected, which counts as feedback, and **Teach it these answers**
  adds every checked answer to its examples and starts a pass.

### Recordings and photos

- Documents collections take **recordings** (WAV, MP3, and in the web app
  M4A, OGG, WebM and FLAC too) once a speech to text model is chosen for
  them: it writes them down, and their passages are searched and answer
  questions like a document's, saying when they were said. Click a
  recording to read the transcript and play it from any passage.
- **Photo collections**: add photos and find them by describing them, or
  sort them all into labels you type, without teaching a model first.
  `SortPhotos`, `GetThumbnails` and `GetDocumentFile` in the API.
- The OpenAI-compatible API serves **`/v1/audio/transcriptions`** and
  **`/v1/audio/translations`** (json, text, verbose_json, srt and vtt).
- Speech to text reads MP3 as well as WAV everywhere.

### Connections

- A **Connections** menu: databases (PostgreSQL, MySQL, SQLite), storage
  (Cloudflare R2, AWS S3, other S3-compatible) and web APIs are set up
  once, with plain fields instead of a connection string, tested, and
  picked wherever data is read. **New** beside each picker makes one in
  place and saves it under Connections. Each connection lists what reads
  through it, and a changed password reaches all of them at once.
  Connection strings typed in before are moved into saved connections
  when the server starts.
- Rows can be read from a **web API** (JSON or CSV, with an API key,
  bearer token or user and password), for teaching and scoring.
- A **query builder**: pick a table, columns, a linked table, conditions
  and how many rows, or write SQL. **How fast it is** plans the query
  and suggests indexes to copy for a database admin, naming columns,
  leaving out rows with no answer and reading only recent rows.

### Four more kinds of problem

- **Learn from a few answers** (`few-answers`): for a table where only
  some rows have an answer. Boosted trees label the unanswered rows they
  are surest of and learn again, for up to five rounds; answered rows
  kept aside pick how many rounds help. Offered only when some rows have
  no answer. Template: Sort tickets from a few sorted by hand.
- **Who to target** (`who-to-target`): uplift from a past campaign, one
  model with the action and one without; answers how much the action
  changes a yes/no chance or a number, with both sides. The action column
  is found by name (got_coupon, contacted, treated, or a test and control
  group). Goal on Build a model, and template Who to send a coupon to.
- **Ratings on a scale** (`rating-scale`): answers that come in an
  order, numbers or words like low, medium, high (English and
  Indonesian scales), with near steps likelier than far ones. Offered
  only when the answers are a known scale. Template: Stars a customer
  will give.
- **Spot unusual days** (`unusual-days`): how unusual a value is on a
  day, per series, against a seasonal robust baseline, with the usual
  value and range. Goal on Build a model. Models that answer several
  numbers can now be scored a whole list at a time from the web app, so
  a history can be scored to list every unusual day.
- Training results for model types scored by ranking (look-alike,
  several answers, discount, time until, who to target) now say so,
  rather than "gets N of 100 right"; a range says how many fell inside.
### Six more kinds of problem

- **Several numbers at once** (`several-numbers`): answers more than one
  number about a row from one question, like a shipment's cost, CO2 and
  days, with boosted trees for each. The extra columns are a new run
  setting, `TrainingSettings.also` (at most 8); a template can preset
  them (`Template.also`). Database: training jobs gain `also`
  (migration 0028, through storm). Template: Shipment cost, CO2 and days.
- **Put in order** (`put-in-order`): learns to put the rows of a list in
  order, best first, like search results, from how good each turned out
  and a column naming the list (search_id, session, shortlist). Scored
  by NDCG over the first ten rows of lists it didn't learn from.
  Template: Order products on a search page.
- **Draw your rows on a map** (`map-rows`): puts every row on a flat map
  so alike rows fall together, names each side by the columns that move
  a row that way and colours the dots by the column that separates them
  most. New report kind `map` (`RunReport.spots`, `across`, `up`, `tag`,
  `shown`).
- **What the text is about** (`text-topics`): finds the 2 to 10 topics a
  column of text keeps coming back to, with no answers to learn from,
  names each by its commonest words, and says how much a new text is
  about each.
- **Pull details out of text** (`pull-details`): pulls details like an
  order number, an email address and an amount out of a column of text,
  from columns that hold each as the text writes it. It learns how each
  is written and the words around it, and says when a text doesn't hold
  one. Questions are answered on the server (`PredictResponse.details`,
  with where each is in the text), a whole file can be scored, and MCP
  tools return them too. Template: Order details from customer
  messages.
- **Outline it in a photo** (`outline-things`): outlines each kind of
  thing in a photo pixel by pixel, like a crack or a damp patch on a
  wall, and says how much of the photo each covers. A U-Net learns it
  from photos zipped with a `masks/` folder, a picture of the same name
  for each with every kind of thing painted in its own colour, and a
  `labels.csv` (colour, what) naming the colours. Masks of the wrong size
  or with an unnamed colour are refused with the file's name. Scored by
  how much its outlines overlap the real ones on photos it didn't learn
  from (intersection over union, leaving out the background).
  `PredictResponse.outline` holds the outline and each thing's share.

### Would more examples help?

- **Find out** on a finished run's page teaches its model again in the
  background on parts of its examples (10 or 11 more times) and shows
  three pictures: the score as it learns from 10% to 100% of the
  examples, with a band for how far each score could be off and a plain
  answer on whether more rows would help; **Is the score steady?**, from
  five splits each keeping a different fifth aside; and, for a network,
  **Which setting works best**, the score after each pass with a button
  to teach it again with the best number of passes. The run and its model
  don't change.
- It runs as a background run on this server or a worker, can be stopped,
  and isn't listed among the runs. Models that learn from a table, photos
  or sounds can be studied; groupings, forecasts, finding things in
  photos and language models can't.
- API: `TrainingService.StartStudy` and `GetStudy`, `RunReport.study`,
  `TrainingSettings.study` (for workers). Database: training jobs gain
  `study_of` (migration 0027, through storm).

### Best next step: plan ahead from a history

- **Best next step** (`plan-ahead`), a new model type, learns from a
  history of journeys (each customer's offers, calls and reminders in
  turn, and what each brought) which step to take next to bring the most
  over the steps that follow, not just at once. It is offline
  reinforcement learning: fitted Q-iteration with boosted trees, never
  favoring a step seldom tried in situations like the one asked about.
- Its run page says what following it would likely have brought on
  journeys it didn't learn from, against what was done, with a range;
  the run report's new `plan_*` fields carry the same.
- A ready-made template, **Keep a subscriber all year**, and the data
  check suggests it for tables with a who, a when, an action and an
  outcome.

### Say yes more or less readily

- **Answer with X%:** a yes/no model's cut-off picture under Look closer
  now has a button to make the model say that answer whenever its chance
  is at least X%, after a check that says what changes and what it would
  have done on the examples scored. **Back to the likelier answer** undoes
  it, there or on the model's settings, which show the cut-off it answers
  by.
- It holds everywhere the model answers: `Predict`, scoring a list,
  trials, explaining an answer and copies in browsers, which download it
  again when it changes. Chances are unchanged.
- API: `ModelService.SetModelCutoff`, and `Model.cutoff`. Database: models
  gain `cutoff_label` and `cutoff_percent` (migration 0025, through
  storm).

### Look closer: pictures of how a model behaves

- **A Look closer tab** on a run's report, and on a benchmark score, next to
  the scores. Each picture opens with one plain sentence about this model.
- **Models that pick a label:** where it gets mixed up (what it said for each
  real answer), whether its chances are honest, how well it tells an answer
  apart from the rest (with a "when it says X, is it right?" view), a cut-off
  slider for yes/no models with live counts and the best balance, and how
  the answers are spread between what it learned from and what it was
  scored on. A picker chooses which answer the pictures are about.
- **Models that answer a number:** where it misses and which way, how close
  it gets (half within, 8 in 10 within, 19 in 20 within) and misses by range
  of the real answer, with the range it does worst on called out.
- Each picture saves as an SVG. Works on phones, in dark mode and in
  Indonesian.
- The scorer now keeps, for label models with up to 30 labels, each label's
  examples by the chance given in 1% steps, an AUC per label and how many of
  each label it learned from; a number model's 200 kept guesses are now a
  fair random sample instead of the first 200. All of it lives in the run
  report already stored, so there is no database change. Runs scored before
  this show the pictures they can and say what teaching again adds.

### Reachable from a tunnel, set up in the browser

- **Packages listen on every interface.** The .deb, .rpm, Arch and Alpine
  packages listen on `:8080` instead of `127.0.0.1:8080`, so a tunnel
  (such as cloudflared) or proxy on another machine reaches first-run
  setup with nothing to edit. Setup still needs its one-time token, and
  everything after it a sign-in.
- **`$MIMIR_ADDR`** sets `-addr`, so the address is one line in the env
  file.
- **A Server step in first-run setup** sets the listen address and the
  tunnel or proxy to trust (`-trusted-proxies`), saved in `mimir.json`.
  A new address takes effect as setup finishes, with no restart. `-addr`
  and `$MIMIR_ADDR` still win; proxies from both places are trusted.

### PostgreSQL through caduceus

- The server now reaches its own database through caduceus, a PostgreSQL
  driver with no dependencies, by way of storm's caduceus adapter. That
  covers queries, transactions, startup migrations, upgrade plans and the
  empty-database check before a restore. The server moves to storm v2,
  which runs on caduceus only, so pgx is no longer a dependency at all.
- A PostgreSQL data source ("learn from a database") connects through
  caduceus too, still read-only and still checked against this server's
  own database before each connection. The CSV it produces is unchanged.
  MySQL and SQLite sources keep their own drivers.
- `pool_max_conns`, `pool_max_conn_lifetime` and `pool_max_conn_idle_time`
  in the database URL work as before. `pool_min_conns` and
  `pool_health_check_period` are still accepted but no longer do anything:
  connections open as they are needed, and each one is checked as it is
  handed out.

### Another model type

- **Spot the odd one by its neighbors** (`odd-one-local`): the local
  outlier factor, which flags a row just outside a tight group even when
  another group is loosely spread. Scores 0 to 1 like Spot the odd one.
- mimir moves to v0.4.4, which has it (gsoultan/mimir#48).

### More templates in every category

- 34 new templates, from 59 to 93, with at least four new ones in each
  line of business: Manufacturing (job time, breakdown within N days,
  scrap range, kind of repair), Quality control (coating and bottle-fill
  photos, lots likely to get complaints, sorting inspection notes), B2B
  (trial to paying, days until a deal closes), B2C (carts left, returns,
  spend in the next year, products to show each shopper, items in the
  same basket, review topics), Finance (paid within N days, expense
  claims to check, sorting bank transactions, days late), HR (salary
  range, long absence, leaving within N months, courses to suggest, why
  people leave), Logistics (delivery time range, stock-outs, best
  carrier, why a delivery failed, pallet photos) and Customer support
  (unhappy after a ticket, time to solve, how urgent a message is,
  customers who may leave). Each comes with example data that a model
  learns from.

### Updates from the About page

- **Check now and Update now.** Owners see an Updates card on the About
  page: it asks GitHub for the newest release, says whether it is newer,
  and installs it in one click. The server downloads the file for this
  machine, checks it against the release's `SHA256SUMS`, runs it once to
  be sure it works here, then restarts on it in the same process.
- **Update automatically.** A switch, off by default, that looks every 6
  hours and installs new versions by itself. A failed automatic update
  sends an alert. Nothing contacts GitHub unless someone presses Check now
  or turns this on.
- The new version is kept in the data folder (`updates/`), never written
  over the installed binary, so it works for archive, Linux package and
  container installs alike. A newer package or image wins over it, and a
  kept version that fails to start three times is set aside.
- `-updates=false` (`$MIMIR_UPDATES`) turns all of it off.
- Releases now include static Linux archives (`*_static.tar.gz`), which
  the container image and Alpine package update from.
- `SettingsService.GetUpdates`, `CheckForUpdates`, `InstallUpdate` and
  `UpdateAutoUpdates`.

### Too little data, or a rare answer

- **Make up more rows like yours.** On the teach page, a table with too
  few rows can be grown: the server learns how each column's values
  spread and how the columns go together (a Gaussian copula, as SDV's
  GaussianCopulaSynthesizer does) and saves the new rows as a separate
  dataset marked made up. IDs are made new; text cells are reused.
  `DatasetService.MakeRows`.
- **Balance rare answers.** A switch on the last step of teaching a table
  model makes up rows of each rarer answer between real rows that have it
  (SMOTE), until every answer has as many as the most common one. The
  rows kept aside for scoring stay real, and the run's report says how
  many were made. `TrainingSettings.balance`.
- Database: `datasets.made_from` and `training_jobs.balance` (migration
  0022, through storm).

### Try new versions first

- A model version can be tried on part of the questions (5 to 50%) or on
  a copy of every question on the side, before it answers everyone. The
  Versions tab compares it with the live version on real answers, and puts
  it live or stops the trial in one click.
- Keep-learning can try each better pass on a share of the questions
  first, instead of putting it live at once.

### Warn when the questions change

- Every hour the server compares the last week's questions to each table
  model with the examples its live version learned from, column by
  column, with no feedback needed. When a column looks a lot different
  (a number range that moved, values it never saw, a column left empty)
  the model's page says so in plain words, the home page lists it under
  what needs a look, owners get an email or Telegram alert, and a
  `model.data_changed` webhook goes out, once per change.
  `ModelService.GetModelQuality` returns the same check.

### AI assistants and agents

- **MCP server.** Claude, ChatGPT, Cursor and other MCP clients can use
  the models at `/mcp` with a mimir API key: list the models and
  collections, ask a model about one row, score a table of up to 1,000
  rows, and search or ask a collection of documents.
- **Tool calling** in the OpenAI-compatible chat API: `tools`,
  `tool_choice`, `parallel_tool_calls`, assistant `tool_calls` and `tool`
  messages, streamed or not, so agent frameworks work with mimir's
  language models.

### More model types

- **Speech to text** writes down what is said in a recording, up to two
  hours, in the language spoken or translated into English, with a time
  for each 30-second part. It runs OpenAI's Whisper models.
- **Photo search by words** finds the photos that fit a description, or
  sorts photos into labels you choose, with no teaching first. It runs
  OpenAI's CLIP models.
- Both come from Hugging Face: ZIP the model's folder (its config.json,
  tokenizer and safetensors weights) and upload it. Try them on the Try a
  model page, or call `MediaService.Transcribe` and
  `MediaService.MatchPhotos` from an app.

- **What goes together** lists, for any product, the products bought in
  the same orders far more often than chance, by association rules
  (Apriori) with lift. The **Products bought together** template shows
  the order lines to bring.
- **Forecast over time** smooths a series on its own, by Holt-Winters
  exponential smoothing, when that forecasts its last steps better than
  the boosted trees or the series is too short for them, so a few months
  of weekly numbers forecast too.
- **Find groups** also tries Ward's hierarchical clustering on tables of
  up to 4,000 rows, and keeps whichever grouping sits best by silhouette.

### About page

- A new About page, opened from the account menu ("About mimir") or
  search, shows the version, commit, build date, Go version, database
  schema and connected workers, with "Copy version details" for bug
  reports. It also says what mimir is, who made it, the mimir projects it
  is built on, how it is licensed, and every package compiled in.
  `SettingsService.GetAbout` serves it to anyone signed in.

### Linux packages

- Releases have `.deb`, `.rpm`, Arch and Alpine packages for amd64 and
  arm64. Each installs `/usr/bin/mimir-server`, a `mimir-server` system
  account, hardened systemd units for the console, a worker and nightly
  backups (OpenRC services on Alpine), settings in `/etc/mimir-server/`
  that upgrades keep, and the data folder `/var/lib/mimir-server`.
  Nothing starts until you enable it, and an upgrade never restarts a
  running console. The Alpine package is a static build without GPU
  support. See [From a package](docs/deploy.md#from-a-package).

## v0.3.0

Scoring whole lists, answering from documents, explaining answers and
training on every GPU in a machine. It needs PostgreSQL 14 or later and is
built against mimir v0.4.1, mimir-model v0.3.0 and storm v1.4.0.

### Scoring a whole list

- **Score a list** answers every row of a table with one model at once:
  an uploaded CSV, a table of examples, or, for admins, a database query
  (PostgreSQL, MySQL or SQLite) or files in S3-compatible storage. It runs
  in the background with live progress, and the results download as a CSV
  of every row with `predicted`, `confidence` or `suggestions`, and
  `problem` for a row that couldn't be answered. A scoring from a database
  or storage can run again every hour, day or week. Webhooks can listen
  for `scoring.finished` and `scoring.failed`; the API is
  `ScoringService` (#61). See [Score a whole list](README.md#score-a-whole-list).

### Ask your documents

- **Ask your documents** answers questions from a team's own PDF, Word,
  Markdown, HTML and text files with a language model, citing the
  passages it used. Passages are matched both by meaning and by
  PostgreSQL full-text search, and answers stream with each citation
  linked. A collection's name works as a model in `/v1/chat/completions`
  and is listed in `/v1/models`; the API is `DocumentService` (#62, #63).
  See [Ask your documents](README.md#ask-your-documents).

### Why this answer?

- For a model taught on a table, **Why this answer?** on the Try page
  shows how much each column moved the answer compared with a typical
  row, as Shapley values that add up to the difference. A model's page
  shows **Columns that matter** over its recent questions. In the API
  these are `Explain` and `ExplainModel` on `PredictService` (#63). See
  [Why did it answer that](README.md#why-did-it-answer-that).

### Training

- A worker or standalone server with several NVIDIA GPUs trains each run
  on all of them at once: every batch is split between them and their
  gradients are summed over NCCL. `-gpus N` limits a run to N GPUs
  (`-gpus 1` turns it off). The Workers pages show each worker's GPUs,
  runs go to an idle worker with the most GPUs first, and **Rent a GPU
  for training** can rent 4- and 8-GPU machines from every provider
  (#64). See [Every GPU in a machine](README.md#every-gpu-in-a-machine).
  It has run in the tests with two CPU devices standing in for GPUs, not
  yet on real multi-GPU machines.
- ResNet, MobileNet and sound models taught from a few dozen examples
  answer as well as they learned: their batch norms' statistics are
  recomputed after every epoch. A MobileNet taught from 60 photos of two
  colours had answered every photo alike (#60, mimir#39).
- A model with columns can be asked with none filled in, as a forecast of
  one series is; it used to ask for a list of numbers instead (#60).

### Dependencies

- mimir v0.4.1 (#65).

### Upgrading from v0.2.0

Back up first, then run `mimir-server migrate -check` with the new binary
to see the schema changes (two new migrations, for scorings and for
document collections), swap the binary and restart; the console migrates
its database when it starts. Upgrade workers right after the console: a
worker from v0.2.0 keeps working but trains on one GPU.

## v0.2.0

The first release with notes by feature. The v0.1.x tags carried the same
work as it landed; this is the version to deploy. It needs PostgreSQL 14 or
later and is built against mimir v0.4.0, mimir-model v0.3.0 and storm
v1.4.0.

### Workers

- Workers take training, serving or both. Each worker's page under
  **Settings → Workers** has **What it takes** (as started, runs and
  teaches, teaches only, answers only), applied at once to a connected
  worker; `-tasks train` or `-tasks serve` sets it when a worker starts. The console
  can be kept from training itself with **Training on this console**, so
  the machines that answer the API never train (#34).
- New weights reach serving workers as soon as a run finishes, before
  anyone asks for them, and predictions wait in a queue when every worker
  is busy instead of failing (#37).
- One run trains on several workers together: **Train each run on** picks
  one worker, or up to 2, 3, 4, 6, 8 or 16. Each member learns from its
  share of the batches, and the run's page names every worker (#42).
- A prediction whose worker restarts or drops off is asked of another
  worker instead of failing, and deleting a model (or moving it to another
  worker) frees it on the workers that held it (#46).

### Rented GPUs

- A training run that no connected worker takes can rent a GPU by the
  minute from Modal, AWS EC2, Google Cloud, RunPod, Lambda Cloud or
  Vast.ai, under **Settings → Workers → Rent a GPU for training**. The machine runs a
  worker, and the console removes it once the run is done, when it passes
  **Longest per machine**, or when renting is turned off (#38). See
  [Training on a rented GPU](docs/deploy.md#training-on-a-rented-gpu).
- A live test rents one real machine from a provider and checks it starts,
  is found, and is gone after stopping. It is built only with the `livegpu`
  tag, so `go test ./...` never rents anything (#45).

### Model types

- Tables can be taught boosted trees, random forests and logistic or
  linear regression (`table-boost`, `number-boost`, `table-forest`,
  `number-forest`, `table-linear`, `number-linear`) (#53), support vector
  machines, nearest neighbours and naive Bayes (`table-svm`, `number-svm`,
  `table-knn`, `number-knn`, `table-bayes`) (#58). `table-auto` and
  `number-auto` try them all with a range of settings and keep the best;
  they are the default for tables (#57).
- From a table with no code: **Find groups** (`find-groups`), **Spot the
  odd one** (`odd-one`), **Recommend** (`recommend`, from who picked
  which item) and **Forecast over time** (`forecast`, per series and in
  total) (#55), and **Pick the best action** (`best-action`, from a log
  of what was tried and how it turned out) (#58).
- Photos can be read by a ResNet-18 (`photo-resnet`) or MobileNetV2
  (`photo-mobilenet`), and a run can **start from an earlier model** of
  the same type, keeping what it learned (#57).
- **Sounds in folders** teach a sound classifier (`sound`), and **photos
  with boxes** teach `find-things`, which answers with a box around each
  thing it finds (#58).

### Versions, quality and comparing runs

- Every model keeps its last 20 versions: the run or upload that made it
  and each keep-learning pass, including one held back for scoring worse.
  **Use this one** puts an earlier version live under the same model id
  (#50).
- Every prediction returns a `predictionId`; apps send the right answer
  back with `SendFeedback`, the model's page shows how it does in use
  over 7 and 30 days, and a model that drops more than 10 points sends an
  alert and a `model.accuracy_dropped` webhook (#54).
- **Compare** puts two to six runs side by side, every finished run has a
  full report (per-label scores and the confusion table, or the average
  miss and R² for a number), and **benchmarks** freeze a test from a
  dataset that every model takes the same way, with a leaderboard (#49).

### Language models

- **Fine-tune it** teaches a language model from your own text or JSON
  Lines with LoRA, as a new model that is only the adapter, and
  `/v1/embeddings` serves embeddings in OpenAI's format (#52).

### Training

- **Keep learning** can wait for new rows: a model taught from a database
  starts a pass only once its query returns a set number of new rows,
  looking as often as every 15 minutes. Due passes are claimed in the
  database so several consoles never start the same one, and queries run
  in the background so a slow database never holds up training (#41).
- Training a large table is faster and uses far less memory: the CSV is
  read twice instead of holding every cell, numbers are parsed once and
  text words hashed without copying (#31, #35).
- New table models default to two layers of 256 units; models trained
  before keep their shape (#32).
- `-bf16` (or `MIMIR_BF16=true`) uses bfloat16 matrix products on Intel
  AMX, about 1.6 times faster on a deep table model (#33).
- When memory runs short, a run slows down instead of stopping; only when
  memory stays critical for a minute is it put back in the queue to resume
  from its checkpoint. The console and workers stay up (#40).

### First-run setup and operations

- A server started without a configuration opens **first-run setup**: the
  setup token from the log, the database and the audit log database (with
  **Test connection**), the secret key, log retention and the owner
  account (#25).
- `mimir-server backup`, `restore` and `migrate` (with `migrate -check` to
  see the schema changes before an upgrade), systemd units, Caddy and nginx
  configs, and a [deploy guide](docs/deploy.md) (#27). The release archives
  now include `deploy/` and `docs/`.
- Large model uploads stream to disk (`POST /api/uploads`): a 1.1 GB GGUF
  takes about 65 MB of memory to convert (#30). Uploads that stall are cut
  off, so they can't hold every upload slot (#36).
- `mimir-load` load-tests the whole stack, and can soak it with workers,
  training runs and worker kills; [docs/capacity.md](docs/capacity.md) has
  what one console handles (#28, #29, #46).
- Shutdown is fast with workers connected (#23).

### Security

- **Sign in with Google, GitHub or a company account** (any OpenID
  Connect provider), added under **Settings → Sign-in**; new people get
  an account only when a rule matches their email domain or group (#51).
- Two-step verification keys are encrypted at rest, and the remaining
  security-pass items are closed (#26).
- Closed gaps in outbound connections and two-step verification
  guessing: ten wrong second-step codes hold the account back for 15
  minutes (#24).

### Clients

- [mimir-server-sdk v0.1.0](https://github.com/gsoultan/mimir-server-sdk),
  the Go client: models, predictions, streamed chats, datasets, training
  runs, webhooks, people, workers and rented GPUs.

### Dependencies

- mimir v0.4.0 (#43, #44, #47, #59), mimir-model v0.3.0 (#56), storm
  v1.4.0 (#20).

### Upgrading from v0.1.x

Back up first, then run `mimir-server migrate -check` with the new binary
to see the schema changes, swap the binary and restart; the console
migrates its database when it starts. Upgrade workers right after the
console. Workers older than this release keep working but don't free
deleted models.
