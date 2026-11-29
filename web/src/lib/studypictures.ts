// What the "Would more examples help?" pictures say, worked out apart
// from how they are drawn so the sentences can be tested. Scores are
// shares from 0 to 1.

type Point = { rows: number; test: number; learned: number };
type Pass = { pass: number; test: number; learned: number };

// moreSays says whether more examples would likely help, from how fast
// the score on new examples rose over the last stretch of the curve: the
// slope of the score against the doublings of the examples, fitted
// through the last three points (two when there are only two), so one
// noisy point doesn't decide it. gain is what doubling the examples
// would likely add at that rate: "yes" for 2 points or more, "little"
// for half a point or more, "no" below. Undefined with fewer than two
// points.
export function moreSays(curve: Point[]): { kind: "yes" | "little" | "no"; gain: number } | undefined {
  if (curve.length < 2) return undefined;
  const pts = curve.slice(-3).filter((p) => p.rows > 0);
  const xs = pts.map((p) => Math.log2(p.rows)), ys = pts.map((p) => p.test);
  const mx = xs.reduce((a, b) => a + b, 0) / xs.length, my = ys.reduce((a, b) => a + b, 0) / ys.length;
  const sxx = xs.reduce((a, x) => a + (x - mx) ** 2, 0);
  const slope = sxx > 1e-9 ? xs.reduce((a, x, i) => a + (x - mx) * (ys[i]! - my), 0) / sxx : 0;
  const gain = Math.max(0, slope);
  return { kind: gain >= 0.02 ? "yes" : gain >= 0.005 ? "little" : "no", gain };
}

// margin is how far a score on n examples could be from the score on
// all new ones, 95% of the time: 1.96 standard errors of a share.
export function margin(score: number, n: number) {
  return n > 0 ? 1.96 * Math.sqrt(Math.max(score * (1 - score), 0) / n) : 0;
}

// gapSays says how much better it does on what it learned from than on
// new examples, with all of them: "wide" for 10 points or more that
// didn't close as it learned from more, "closing" for 10 or more that
// did, "narrow" below. Undefined without a curve.
export function gapSays(curve: Point[]): "wide" | "closing" | "narrow" | undefined {
  if (curve.length === 0) return undefined;
  const gap = (p: Point) => p.learned - p.test;
  const last = gap(curve[curve.length - 1]!);
  if (last < 0.1) return "narrow";
  return curve.length > 1 && last < gap(curve[0]!) - 0.05 ? "closing" : "wide";
}

// steadySays says how much the score moves with which examples are kept
// aside: "steady" when the splits are within 5 points of each other,
// "varies" within 12, "shaky" above. luck says this run's score sits
// over 2 points above every split, so it was likely lucky in which
// examples it was scored on; unlucky, under every split.
export function steadySays(splits: number[], run: number) {
  if (splits.length === 0) return undefined;
  const lo = Math.min(...splits), hi = Math.max(...splits);
  const spread = hi - lo;
  const kind: "steady" | "varies" | "shaky" = spread <= 0.05 ? "steady" : spread <= 0.12 ? "varies" : "shaky";
  const luck: "lucky" | "unlucky" | undefined = run > hi + 0.02 ? "lucky" : run < lo - 0.02 ? "unlucky" : undefined;
  return { kind, lo, hi, luck };
}

// bestPass is the number of passes that scores best on new examples, the
// fewest of those within half a point of the best; then whether the run
// should have made "more" or "fewer" passes than ran, for at least a
// point more, or whether ran was "about right". Undefined with no passes.
export function bestPass(passes: Pass[], ran: number) {
  if (passes.length === 0) return undefined;
  const top = Math.max(...passes.map((p) => p.test));
  const best = passes.find((p) => p.test >= top - 0.005)!;
  const now = passes.find((p) => p.pass === ran) ?? passes[passes.length - 1]!;
  const better = best.test - now.test >= 0.01;
  const kind: "more" | "fewer" | "right" = better ? (best.pass > ran ? "more" : "fewer") : "right";
  // After the best, still better at what it learned from but worse at new
  // examples: it starts to remember rather than understand.
  const later = passes.filter((p) => p.pass > best.pass);
  const remembers = later.length > 0 && later[later.length - 1]!.learned > best.learned + 0.01 && later[later.length - 1]!.test < best.test - 0.01;
  return { best: best.pass, test: best.test, now: now.test, kind, remembers };
}
