import type { RunReport } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { fromAUC, fromBoxes, fromShare, fromValue, type Grade, positive, skill, usual } from "./grade";
import { number } from "./report";

// A Score is one line of a run's test scores: its value on the examples
// kept aside, on those it learned from and for doing nothing, a grade,
// and what the "?" next to it explains.
export type Score = {
  id: ScoreId;
  // tech is the name data scientists know it by; plain says it in words.
  tech: string;
  plain: string;
  value: string;
  // learned is the same score on the examples it learned from, and base
  // what doing nothing gets, when known.
  learned?: string;
  base?: string;
  // means says what the number means here, in one line.
  means: string;
  // grade is unset for scores only good for comparing models (MSE).
  grade?: Grade;
  // warn is a reason to read the grade with care.
  warn?: string;
};

export type ScoreId =
  | "mae" | "rmse" | "mse" | "r2" | "mape" | "within10"
  | "accuracy" | "balanced" | "precision" | "recall" | "f1" | "macroF1" | "auc" | "logLoss"
  | "hitAt" | "mrr" | "ap50" | "ap75" | "perplexity";

export const pct = (x: number, digits = 1) => `${number(x * 100, digits)}%`;

// scores lists a run's test scores for its kind of answer, the main ones
// first; empty for kinds scored another way.
export function scores(r: RunReport): Score[] {
  switch (r.kind) {
    case "number":
      return numberScores(r);
    case "class":
    case "ranked":
      return labelScores(r);
    case "boxes":
      return [
        { id: "ap50", tech: "AP50", plain: t("Finds things"), value: number(r.ap50, 2), means: t("1 is perfect. A box counts when it covers half of the real one."), grade: fromBoxes(r.ap50) },
        { id: "ap75", tech: "AP75", plain: t("Finds them closely"), value: number(r.ap75, 2), means: t("The same, but a box must cover three quarters of the real one."), grade: fromBoxes(r.ap75) },
      ];
    case "text":
      if (r.logLoss <= 0) return [];
      return [
        { id: "accuracy", tech: t("Token accuracy"), plain: t("Word pieces it guesses right"), value: pct(r.accuracy), base: r.beforeAccuracy > 0 ? pct(r.beforeAccuracy) : undefined, means: t("Its first guess at each word piece of the answers.") },
        { id: "perplexity", tech: t("Perplexity"), plain: t("How surprised it is by the answers"), value: number(Math.exp(r.logLoss), 2), base: r.beforeLoss > 0 ? number(Math.exp(r.beforeLoss), 2) : undefined, means: t("Lower is better. About how many word pieces it hesitates between.") },
      ];
  }
  return [];
}

function numberScores(r: RunReport): Score[] {
  const tl = r.taught;
  const sq = (a: number, b: number) => (b > 0 ? fromShare(1 - (a / b) ** 2) : undefined);
  const out: Score[] = [
    { id: "mae", tech: "MAE", plain: t("Usually off by"), value: number(r.mae), learned: tl ? number(tl.mae) : undefined, base: r.baseMae > 0 ? number(r.baseMae) : undefined,
      means: r.maeHigh > 0 ? t("The typical miss, up or down. Likely {low} to {high} on new examples.", { low: number(r.maeLow), high: number(r.maeHigh) }) : t("The typical miss, up or down."), grade: sq(r.mae, r.baseMae) },
    { id: "rmse", tech: "RMSE", plain: t("Off by, big misses counted more"), value: number(r.rmse), base: r.baseRmse > 0 ? number(r.baseRmse) : undefined,
      means: r.mae > 0 && r.rmse > 2 * r.mae ? t("Much bigger than MAE: a few answers are far off.") : t("Bigger than MAE when a few answers are far off."), grade: sq(r.rmse, r.baseRmse) },
    { id: "mse", tech: "MSE", plain: t("Squared error"), value: number(r.rmse * r.rmse), base: r.baseRmse > 0 ? number(r.baseRmse * r.baseRmse) : undefined,
      means: t("RMSE squared. What the model is trained to bring down; hard to read on its own.") },
    { id: "r2", tech: "R²", plain: t("Share of the differences it explains"), value: number(r.r2, 2), learned: tl ? number(tl.r2, 2) : undefined, base: "0",
      means: t("1 is perfect, 0 is no better than guessing the average."), grade: fromShare(r.r2) },
  ];
  if (r.mape > 0) {
    out.push({ id: "mape", tech: "MAPE", plain: t("Off by, as a share of the real number"), value: pct(r.mape), base: r.baseMape > 0 ? pct(r.baseMape) : undefined,
      means: t("Left out when some real answers are 0."), grade: sq(r.mape, r.baseMape) });
  }
  const bw = r.baseMae > 0 ? r.baseWithin10 : undefined;
  out.push({ id: "within10", tech: t("Within 10%"), plain: t("Close answers"), value: pct(r.within10, 0), base: bw !== undefined ? pct(bw, 0) : undefined,
    means: t("Share of answers within 10% of the real number."), grade: bw !== undefined && bw < 1 ? fromShare(skill(r.within10, bw)) : undefined });
  return out;
}

