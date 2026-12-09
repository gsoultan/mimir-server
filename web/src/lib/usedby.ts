import { useQuery } from "@tanstack/react-query";

import { listCollections, listScorings, listSolutions, listVisitForecasts, listVisitPlans, whoAmI } from "../api/queries";
import { t } from "../i18n";
import { fromOrders } from "./forecasts";

// Use is one thing that asks a model for answers: a visit plan, a scored
// list, a document collection, or the order forecast a model is part of.
export type Use = { kind: "plan" | "scoring" | "collection" | "forecast" | "solution"; id: string; name: string };

// forecastKey is the key an order forecast's uses are kept under, since a
// forecast is a model made of two others and has its own id.
export const forecastKey = (id: string) => "forecast:" + id;

// solutionKey is the key a built solution's uses are kept under: other
// solutions that ask it, and plans it ranks.
export const solutionKey = (id: string) => "solution:" + id;

// useUsedBy maps each model id (and forecastKey for order forecasts) to
// what uses it, from the lists the person may read. App keys aren't tied
// to one model, so apps show in a model's "How it does in use" instead.
export function useUsedBy(): Map<string, Use[]> {
  const { data: me } = useQuery(whoAmI);
  const can = (p: string) => me?.permissions.includes(p) ?? false;
  const plans = useQuery({ ...listVisitPlans, enabled: can("models.read") });
  const forecasts = useQuery({ ...listVisitForecasts, enabled: can("models.read") });
  const scorings = useQuery({ ...listScorings, enabled: can("models.write") });
  const collections = useQuery({ ...listCollections, enabled: can("models.read") });
  const solutions = useQuery({ ...listSolutions, enabled: can("models.read") });

  const uses = new Map<string, Use[]>();
  const add = (key: string, u: Use) => {
    if (!key) return;
    const list = uses.get(key) ?? [];
    if (!list.some((x) => x.kind === u.kind && x.id === u.id)) list.push(u);
    uses.set(key, list);
  };
  for (const p of plans.data?.plans ?? []) {
    const u: Use = { kind: "plan", id: p.id, name: p.name };
    if (p.forecastId) add(forecastKey(p.forecastId), u);
    else if (p.solutionId) add(solutionKey(p.solutionId), u);
    else add(p.modelId, u);
  }
  // A model taught from orders is its own model, asked through its
  // orders: what asks it uses the model.
  const fromOrdersModel = new Map((forecasts.data?.forecasts ?? []).filter(fromOrders).map((f) => [f.id, f.chanceModelId || f.amountModelId]));
  for (const f of forecasts.data?.forecasts ?? []) {
    if (fromOrders(f)) continue;
    const u: Use = { kind: "forecast", id: f.id, name: f.name };
    add(f.chanceModelId, u);
    add(f.amountModelId, u);
  }
  for (const s of solutions.data?.solutions ?? []) {
    const u: Use = { kind: "solution", id: s.id, name: s.name };
    for (const q of s.steps?.questions ?? []) {
      add(q.solutionId ? solutionKey(q.solutionId) : q.forecastId ? forecastKey(q.forecastId) : q.modelId, u);
      if (q.forecastId) add(fromOrdersModel.get(q.forecastId) ?? "", u);
    }
  }
  for (const s of scorings.data?.scorings ?? []) add(s.modelId, { kind: "scoring", id: s.id, name: s.name });
  for (const c of collections.data?.collections ?? []) {
    const u: Use = { kind: "collection", id: c.id, name: c.name };
    add(c.embeddingModelId, u);
    add(c.languageModelId, u);
  }
  return uses;
}

// useKind is a use's kind in a word or two.
export function useKind(u: Use): string {
  switch (u.kind) {
    case "plan": return t("Visit plan");
    case "scoring": return t("Scored list");
    case "collection": return t("Documents");
    case "forecast": return t("Part of an order forecast");
    case "solution": return t("Solution");
  }
}

// usedBySummary counts a model's uses in a few words, such as
// "2 visit plans · 1 scored list".
export function usedBySummary(uses: Use[] | undefined): string {
  if (!uses || uses.length === 0) return "";
  const n = (k: Use["kind"]) => uses.filter((u) => u.kind === k).length;
  const parts: string[] = [];
  const plans = n("plan"), scorings = n("scoring"), collections = n("collection"), forecasts = n("forecast"), solutions = n("solution");
  if (solutions) parts.push(solutions === 1 ? t("1 solution") : t("{n} solutions", { n: solutions }));
  if (plans) parts.push(plans === 1 ? t("1 visit plan") : t("{n} visit plans", { n: plans }));
  if (scorings) parts.push(scorings === 1 ? t("1 scored list") : t("{n} scored lists", { n: scorings }));
  if (collections) parts.push(collections === 1 ? t("1 document collection") : t("{n} document collections", { n: collections }));
  if (forecasts) parts.push(forecasts === 1 ? t("1 order forecast") : t("{n} order forecasts", { n: forecasts }));
  return parts.join(" · ");
}
