import type { DataType } from "./templates";
import { t } from "../i18n";

// What a model can be built to do, in plain words, and how it gets built
// here: from a template or data with no code, from a model file trained
// elsewhere, or with a developer's own code on a worker.
export type Ready = "ready" | "file" | "code";

export type GoalId = "yes_no" | "group" | "number" | "several_numbers" | "put_in_order" | "segments" | "map_rows" | "text_topics" | "pull_details" | "write" | "recommend" | "forecast" | "odd_one" | "best_action" | "next_step" | "who_to_target" | "unusual_days" | "find_in_photo" | "outline_photo" | "odd_photo";

export type Goal = {
  id: GoalId;
  title: string;
  example: string;
  intro: string;
  ready: Ready;
  // For a code goal: what it takes, example data to show and download,
  // and the architecture name a starter project uses. For a ready goal
  // with an arch, that built-in model type teaches it from a table.
  steps?: { label: string; hint: string }[];
  // For a ready goal with an arch: what it wants, how long, and what an
  // answer reads like.
  learn?: { amount: string; time: string; answer: string; data: string };
  sample?: { name: string; columns: string[]; rows: string[][] };
  // For a goal that learns from a ZIP of photo folders in place of a
  // table: a few of its files, to show how it is laid out.
  files?: { path: string; note?: string }[];
  arch?: string;
  // data is what a ready goal learns from, a table unless set.
  data?: DataType;
};

