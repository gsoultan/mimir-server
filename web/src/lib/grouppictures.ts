// What a grouping run's pictures say, worked out apart from how they are
// drawn so the sentences can be tested.

type Fit = { k: number; score: number };

// apartness says how clearly rows fall into groups by their mean
// silhouette: "apart" when the groups stand well apart, "clear" when
// some rows sit in between, "overlap" when the groups are rough.
export function apartness(score: number): "apart" | "clear" | "overlap" {
  return score >= 0.5 ? "apart" : score >= 0.25 ? "clear" : "overlap";
}

// bestFit is the number of groups that fit best; undefined with none.
export function bestFit(fits: Fit[]) {
  return fits.reduce<Fit | undefined>((b, f) => (!b || f.score > b.score ? f : b), undefined);
}

// suggestion is the number of groups to offer instead of chosen: the
// best fit when chosen isn't it, else the next best, else nothing.
export function suggestion(fits: Fit[], chosen: number) {
  const best = bestFit(fits);
  if (best && best.k !== chosen) return best.k;
  return bestFit(fits.filter((f) => f.k !== chosen))?.k;
}

// close says another number of groups fits almost as well as the best,
// within 0.03 either way, so either is a fair pick.
export function close(fits: Fit[], k: number) {
  const best = fits.find((f) => f.k === k);
  if (!best) return undefined;
  return bestFit(fits.filter((f) => f.k !== k && Math.abs(best.score - f.score) <= 0.03));
}

// misfits is the share of a group's counted rows that sit nearer
// another group: those with a silhouette under 0, the first half of its
// bins from -1 to 1.
export function misfits(bins: bigint[]) {
  const total = bins.reduce((s, b) => s + Number(b), 0);
  if (total === 0) return 0;
  const below = bins.slice(0, Math.floor(bins.length / 2)).reduce((s, b) => s + Number(b), 0);
  return below / total;
}
