import type { Benchmark, BenchmarkScore } from "../api/gen/mimir/v1/benchmark_pb";
import type { RunReport } from "../api/gen/mimir/v1/training_pb";

import { number } from "./report";
import { t } from "../i18n";

// headlineText is a score as the benchmark measures it: a share for
// right answers and the balanced score, the answer's own units for a
// number model's average miss.
export function headlineText(b: Benchmark, headline: number): string {
  if (b.kind === "number") return t("off by {headline}", { headline: number(headline) });
  if (b.metric.startsWith("balanced")) return number(headline, 3);
  return `${(headline * 100).toFixed(1)}%`;
}

// metricHint says in a sentence what the leaderboard is sorted by, and
// which way is better.
export function metricHint(b: Benchmark): string {
  if (b.kind === "number") return t("Sorted by how far off each model usually is; less is better.");
  if (b.metric.startsWith("balanced")) return t("Sorted by the balanced score, since one answer is rare: a model that never says it would still get most right.");
  return t("Sorted by the share of right answers.");
}

// metricTitle is the leaderboard column's heading for the score it
// sorts by.
export function metricTitle(b: Benchmark): string {
  const m = b.metric;
  return m === "" ? t("Score") : m.charAt(0).toUpperCase() + m.slice(1);
}

// sameRows says what the scores it stands beside have in common. A model
// that learned from some of the rows knew answers the others had to work
// out, so it has no place among them until it is taught again.
export function sameRows(scores: BenchmarkScore[]): string {
  if (scores.length === 0) return t("Every model answers the same rows.");
  if (scores.some((s) => s.learned)) return t("Every model answers the same rows. One that saw some of them while learning is listed below the others, without a place. Teach it again for a fair score.");
  return t("Every model answers the same rows, none of which it learned from.");
}

// howItDid is a score's report. For a model that learned from some of the
// rows it says so wherever it is shown, as for a run that kept nothing
// aside, instead of calling them rows it never saw.
export function howItDid(s: BenchmarkScore): RunReport | undefined {
  return s.report && s.learned ? { ...s.report, onTraining: true } : s.report;
}

// medal marks the first three places, so the top of a leaderboard reads
// at a glance.
export function medal(rank: number): string {
  return ["🥇", "🥈", "🥉"][rank - 1] ?? "";
}

// behind is how far a score is from the leader's, in the benchmark's own
// terms: "the best" for the leader, "the same" for a tie, and "" for
// anything unfinished.
export function behind(b: Benchmark, scores: BenchmarkScore[], s: BenchmarkScore): string {
  const top = scores.find((x) => x.rank === 1);
  if (!top || s.rank === 0) return "";
  if (s.rank === 1) return t("the best");
  const gap = b.lowerIsBetter ? s.headline - top.headline : top.headline - s.headline;
  if (gap <= 0) return t("the same score");
  if (b.kind === "number") return t("{gap} further off", { gap: number(gap) });
  if (b.metric.startsWith("balanced")) return t("{gap} behind", { gap: number(gap, 3) });
  return t("{n1} points behind", { n1: (gap * 100).toFixed(1) });
}