export const goals: Goal[] = [
  { id: "yes_no", title: t("Yes or no"), example: t("Will this customer leave?"), ready: "ready", intro: t("The model reads one example and answers yes or no, and how sure it is.") },
  { id: "group", title: t("Pick a group"), example: t("Which defect is this?"), ready: "ready", intro: t("The model reads one example and says which of a few groups it belongs to, and how sure it is.") },
  { id: "number", title: t("A number"), example: t("How many units next week?"), ready: "ready", intro: t("The model reads one example and answers with a number, like units, hours or a price.") },
  {
    id: "several_numbers", title: t("Several numbers at once"), example: t("A shipment's cost, CO2 and days"), ready: "ready", arch: "several-numbers",
    intro: t("The model reads one example and answers more than one number about it at once, like a shipment's cost, its CO2 and how many days it takes."),
    learn: { amount: t("500 rows or more"), time: t("seconds to teach"), answer: t("“cost about 950, CO2 about 350 kg, 3 days”"), data: t("Upload a table with one row per example: what you know up front, and a column for each number to answer. Say which is the main one; you pick the others next.") },
    sample: { name: "shipments.csv", columns: ["distance_km", "weight_kg", "mode", "co2_kg", "transit_days", "cost"], rows: [["120", "300", "road", "40", "1", "180.00"], ["650", "2500", "road", "350", "3", "950.00"], ["1400", "9000", "rail", "1100", "8", "3200.00"], ["80", "150", "road", "22", "1", "95.00"], ["900", "4000", "sea", "260", "12", "1400.00"]] },
  },
  {
    id: "put_in_order", title: t("Put in order"), example: t("Which products go first for a search?"), ready: "ready", arch: "put-in-order",
    intro: t("The model learns to put the rows of a list in order, best first, like search results, job candidates or products on a page. Each new row gets a score; higher goes first."),
    learn: { amount: t("a few hundred lists, with rows that turned out differently"), time: t("seconds to teach"), answer: t("“order score 1.8: put it near the top”"), data: t("Upload a table with one row per thing shown in a list: a column like search_id that says which list, what you knew about it, and how good it turned out (clicks, a grade, or yes and no). Say which column is how good it turned out.") },
    sample: { name: "search-results.csv", columns: ["search_id", "price", "rating", "in_stock", "clicks"], rows: [["S-10001", "12.90", "4.6", "yes", "3"], ["S-10001", "45.00", "3.9", "yes", "0"], ["S-10001", "29.00", "4.2", "no", "1"], ["S-10002", "129.00", "4.8", "yes", "2"], ["S-10002", "99.00", "3.1", "yes", "0"]] },
  },
  { id: "write", title: t("Write or chat"), example: t("Answer support emails"), ready: "file", intro: t("A language model writes text: it answers questions, drafts replies and carries on a chat. These are trained elsewhere on a great deal of text; you bring one as a GGUF file.") },
  {
    id: "segments", title: t("Find groups"), example: t("What kinds of customers do we have?"), ready: "ready", arch: "find-groups",
    intro: t("The model sorts your rows into a few groups of similar ones and names each after what sets it apart. It needs no answers to learn from."),
    learn: { amount: t("500 rows or more"), time: t("seconds to teach"), answer: t("“Group 2: high spend”"), data: t("Upload a table of the things to group, one row each, with the columns that describe them. No answer column needed.") },
    sample: { name: "customers.csv", columns: ["customer", "spend", "visits", "plan"], rows: [["c-1042", "12.40", "1", "basic"], ["c-2210", "210.00", "4", "pro"], ["c-3307", "48.90", "19", "basic"], ["c-4120", "9.80", "2", "basic"], ["c-5031", "189.50", "5", "pro"]] },
  },
  {
    id: "map_rows", title: t("Draw your rows on a map"), example: t("Which customers are alike?"), ready: "ready", arch: "map-rows",
    intro: t("The model draws every row as a dot on a flat map, so rows that are alike fall near each other and odd ones stand apart. Each side of the map says which columns move a row that way. It needs no answers to learn from."),
    learn: { amount: t("200 rows or more"), time: t("seconds to teach"), answer: t("“across 1.4, up -0.3” and a map of all your rows"), data: t("Upload a table of the things to draw, one row each, with the columns that describe them. No answer column needed; a column of a few values, like plan, colours the dots.") },
    sample: { name: "customers.csv", columns: ["customer", "spend", "visits", "age", "plan"], rows: [["c-1042", "12.40", "1", "34", "basic"], ["c-2210", "210.00", "4", "51", "pro"], ["c-3307", "48.90", "19", "27", "basic"], ["c-4120", "9.80", "2", "63", "basic"], ["c-5031", "189.50", "5", "45", "pro"]] },
  },
  {
    id: "text_topics", title: t("What the text is about"), example: t("What do customers write to us about?"), ready: "ready", arch: "text-topics",
    intro: t("The model reads a column of text, like messages, reviews or notes, and finds the few topics it keeps coming back to, each named by its commonest words. For a new text it says how much it is about each topic. It needs no answers to learn from."),
    learn: { amount: t("500 texts or more"), time: t("seconds to a minute to teach"), answer: t("“refund, charged, card: 78%”"), data: t("Upload a table with one row per text, like each support message or review. Other columns can stay; the model reads the column with the most text.") },
    sample: { name: "messages.csv", columns: ["ticket", "channel", "message"], rows: [["t-1042", "email", "My parcel is late and the courier tracking hasn't moved"], ["t-1043", "chat", "I was charged twice for one order, please refund"], ["t-1044", "email", "Can't log in, the reset code never arrives"], ["t-1045", "chat", "The screen arrived cracked, can I get a replacement?"], ["t-1046", "email", "Where is my parcel? It shipped a week ago"]] },
  },
  {
    id: "pull_details", title: t("Pull details out of text"), example: t("Which order is this message about?"), ready: "ready", arch: "pull-details",
    intro: t("The model reads a text, like a customer's message, and pulls out the details you taught it, like the order number, the email address and the amount, as the text writes them. When a text doesn't hold a detail, it says so."),
    learn: { amount: t("200 texts or more"), time: t("seconds to teach"), answer: t("“order INV-20391, amount Rp 350.000, no email”"), data: t("Upload a table with one row per text: the text, and a column for each detail, copied from the text as it is written, or empty when the text doesn't say. Say which detail is the main one; you can pick the others next.") },
    sample: { name: "messages.csv", columns: ["message", "order_no", "amount"], rows: [["Hi, my order INV-20391 hasn't arrived. I paid Rp 350.000", "INV-20391", "Rp 350.000"], ["Pesanan SO482211 rusak, mohon dibantu", "SO482211", ""], ["Can't log in since Monday", "", ""], ["Refund of Rp 89.000 for order INV-00412 please", "INV-00412", "Rp 89.000"], ["Tolong cek invoice INV-77310, total Rp 1.250.000", "INV-77310", "Rp 1.250.000"]] },
  },
  {
    id: "recommend", title: t("Recommend"), example: t("What else will they like?"), ready: "ready", arch: "recommend",
    intro: t("Given a customer, the model lists the items they're most likely to want next, learned from who picked what."),
    learn: { amount: t("10,000 rows or more"), time: t("seconds to a minute to teach"), answer: t("“1. sencha, 2. teapot-s, 3. assam…”"), data: t("Upload a table with one row per purchase, click or rating: who, and which item. Say which column is the item; a column like customer says who.") },
    sample: { name: "purchases.csv", columns: ["customer", "item", "when"], rows: [["c-1042", "earl-grey", "2026-09-02"], ["c-1042", "teapot-s", "2026-09-02"], ["c-2210", "sencha", "2026-09-05"], ["c-2210", "earl-grey", "2026-09-11"], ["c-3307", "teapot-l", "2026-09-12"]] },
  },
  {
    id: "forecast", title: t("Forecast over time"), example: t("Sales each day next month"), ready: "ready", arch: "forecast",
    intro: t("From what happened each day so far, the model says what comes next: ask it for any day up to a month ahead."),
    learn: { amount: t("a year of days, or 3 months at least"), time: t("under a minute to teach"), answer: t("“About 214 units, 7 days ahead”"), data: t("Upload a table with one row per day (or hour, week, month, quarter, half year or year): the date and the value. A column like store or salesman gives each its own forecast. Say which column is the value. Leave out a period that hasn't finished, or it looks like a drop.") },
    sample: { name: "daily-sales.csv", columns: ["day", "store", "units"], rows: [["2026-09-01", "north", "182"], ["2026-09-01", "south", "96"], ["2026-09-02", "north", "175"], ["2026-09-02", "south", "101"], ["2026-09-03", "north", "240"]] },
  },
  {
    id: "odd_one", title: t("Spot the odd one"), example: t("Unusual machine readings"), ready: "ready", arch: "odd-one",
    intro: t("The model learns what normal looks like, then scores how unusual each new example is. It needs no answers to learn from."),
    learn: { amount: t("5,000 rows or more"), time: t("seconds to teach"), answer: t("“0.81: unlike anything usual”"), data: t("Upload a table of readings from when things were fine, one row each. No answer column needed.") },
    sample: { name: "readings.csv", columns: ["machine", "temp_c", "vibration", "amps"], rows: [["press-1", "61.2", "0.31", "12.4"], ["press-1", "60.8", "0.29", "12.1"], ["press-2", "63.0", "0.35", "12.9"], ["press-2", "62.4", "0.33", "12.6"], ["press-3", "59.9", "0.28", "11.8"]] },
  },
  {
    id: "best_action", title: t("Pick the best action"), example: t("Which offer should this customer get?"), ready: "ready", arch: "best-action",
    intro: t("From a log of what was tried and how it turned out, the model says which action is likely to turn out best for a new case, and what each one is expected to bring."),
    learn: { amount: t("a few thousand rows, with each action tried often"), time: t("seconds to a minute to teach"), answer: t("“1. free-delivery: about 0.42 expected”"), data: t("Upload a table with one row per time something was tried: who or what it was for, which action was taken, and how it turned out (a number, or yes and no). Say which column is the action.") },
    sample: { name: "offers.csv", columns: ["customer_age", "plan", "offer", "converted"], rows: [["24", "basic", "discount", "yes"], ["58", "pro", "free-delivery", "yes"], ["31", "basic", "newsletter", "no"], ["63", "basic", "discount", "no"], ["27", "pro", "free-delivery", "no"]] },
  },
  {
    id: "next_step", title: t("Best next step"), example: t("What should we do next to keep this customer all year?"), ready: "ready", arch: "plan-ahead",
    intro: t("From a history of what was done, step after step, and what each step brought, the model says which step to take next to bring the most over the steps that follow, not just right now. A discount that sells today but loses the customer next month loses to a call that keeps them."),
    learn: { amount: t("a few hundred journeys of several steps each"), time: t("a minute or two to teach"), answer: t("“1. call: about 310 from here on”"), data: t("Upload a table with one row per step: whose journey it is (like a customer or machine), when it happened, the situation then, the step taken, and what it brought (a number, like revenue). A yes or no column like left can say where a journey ended for good. Say which column is the step.") },
    sample: { name: "journeys.csv", columns: ["customer", "month", "mood", "orders_last_month", "action", "revenue", "left"], rows: [["c-1042", "1", "ok", "2", "discount", "26.1", "no"], ["c-1042", "2", "unhappy", "2", "call", "7.2", "no"], ["c-1042", "3", "ok", "3", "nothing", "19.8", "no"], ["c-2210", "1", "unhappy", "1", "discount", "15.9", "yes"], ["c-3307", "1", "happy", "4", "nothing", "30.4", "no"]] },
  },
  {
    id: "who_to_target", title: t("Who to target"), example: t("Who buys because of the coupon?"), ready: "ready", arch: "who-to-target",
    intro: t("From a past campaign where some people got an offer and some didn't, the model says how much the offer changes each person's chance of buying. Send it to those it moves, not to those who would buy anyway."),
    learn: { amount: t("a few thousand rows, with a few hundred who got it and a few hundred who didn't"), time: t("seconds to teach"), answer: t("“+18 points: 52% with the coupon, 34% without”"), data: t("Upload a table with one row per person: what you know about them, a yes or no column saying who got the offer, and how it turned out (yes and no, or a number like spend). Say which column is how it turned out.") },
    sample: { name: "campaign.csv", columns: ["orders_12m", "member", "region", "got_coupon", "bought"], rows: [["3", "yes", "north", "yes", "yes"], ["0", "no", "south", "no", "no"], ["11", "yes", "west", "yes", "yes"], ["1", "no", "north", "yes", "no"], ["7", "yes", "south", "no", "yes"]] },
  },
  {
    id: "unusual_days", title: t("Spot unusual days"), example: t("A sudden drop in sign-ups"), ready: "ready", arch: "unusual-days",
    intro: t("The model learns how a number usually goes from day to day, with its weekly ups and downs, and flags the days that don't fit, like a sudden drop or spike. It needs no answers to learn from."),
    learn: { amount: t("3 months of days or more"), time: t("seconds to teach"), answer: t("“0.97: unusual, about 140 is usual”"), data: t("Upload a table with one row per day (or hour, week or month): the date and the value. A column like store learns each one apart. Say which column is the value.") },
    sample: { name: "daily-signups.csv", columns: ["day", "store", "signups"], rows: [["2026-09-01", "north", "102"], ["2026-09-01", "south", "41"], ["2026-09-02", "north", "97"], ["2026-09-02", "south", "18"], ["2026-09-03", "north", "104"]] },
  },
  {
    id: "find_in_photo", title: t("Find it in a photo"), example: t("Where is the scratch?"), ready: "ready", arch: "find-things", data: "boxes",
    intro: t("The model finds things in a photo and says where each one is, with a box around it."),
    learn: { amount: t("300 photos or more, 50 boxes of each kind"), time: t("5 to 15 minutes to teach"), answer: t("“Scratch, 0.91, here” with a box"), data: t("Upload one ZIP of the photos and a boxes.csv with one row per thing: the photo, what it is, and its box in pixels (left, top, width, height). A photo with nothing in it gets a row with what left empty.") },
    sample: { name: "boxes.csv", columns: ["photo", "what", "left", "top", "width", "height"], rows: [["photos/0001.jpg", "scratch", "112", "40", "64", "18"], ["photos/0002.jpg", "dent", "300", "210", "48", "44"], ["photos/0002.jpg", "scratch", "20", "88", "90", "12"]] },
  },
  {
    id: "odd_photo", title: t("Spot the odd photo"), example: t("Is anything wrong with this part?"), ready: "ready", arch: "odd-photo", data: "photos",
    intro: t("The model learns what good looks like from good photos alone, then says whether a new photo is normal or odd: a scratch, a stain or a missing part it has never seen."),
    learn: { amount: t("50 good photos or more"), time: t("1 to 10 minutes to teach"), answer: t("“odd, sure about 93 of 100” with a box where"), data: t("Upload one ZIP with a folder of good photos. You can add folders of bad ones to check it, if you name the good folder normal or good. Turn on Look closely for small flaws in big photos.") },
    files: [{ path: "good/plate-001.jpg" }, { path: "good/plate-002.jpg" }, { path: "good/…" }, { path: "scratch/plate-107.jpg", note: t("optional, to check it") }],
  },
  {
    id: "outline_photo", title: t("Outline it in a photo"), example: t("How much of the wall is damp?"), ready: "ready", arch: "outline-things", data: "boxes",
    intro: t("The model outlines each kind of thing in a photo pixel by pixel, like a crack, rust or a damp patch, and says how much of the photo each one covers."),
    learn: { amount: t("200 photos or more, each kind in 30 of them"), time: t("2 to 10 minutes to teach"), answer: t("“rust: 14% of the photo” with its outline"), data: t("Upload one ZIP of the photos, a masks folder with a picture for each photo, of its name and shape, with each kind of thing painted in its own colour and black for nothing, and a labels.csv naming each colour. Drawing tools like CVAT and Label Studio export masks like this.") },
    sample: { name: "labels.csv", columns: ["colour", "what"], rows: [["#000000", "nothing"], ["#ff0000", "rust"], ["#0000ff", "crack"]] },
  },
];

