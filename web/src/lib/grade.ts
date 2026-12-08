import type { RunReport } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";

// A grade is one of five words that say how good a score is, worked out
// against doing nothing (always giving the usual answer, or the average),
// so nobody has to know a score's scale to read it.
export type Grade = 0 | 1 | 2 | 3 | 4;

export const gradeWord = (g: Grade) => [t("Worse than guessing"), t("Weak"), t("Fair"), t("Good"), t("Very good")][g]!;

// gradeColor is the Mantine colour of a grade's pill.
export const gradeColor = (g: Grade) => ["red", "orange", "yellow", "teal", "teal"][g]!;

// fromShare grades the share of doing nothing's miss a model removes: R²,
// or a score worked into one (1 is perfect, 0 no better than guessing).
export function fromShare(s: number): Grade {
  if (!Number.isFinite(s) || s < 0) return 0;
  if (s < 0.3) return 1;
  if (s < 0.6) return 2;
  if (s < 0.85) return 3;
  return 4;
}

// fromAUC grades how often it ranks a right answer above a wrong one: 0.5
// is a coin toss.
export function fromAUC(a: number): Grade {
  if (a < 0.55) return 0;
  if (a < 0.7) return 1;
  if (a < 0.8) return 2;
  if (a < 0.9) return 3;
  return 4;
}

// fromValue grades a share with no doing-nothing score to compare with,
// such as recall or F1.
export function fromValue(v: number): Grade {
  if (v <= 0) return 0;
  if (v < 0.3) return 1;
  if (v < 0.6) return 2;
  if (v < 0.85) return 3;
  return 4;
}

// fromBoxes grades how well a model finds things in photos (AP).
export function fromBoxes(ap: number): Grade {
  if (ap < 0.1) return 0;
  if (ap < 0.3) return 1;
  if (ap < 0.5) return 2;
  if (ap < 0.75) return 3;
  return 4;
}

// skill is how much of the way from base to perfect a share of right
// answers gets: 0 at base, 1 at all right.
export const skill = (v: number, base: number) => (base < 1 ? (v - base) / (1 - base) : 0);

// positive is the label of a two-label model the scores are about: the
// rarer one, as that is usually the one people want to catch ("leaves",
// "fraud"); -1 for other models.
export function positive(r: RunReport): number {
  if (r.classes.length !== 2) return -1;
  const [a, b] = r.classes;
  return Number(a!.support) < Number(b!.support) ? 0 : 1;
}

// usual is the most common answer and its share, the score to beat by
// always giving it.
export function usual(r: RunReport): { label: string; share: number } {
  if (r.baselineLabel) return { label: r.baselineLabel, share: r.baseline };
  const total = r.classes.reduce((n, c) => n + Number(c.support), 0);
  const top = [...r.classes].sort((a, b) => Number(b.support) - Number(a.support))[0];
  return { label: top?.label ?? "", share: top && total > 0 ? Number(top.support) / total : 0 };
}

// Overall is the grade a whole run gets, and what it rests on.
export type Overall = {
  grade: Grade;
  // few says few examples were scored, so the real score could be quite
  // different; gap is how much better it did on the rows it learned from,
  // as a share (0.1 is ten points), when that is a warning.
  few: boolean;
  gap?: number;
};

// fewRows is how few scored examples make a grade unsure.
export const fewRows = 100;

export function overall(r: RunReport): Overall | undefined {
  const few = r.examples > 0n && r.examples < BigInt(fewRows);
  let grade: Grade | undefined;
  let gap: number | undefined;
  switch (r.kind) {
    case "number":
      if (r.examples === 0n) return undefined;
      grade = fromShare(r.r2);
      if (r.taught && r.taught.r2 - r.r2 > 0.1) gap = r.taught.r2 - r.r2;
      break;
    case "class":
    case "ranked": {
      if (r.classes.length === 0 && !r.baselineLabel) return undefined;
      const u = usual(r);
      grade = r.auc > 0 ? fromAUC(r.auc) : fromShare(skill(r.accuracy, u.share));
      // A model that only ever says the usual answer ranks nothing; it
      // can't be better than guessing, whatever its AUC.
      if (r.accuracy <= u.share + 0.005 && r.balancedAccuracy > 0 && r.classes.length > 1 && r.balancedAccuracy <= 1 / r.classes.length + 0.01) grade = 0;
      if (r.taught && r.taught.accuracy - r.accuracy > 0.1) gap = r.taught.accuracy - r.accuracy;
      break;
    }
    case "boxes":
      if (r.classes.length === 0) return undefined;
      grade = fromBoxes(r.ap50);
      break;
    case "text":
      if (r.beforeLoss <= 0 || r.onTraining) return undefined;
      {
        const drop = (r.beforeLoss - r.logLoss) / r.beforeLoss;
        grade = drop < 0 ? 0 : drop < 0.05 ? 1 : drop < 0.15 ? 2 : drop < 0.3 ? 3 : 4;
      }
      break;
    case "plan":
      if (r.examples === 0n) return undefined;
      grade = r.planHigh < r.planLogged ? 0 : r.planLow > r.planLogged ? (r.planLogged > 0 && r.planValue >= r.planLogged * 1.2 ? 4 : 3) : r.planValue > r.planLogged ? 2 : 1;
      break;
    case "groups": {
      const g = r.groups;
      const fit = g?.fits.find((f) => f.k === g.chosen);
      if (!fit) return undefined;
      grade = fit.score < 0 ? 0 : fit.score < 0.25 ? 1 : fit.score < 0.5 ? 2 : fit.score < 0.7 ? 3 : 4;
      return { grade, few: false };
    }
    default:
      return undefined;
  }
  return { grade, few, gap };
}
