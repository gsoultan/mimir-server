// The sums behind the "Look closer" pictures of a run's report. A label
// model's report counts, for each label, the scored examples by the chance
// it gave that label in 100 steps of 1% (AnswerCurve); everything about
// cut-offs, telling labels apart and honest chances comes from those
// counts. A number model's report keeps a fair sample of its guesses.

export type Steps = { real: readonly bigint[] | readonly number[]; other: readonly bigint[] | readonly number[] };

const n = (v: bigint | number | undefined) => Number(v ?? 0);

function totals(c: Steps) {
  let real = 0, other = 0;
  for (let i = 0; i < c.real.length; i++) {
    real += n(c.real[i]);
    other += n(c.other[i]);
  }
  return { real, other };
}

// Tally is what happens when the model says the label for every example
// it gave a chance of at least cut steps (cut 50 is 50%).
export type Tally = { caught: number; falseAlarms: number; missed: number; rightlyLeft: number };

export function atCut(c: Steps, cut: number): Tally {
  let caught = 0, falseAlarms = 0;
  for (let i = Math.max(0, Math.ceil(cut)); i < c.real.length; i++) {
    caught += n(c.real[i]);
    falseAlarms += n(c.other[i]);
  }
  const t = totals(c);
  return { caught, falseAlarms, missed: t.real - caught, rightlyLeft: t.other - falseAlarms };
}

// CutPoint is how the model would do at one cut-off: precision is the
// share of the times it says the label that are right, recall the share of
// the real ones it finds, f1 the balance of the two. Precision is
// undefined where it never says the label.
export type CutPoint = { cut: number; precision?: number; recall: number; f1: number };

export function cutCurve(c: Steps): CutPoint[] {
  const t = totals(c);
  const out: CutPoint[] = [];
  for (let cut = 0; cut <= c.real.length; cut++) {
    const a = atCut(c, cut);
    const said = a.caught + a.falseAlarms;
    const precision = said > 0 ? a.caught / said : undefined;
    const recall = t.real > 0 ? a.caught / t.real : 0;
    const f1 = precision !== undefined && precision + recall > 0 ? (2 * precision * recall) / (precision + recall) : 0;
    out.push({ cut, precision, recall, f1 });
  }
  return out;
}

// bestCut is the cut-off with the best balance (F1); undefined when no
// cut-off finds any.
export function bestCut(c: Steps): CutPoint | undefined {
  let best: CutPoint | undefined;
  for (const p of cutCurve(c)) if (p.f1 > 0 && (!best || p.f1 > best.f1)) best = p;
  return best;
}

// catches gives, from the strictest cut-off to the loosest, the share of
// the others it wrongly says the label for (x) and of the real ones it
// catches (y); undefined when the scored examples were all one or the
// other, so there's nothing to tell apart.
export function catches(c: Steps): [number, number][] | undefined {
  const t = totals(c);
  if (t.real === 0 || t.other === 0) return undefined;
  const out: [number, number][] = [[0, 0]];
  for (let cut = c.real.length - 1; cut >= 0; cut--) {
    const a = atCut(c, cut);
    out.push([a.falseAlarms / t.other, a.caught / t.real]);
  }
  return out;
}

// rightWhenSaid gives, from the loosest cut-off to the strictest, the
// share of the real ones it catches (x) and of its sayings that are right
// (y), skipping cut-offs where it says it for none.
export function rightWhenSaid(c: Steps): [number, number][] | undefined {
  if (!catches(c)) return undefined;
  return cutCurve(c).filter((p) => p.precision !== undefined).map((p) => [p.recall, p.precision!]);
}

// pairWins is the area under catches: of one real and one other example,
// the chance the real one got the higher chance, ties counting half.
export function pairWins(c: Steps): number | undefined {
  const t = totals(c);
  if (t.real === 0 || t.other === 0) return undefined;
  let below = 0, area = 0;
  for (let i = 0; i < c.real.length; i++) {
    const o = n(c.other[i]);
    area += n(c.real[i]) * (below + o / 2);
    below += o;
  }
  return area / (t.real * t.other);
}

// SureBin is the examples given a chance of the label from `from` up to
// `to`: how many (count), the chance it gave on average (said, taking the
// middle of each step) and the share that really had the label (real).
export type SureBin = { from: number; to: number; count: number; said: number; real: number };

