import { timestampMs } from "@bufbuild/protobuf/wkt";

import { JobStatus, type Job } from "../api/gen/mimir/v1/training_pb";
import type { VisitForecast, VisitPlan } from "../api/gen/mimir/v1/visit_pb";
import { active } from "./training";

// RunGroup is one row of the Training page: a model with every run it has
// had, an order forecast or model from orders with the runs it started, or
// a visit plan made again on its own (which has no runs). runs are newest
// first.
export type RunGroup =
  | { kind: "model"; key: string; name: string; runs: Job[] }
  | { kind: "forecast"; key: string; name: string; forecast: VisitForecast; runs: Job[] }
  | { kind: "plan"; key: string; name: string; plan: VisitPlan; runs: Job[] };

const taughtFromHistory = "Taught from a history; a solution asks it by id.";
const taughtFromOrders = "Taught from orders; a solution asks it by customer_id.";
const taughtByForecast = "Taught by the visit forecast ";

const millis = (j: Job) => (j.createTime ? timestampMs(j.createTime) : 0);

// forecastOf finds the forecast that started a run: the one it names, the
// one whose last teaching it is, or for a run from before runs named
// theirs, the only forecast its name and description fit.
export function forecastOf(j: Pick<Job, "id" | "name" | "description" | "forecastId">, forecasts: VisitForecast[]): VisitForecast | undefined {
  if (j.forecastId) return forecasts.find((f) => f.id === j.forecastId);
  const current = forecasts.find((f) => f.chanceJobId === j.id || f.amountJobId === j.id);
  if (current) return current;
  const fits = forecasts.filter((f) => ((f.history ? j.description === taughtFromHistory : j.description === taughtFromOrders) && j.name === f.name) || j.description === taughtByForecast + f.name + ".");
  return fits.length === 1 ? fits[0] : undefined;
}

// taughtThrough says a run was started by a model from a history, a model
// from orders or an order forecast, by what the server wrote on it.
export const taughtThrough = (description: string): "history" | "orders" | undefined =>
  description === taughtFromHistory ? "history" : description === taughtFromOrders || description.startsWith(taughtByForecast) ? "orders" : undefined;

// groupRuns puts each run under what it belongs to. Runs of one model,
// the first run and its keep-learning passes, share a row; runs a
// forecast started go under the forecast.
export function groupRuns(jobs: Job[], forecasts: VisitForecast[], plans: VisitPlan[]): RunGroup[] {
  const byForecast = new Map<string, Job[]>();
  const rest: Job[] = [];
  for (const j of jobs) {
    const f = forecastOf(j, forecasts);
    if (f) byForecast.set(f.id, [...(byForecast.get(f.id) ?? []), j]);
    else rest.push(j);
  }

  // Join runs of the same model: a pass names its first run (parentId),
  // makes the same model, or continues one (baseModelId).
  const root = new Map<string, string>(rest.map((j) => [j.id, j.id]));
  const find = (id: string): string => {
    let r = id;
    while (root.get(r) !== r) r = root.get(r)!;
    root.set(id, r);
    return r;
  };
  const join = (a: string, b: string) => {
    if (root.has(a) && root.has(b)) root.set(find(a), find(b));
  };
  const firstOfModel = new Map<string, string>();
  for (const j of rest) {
    if (j.parentId) join(j.id, j.parentId);
    if (j.modelId) {
      const other = firstOfModel.get(j.modelId);
      if (other) join(j.id, other);
      else firstOfModel.set(j.modelId, j.id);
    }
  }
  for (const j of rest) {
    const other = j.baseModelId && firstOfModel.get(j.baseModelId);
    if (other) join(j.id, other);
  }
  const byModel = new Map<string, Job[]>();
  for (const j of rest) byModel.set(find(j.id), [...(byModel.get(find(j.id)) ?? []), j]);

  const newestFirst = (runs: Job[]) => [...runs].sort((a, b) => millis(b) - millis(a));
  const groups: RunGroup[] = [];
  for (const [key, runs] of byModel) {
    const sorted = newestFirst(runs);
    groups.push({ kind: "model", key: "model:" + key, name: sorted[0]?.name ?? "", runs: sorted });
  }
  for (const f of forecasts) {
    const runs = newestFirst(byForecast.get(f.id) ?? []);
    // A forecast never taught and not set to learn again isn't training.
    if (runs.length === 0 && f.repeatSeconds === 0n) continue;
    groups.push({ kind: "forecast", key: "forecast:" + f.id, name: f.name, forecast: f, runs });
  }
  for (const p of plans) {
    if (p.repeatSeconds > 0n) groups.push({ kind: "plan", key: "plan:" + p.id, name: p.name, plan: p, runs: [] });
  }
  return groups.sort((a, b) => lastTouched(b) - lastTouched(a));
}

function lastTouched(g: RunGroup): number {
  const latest = g.runs[0];
  if (latest) return millis(latest);
  const ts = g.kind === "forecast" ? g.forecast.createTime : g.kind === "plan" ? g.plan.createTime : undefined;
  return ts ? timestampMs(ts) : 0;
}

// latestDone is the newest run that made a model.
export const latestDone = (g: RunGroup) => g.runs.find((j) => j.status === JobStatus.SUCCEEDED && j.modelId);

// busy says a run of the group is waiting or learning.
export const busy = (g: RunGroup) => g.runs.some(active);

// repeats says the group learns (or is made) again on its own.
export function repeats(g: RunGroup): boolean {
  switch (g.kind) {
    case "forecast": return g.forecast.repeatSeconds > 0n;
    case "plan": return g.plan.repeatSeconds > 0n;
    case "model": return g.runs.some((j) => j.repeatSeconds > 0n);
  }
}

// sameNames counts the rows that share each name, to point out twins.
export function sameNames(groups: RunGroup[]): Map<string, number> {
  const n = new Map<string, number>();
  for (const g of groups) n.set(g.name.trim().toLowerCase(), (n.get(g.name.trim().toLowerCase()) ?? 0) + 1);
  return n;
}