export const goalOf = (id: string) => goals.find((g) => g.id === id);

// The template kind each no-code goal matches.
export const isTemplateKind = (id: GoalId): id is "yes_no" | "group" | "number" => id === "yes_no" || id === "group" || id === "number";

// What one example looks like, as asked on a goal's guide.
export const shapes: { value: DataType; label: string }[] = [
  { value: "table", label: t("A row in a table") },
  { value: "text", label: t("Some text") },
  { value: "photos", label: t("A photo") },
  { value: "photo_table", label: t("Photo + details") },
  { value: "sounds", label: t("A sound") },
];

// How much data each shape wants, how long teaching takes, and what an
// answer reads like, per goal kind.
export function needs(shape: DataType, kind: "yes_no" | "group" | "number") {
  const per = kind === "group" ? t(" per group") : "";
  const amount = {
    table: kind === "group" ? t("200 rows per group") : t("1,000 rows to start"),
    text: t("500 texts{per} to start", { per }),
    photos: t("100 photos{per} to start, 500 good", { per }),
    photo_table: t("300 rows with photos{per}", { per }),
    sounds: t("100 sounds{per} to start, 500 good", { per }),
    boxes: t("300 photos with boxes"),
  }[shape];
  const time = shape === "table" ? t("about a minute to teach") : shape === "text" ? t("a few minutes to teach") : t("5 to 15 minutes to teach");
  const answer = kind === "yes_no"
    ? t("“Yes, sure about 87 of 100”")
    : kind === "group"
      ? shape === "sounds" ? t("“Worn bearing, sure about 91 of 100”") : shape === "photos" || shape === "photo_table" ? t("“Scratch, sure about 93 of 100”") : t("“Billing, sure about 81 of 100”")
      : t("“About 214 units”");
  return { amount, time, answer };
}

// How to bring one's own examples, per shape.
export const ownData: Record<DataType, string> = {
  table: t("Upload a spreadsheet as CSV, or connect a database, and say which column is the answer."),
  text: t("Upload a table with the text in one column and the answer in another."),
  photos: t("Put the photos in one folder per answer, ZIP them, upload. The folder name is the answer."),
  photo_table: t("Upload one ZIP with a data.csv and the photos it names. Say which column is the answer."),
  sounds: t("Put the WAV recordings in one folder per answer, ZIP them, upload. The folder name is the answer; each sound is heard as one second."),
  boxes: t("Upload one ZIP of the photos and a boxes.csv saying where each thing in them is."),
};

// csv writes a sample as a CSV file's text.
export function csv(s: { columns: string[]; rows: string[][] }) {
  return [s.columns, ...s.rows].map((r) => r.join(",")).join("\n") + "\n";
}