export function sureness(c: Steps, bins = 10): SureBin[] {
  const steps = c.real.length, per = steps / bins;
  const out: SureBin[] = [];
  for (let b = 0; b < bins; b++) {
    let count = 0, real = 0, said = 0;
    for (let i = Math.round(b * per); i < Math.round((b + 1) * per); i++) {
      const k = n(c.real[i]) + n(c.other[i]);
      count += k;
      real += n(c.real[i]);
      said += k * ((i + 0.5) / steps);
    }
    out.push({ from: b / bins, to: (b + 1) / bins, count, said: count ? said / count : 0, real: count ? real / count : 0 });
  }
  return out;
}

// honesty sums up how far its chances are from what really happened,
// weighting each bin by its examples: gap is the average distance, lean
// whether reality is higher (it's surer than it says, positive) or lower.
export function honesty(bins: SureBin[]): { gap: number; lean: number } | undefined {
  const total = bins.reduce((a, b) => a + b.count, 0);
  if (total === 0) return undefined;
  let gap = 0, lean = 0;
  for (const b of bins) {
    gap += (b.count / total) * Math.abs(b.real - b.said);
    lean += (b.count / total) * (b.real - b.said);
  }
  return { gap, lean };
}

// honestVerdict reads honesty in words: chances within 5 points of what
// happened are honest.
export function honestVerdict(h: { gap: number; lean: number }): "honest" | "modest" | "bold" {
  if (h.gap < 0.05) return "honest";
  return h.lean > 0 ? "modest" : "bold";
}

// exampleBin is a bin above a coin flip with enough examples to quote,
// the busiest such; undefined when none has 10.
export function exampleBin(bins: SureBin[]): SureBin | undefined {
  let best: SureBin | undefined;
  for (const b of bins) if (b.from >= 0.5 && b.count >= 10 && (!best || b.count > best.count)) best = b;
  return best;
}

// focus picks the label a two-label model's pictures are about: the rarer
// one, as that is usually the one people look for (who leaves, what's
// fraud); the second when they are even. With more labels, the first.
export function focus(support: readonly bigint[]): number {
  if (support.length !== 2) return 0;
  return support[0]! < support[1]! ? 0 : 1;
}

// ---- number models ----

export type Guess = { real: number; guess: number };

// within is the miss that `share` of the guesses are no further off than.
export function within(points: readonly Guess[], share: number): number {
  if (points.length === 0) return 0;
  const off = points.map((p) => Math.abs(p.guess - p.real)).sort((a, b) => a - b);
  return off[Math.min(off.length - 1, Math.max(0, Math.ceil(share * off.length) - 1))] ?? 0;
}

// closeness gives, for each guess from the closest to the furthest, how
// far off it was and the share of guesses at least that close.
export function closeness(points: readonly Guess[]): [number, number][] {
  const off = points.map((p) => Math.abs(p.guess - p.real)).sort((a, b) => a - b);
  return off.map((v, i) => [v, (i + 1) / off.length]);
}

// lean is how much too high (positive) or too low it guesses on average.
export function lean(points: readonly Guess[]): number {
  if (points.length === 0) return 0;
  return points.reduce((a, p) => a + (p.guess - p.real), 0) / points.length;
}

// Range is the guesses whose real answer is from lo to hi: how many, how
// far off they are on average (miss) and which way (lean).
export type Range = { lo: number; hi: number; count: number; miss: number; lean: number };

// ranges splits the guesses into up to `parts` ranges of the real answer
// holding about as many each, so every range has enough to say something.
export function ranges(points: readonly Guess[], parts = 4): Range[] {
  const sorted = [...points].sort((a, b) => a.real - b.real);
  if (sorted.length < parts * 5) parts = Math.max(1, Math.floor(sorted.length / 5));
  const out: Range[] = [];
  for (let k = 0; k < parts; k++) {
    const part = sorted.slice(Math.floor((k * sorted.length) / parts), Math.floor(((k + 1) * sorted.length) / parts));
    if (part.length === 0) continue;
    out.push({
      lo: part[0]!.real, hi: part.at(-1)!.real, count: part.length,
      miss: part.reduce((a, p) => a + Math.abs(p.guess - p.real), 0) / part.length,
      lean: lean(part),
    });
  }
  return out;
}

// worstRange is the range it misses by most, when that is clearly worse
// (by half again) than the average of the others; undefined otherwise.
export function worstRange(rs: readonly Range[]): Range | undefined {
  if (rs.length < 2) return undefined;
  const worst = rs.reduce((a, b) => (b.miss > a.miss ? b : a));
  const rest = rs.filter((r) => r !== worst);
  const others = rest.reduce((a, r) => a + r.miss, 0) / rest.length;
  return worst.miss > 1.5 * others ? worst : undefined;
}
