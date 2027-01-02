import { JobStatus, type Job } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { ago } from "./format";

export const statusWord: Record<JobStatus, string> = {
  [JobStatus.UNSPECIFIED]: t("Unknown"),
  [JobStatus.QUEUED]: t("Waiting to start"),
  [JobStatus.RUNNING]: t("Learning"),
  [JobStatus.SUCCEEDED]: t("Done"),
  [JobStatus.FAILED]: t("Failed"),
  [JobStatus.CANCELLED]: t("Stopped"),
};

export const statusColor: Record<JobStatus, string> = {
  [JobStatus.UNSPECIFIED]: "gray",
  [JobStatus.QUEUED]: "gray",
  [JobStatus.RUNNING]: "violet",
  [JobStatus.SUCCEEDED]: "teal",
  [JobStatus.FAILED]: "red",
  [JobStatus.CANCELLED]: "yellow",
};

// The same statuses as tones, for status pills.
export const jobTone: Record<JobStatus, "ok" | "warn" | "bad" | "busy" | "idle"> = {
  [JobStatus.UNSPECIFIED]: "idle",
  [JobStatus.QUEUED]: "idle",
  [JobStatus.RUNNING]: "busy",
  [JobStatus.SUCCEEDED]: "ok",
  [JobStatus.FAILED]: "bad",
  [JobStatus.CANCELLED]: "warn",
};

export function active(j: Job) {
  return j.status === JobStatus.QUEUED || j.status === JobStatus.RUNNING;
}

// Progress through the whole run, from 0 to 100.
export function progress(j: Job) {
  const epochs = j.settings?.epochs ?? 1;
  const within = j.stepsPerEpoch > 0 ? j.step / j.stepsPerEpoch : 0;
  return Math.min(100, ((j.epoch + within) / epochs) * 100);
}

// How many passes do for n photos or sounds what so many do for plenty of them:
// a small set makes few steps a pass. The server works out what it picks by
// itself the same way (times_over in settings.rs).
export function timesOver(passes: number, n: number) {
  return n > 0 ? Math.round(passes * Math.min(4, Math.max(1, 600 / n))) : passes;
}

// When a run was done and after how many passes, for its page. A table's network
// stops once some rows held back from it say that more of them don't help. Model
// types that learn from texts say how all their passes went at once.
export function finishedWord(j: Job) {
  const when = ago(j.endTime);
  const of = j.settings?.epochs ?? 0;
  const told = j.history.length;
  if (told > 1 && told < of) return t("Finished {when} after {n} of {of} passes, when it stopped getting better.", { when, n: told, of });
  const n = Math.max(told, of);
  return n === 1 ? t("Finished {when} after 1 pass.", { when }) : t("Finished {when} after {n} passes.", { when, n });
}

// The share right to show for a run: of the model it made once it's done, which
// may not be its last pass's, and of its last pass until then.
export function rightOf(j: Job) {
  return j.status === JobStatus.SUCCEEDED ? j.accuracy : (j.history.at(-1)?.accuracy ?? 0);
}

// How far off the numbers of a run's model usually are, or 0 when it doesn't say.
export function offBy(j: Job) {
  return (j.report?.kind === "number" && j.report.mae) || (j.history.at(-1)?.typicalError ?? 0);
}

// Why a run failed, without which part of the server says so: "training: bad
// table: at most 30000 photos" is "At most 30000 photos."
export function whyFailed(error: string) {
  const why = error.replace(/^(cluster: the worker couldn't do it: )?(training: )?(bad table: )?/, "").trim();
  // A file or column at its start keeps its name as it is.
  const capital = /^[a-z][a-z']*[\s,]/.test(why) ? why.charAt(0).toUpperCase() + why.slice(1) : why;
  return /[\p{L}\p{N})"']$/u.test(capital) ? `${capital}.` : capital;
}

// "gets 98 of 100 right". A number model can't be exactly right, so it
// counts answers within a tenth of the real one.
// Model types scored by how well they rank one row above another, where
// 50 of 100 is guessing, rather than by right answers.
export const rankScored = new Set(["look-alike", "multi-label", "discount-response", "time-to-event", "who-to-target"]);

// plainScore says a model type's score is a plain share of right (or close)
// answers, so "95 of 100" under "Gets right" says it all.
export const plainScore = (arch: string) =>
  !rankScored.has(arch) && !["outline-things", "outline-pretrained", "pull-details", "text-topics", "map-rows", "put-in-order", "number-range"].includes(arch);

export function score(accuracy: number, number = false, arch = "") {
  const n = Math.round(accuracy * 100);
  if (rankScored.has(arch)) return t("ranks {n} of 100 pairs the right way round", { n });
  if (arch === "outline-things" || arch === "outline-pretrained") return t("overlaps the real outlines by {n} of 100", { n });
  if (arch === "pull-details") return t("gets {n} of 100 details exactly right", { n });
  if (arch === "text-topics") return t("finds the main topic of {n} in 100 texts", { n });
  if (arch === "map-rows") return t("shows {n} of 100 parts of how the rows differ", { n });
  if (arch === "put-in-order") return t("scores {n} of 100 at putting lists in order", { n });
  if (arch === "number-range") return t("gets {n} of 100 inside its range", { n });
  return number ? t("gets {n} of 100 close", { n: Math.round(accuracy * 100) }) : t("gets {n} of 100 right", { n: Math.round(accuracy * 100) });
}

// How often a model keeps learning, as a choice and in words. Looking
// every 15 minutes is only for a model that waits for new rows.
export const repeatChoices = [
  { value: "0", label: t("Off") },
  { value: "900", label: t("Every 15 minutes") },
  { value: "3600", label: t("Every hour") },
  { value: "86400", label: t("Every day") },
  { value: "604800", label: t("Every week") },
];

export function repeatChoicesFor(minNewRows: number | bigint, current?: bigint) {
  const choices = Number(minNewRows) > 0 ? repeatChoices : repeatChoices.filter((c) => c.value !== "900");
  if (current === undefined || choices.some((c) => c.value === String(current))) return choices;
  return [...choices, { value: String(current), label: repeatWord(current) }];
}

export function repeatWord(seconds: bigint) {
  const s = Number(seconds);
  if (s <= 0) return "";
  const known = repeatChoices.find((c) => Number(c.value) === s);
  if (known) return known.label.toLowerCase();
  if (s % 86400 === 0) return t("every {n1} days", { n1: s / 86400 });
  if (s < 3600) return t("every {n1} minutes", { n1: Math.round(s / 60) });
  return t("every {n1} hours", { n1: Math.round(s / 3600) });
}

// "keeps learning every hour, once 500 new rows are in"
export function keepWord(j: Job) {
  const every = repeatWord(j.repeatSeconds);
  return j.minNewRows > 0n ? t("looks {every} and learns once {n2} new rows are in", { every, n2: j.minNewRows.toLocaleString() }) : t("learns {every}", { every });
}