function labelScores(r: RunReport): Score[] {
  const tl = r.taught;
  const u = usual(r);
  const always = t("Always \"{label}\" gets {pct}.", { label: u.label, pct: pct(u.share, 0) });
  const out: Score[] = [
    { id: "accuracy", tech: t("Accuracy"), plain: t("Right answers"), value: pct(r.accuracy), learned: tl ? pct(tl.accuracy) : undefined, base: u.label ? pct(u.share) : undefined,
      means: u.label ? t("Share of all examples it got right. {always}", { always }) : t("Share of all examples it got right."),
      grade: u.label ? fromShare(skill(r.accuracy, u.share)) : undefined,
      warn: u.share >= 0.7 && r.classes.length > 1 ? t("One answer is common, so always giving it already scores high. Read the scores below it.") : undefined },
  ];
  const k = r.classes.length;
  if (r.balancedAccuracy > 0 && k > 1) {
    out.push({ id: "balanced", tech: t("Balanced accuracy"), plain: t("Right, with every answer counting the same"), value: pct(r.balancedAccuracy), learned: tl && tl.balancedAccuracy > 0 ? pct(tl.balancedAccuracy) : undefined, base: pct(1 / k, 0),
      means: u.share >= 0.7 ? t("The fairer score here, because one answer is rare.") : t("Each answer's share right, averaged."), grade: fromShare(skill(r.balancedAccuracy, 1 / k)) });
  }
  const p = positive(r);
  if (p >= 0) {
    const c = r.classes[p]!;
    const total = r.classes.reduce((n, x) => n + Number(x.support), 0);
    const prevalence = total > 0 ? Number(c.support) / total : 0;
    out.push(
      { id: "precision", tech: t("Precision"), plain: t("When it says \"{label}\", it's right", { label: c.label }), value: pct(c.precision, 0), base: pct(prevalence, 0),
        means: t("Of the examples it says \"{label}\" for, how many really are.", { label: c.label }), grade: fromShare(skill(c.precision, prevalence)) },
      { id: "recall", tech: t("Recall"), plain: t("Of those really \"{label}\", it finds", { label: c.label }), value: pct(c.recall, 0), base: "0%",
        means: t("The \"{label}\" examples it caught.", { label: c.label }), grade: fromValue(c.recall) },
      { id: "f1", tech: "F1", plain: t("Balance of the two above"), value: number(c.f1, 2), base: "0",
        means: t("High only when both are high."), grade: fromValue(c.f1) },
    );
  } else if (k > 2 && r.macroF1 > 0) {
    out.push({ id: "macroF1", tech: t("Macro F1"), plain: t("Finds each answer, and is right when it says it"), value: number(r.macroF1, 2), base: "0",
      means: t("F1 for each answer, averaged, so a rare answer counts as much as a common one."), grade: fromValue(r.macroF1) });
  }
  if (r.auc > 0) {
    out.push({ id: "auc", tech: "AUC", plain: p >= 0 ? t("Ranks \"{label}\" above the rest", { label: r.classes[p]!.label }) : t("Ranks the right answer above the others"), value: number(r.auc, 2), base: "0.50",
      means: t("How often a right answer gets a higher chance than a wrong one. A coin toss gets 0.5."), grade: fromAUC(r.auc) });
  }
  if (r.kind === "ranked" && r.hitAt.length > 0) {
    const h = r.hitAt.at(-1) ?? 0;
    const chance = k > 0 ? Math.min(r.k / k, 1) : 0;
    out.push(
      { id: "hitAt", tech: `Hit@${r.k}`, plain: t("The right one is in its top {k}", { k: r.k }), value: pct(h, 0), base: k > 0 ? pct(chance, 0) : undefined,
        means: t("Share of examples whose right answer was among its first {k} suggestions.", { k: r.k }), grade: k > 0 ? fromShare(skill(h, chance)) : undefined },
      { id: "mrr", tech: "MRR", plain: t("How near the top the right one is"), value: number(r.mrr, 2), means: t("1 when it is always first, 0.5 when usually second.") },
    );
  }
  if (r.logLoss > 0) {
    out.push({ id: "logLoss", tech: t("Log loss"), plain: t("How well its chances match reality"), value: number(r.logLoss, 2), base: r.baseLogLoss > 0 ? number(r.baseLogLoss, 2) : undefined,
      means: t("Lower is better. Punishes being sure and wrong."), grade: r.baseLogLoss > 0 ? fromShare(1 - r.logLoss / r.baseLogLoss) : undefined });
  }
  return out;
}

// tiles picks the three scores to show big.
export function tiles(list: Score[]): Score[] {
  const pick = (ids: ScoreId[]) => ids.map((id) => list.find((s) => s.id === id)).filter((s): s is Score => !!s);
  const first = pick(["mae", "r2", "within10"]);
  if (first.length > 0) return first;
  const yesNo = pick(["accuracy", "recall", "auc"]);
  if (list.some((s) => s.id === "recall")) return yesNo;
  return pick(["accuracy", "balanced", "hitAt", "auc", "ap50", "ap75", "perplexity"]).slice(0, 3);
}
