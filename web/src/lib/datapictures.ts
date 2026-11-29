// What the Check the data pictures say, worked out apart from how they
// are drawn so the sentences can be tested.

// closestPair is the pair of compared columns that rise and fall
// together most closely, either way; undefined with fewer than two.
export function closestPair(names: string[], matrix: number[]) {
  let best: { a: string; b: string; r: number } | undefined;
  for (let i = 0; i < names.length; i++) {
    for (let j = 0; j < i; j++) {
      const r = matrix[i * names.length + j] ?? 0;
      if (!best || Math.abs(r) > Math.abs(best.r)) best = { a: names[j]!, b: names[i]!, r };
    }
  }
  return best;
}

// pairSays says how closely two columns go together: "same" when keeping
// both adds little, "related" when each still adds something, "apart"
// when they hardly go together.
export function pairSays(r: number): "same" | "related" | "apart" {
  const a = Math.abs(r);
  return a >= 0.8 ? "same" : a >= 0.5 ? "related" : "apart";
}

// mapSays says how much rows with the same answer sit together on the
// map: for labels, how much more often a row's nearest neighbours share
// its answer than chance would have them; for a number, how closely a
// row's answer follows its neighbours'.
export function mapSays(neighbours: number, chance: number, number: boolean): "together" | "lean" | "mixed" {
  const lift = number ? neighbours : chance >= 1 ? 0 : (neighbours - chance) / (1 - chance);
  return lift >= 0.5 ? "together" : lift >= 0.2 ? "lean" : "mixed";
}

// oneIn puts a share as "1 in n" rows, n at least 2.
export function oneIn(share: number) {
  return share <= 0 ? 0 : Math.max(2, Math.round(1 / share));
}

// spreadSays says how evenly rows are spread over the answers counted:
// "even" when the rarest has at least 4 in 5 of an even share, "rare"
// when it is under 1 in 20 rows, "uneven" otherwise. rarest is its
// place in counts.
export function spreadSays(counts: number[], total: number): { kind: "even" | "uneven" | "rare"; rarest: number; share: number } {
  let rarest = 0;
  counts.forEach((c, i) => { if (c < counts[rarest]!) rarest = i; });
  const share = total > 0 ? (counts[rarest] ?? 0) / total : 0;
  const kind = counts.length >= 2 && share >= 0.8 / counts.length ? "even" : share < 0.05 ? "rare" : "uneven";
  return { kind, rarest, share };
}

// middle is the range of a number answer's bins that holds its middle 8
// rows in 10: from the bin the 10th in 100 rows falls in to the bin the
// 90th does.
export function middle(bins: { from: number; to: number; count: bigint }[]): [number, number] | undefined {
  const total = bins.reduce((s, b) => s + Number(b.count), 0);
  if (total === 0) return undefined;
  let seen = 0;
  let lo: number | undefined, hi: number | undefined;
  for (const b of bins) {
    seen += Number(b.count);
    if (lo === undefined && seen >= total * 0.1) lo = b.from;
    if (hi === undefined && seen >= total * 0.9) hi = b.to;
  }
  return [lo!, hi!];
}
