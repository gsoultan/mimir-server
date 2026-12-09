import { useMutation } from "@connectrpc/connect-query";
import { notifications } from "@mantine/notifications";
import { IconFileText, IconMessageQuestion, IconPhoto, IconRoute, type Icon } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { message } from "../api/client";
import type { Collection } from "../api/gen/mimir/v1/document_pb";
import { SolutionService, type SolutionPin } from "../api/gen/mimir/v1/solution_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import type { VisitPlan } from "../api/gen/mimir/v1/visit_pb";
import { listCollections, listModels, listSolutionPins, listVisitPlans } from "../api/queries";
import type { Tone } from "../components/ui";
import { t } from "../i18n";
import { planStatus, planWaiting, repeatText } from "./visits";

// A solution puts models to work. Today there are three kinds, each with
// its own pages: visit plans, document collections and Ask your data.
export type SolutionKind = "visits" | "documents" | "ask";

export const solutionKinds: { id: SolutionKind; label: string }[] = [
  { id: "visits", label: t("Plan visits") },
  { id: "documents", label: t("Ask your documents") },
  { id: "ask", label: t("Ask your data") },
];

export const kindColor: Record<SolutionKind, string> = { visits: "teal", documents: "blue", ask: "grape" };

// Where a solution's page is, as a typed link.
export type SolutionLink =
  | { to: "/visits/$id"; params: { id: string } }
  | { to: "/documents/$id"; params: { id: string } }
  | { to: "/ask" };

export type Solution = {
  kind: SolutionKind;
  ref: string; // the plan's or collection's id; "" for Ask your data
  name: string;
  icon: Icon;
  about: string; // what each row or item is, in a few words
  asks: string[]; // the questions it asks, or what it does
  out: string; // where the results go
  tone: Tone;
  status: string;
  link: SolutionLink;
};

export const pinKey = (kind: string, ref: string) => `${kind}:${ref}`;

function planSolution(p: VisitPlan): Solution {
  const asks = p.forecastId
    ? [t("Will they order? · {name}", { name: p.forecastName || t("a deleted order forecast") }), t("How much? · {name}", { name: p.forecastName || t("a deleted order forecast") })]
    : p.modelId ? [t("Who to visit first? · {name}", { name: p.modelName || t("a deleted model") })] : [t("Who to visit first? · by a priority column")];
  const tone: Tone = p.error || p.status === JobStatus.FAILED ? "bad" : planWaiting(p) ? "busy" : Number(p.needLook) > 0 ? "warn" : p.runs > 0 ? "ok" : "idle";
  return {
    kind: "visits", ref: p.id, name: p.name, icon: IconRoute,
    about: t("Each row: a customer"),
    asks,
    out: p.repeatSeconds > 0n ? t("Routes for each salesperson, {when}", { when: repeatText(p) }) : t("Routes for each salesperson"),
    tone, status: p.error ? t("Failed") : planStatus(p) || t("Not made yet"),
    link: { to: "/visits/$id", params: { id: p.id } },
  };
}

function collectionSolution(c: Collection): Solution {
  const photos = c.kind === "photos";
  return {
    kind: "documents", ref: c.id, name: c.name, icon: photos ? IconPhoto : IconFileText,
    about: photos ? (c.documents === 1 ? t("1 photo") : t("{n} photos", { n: c.documents.toLocaleString() })) : (c.documents === 1 ? t("1 document") : t("{n} documents", { n: c.documents.toLocaleString() })),
    asks: [photos ? t("Finds photos by what they show") : t("Answers questions from these documents")],
    out: c.apiName ? t("Here, in connected apps and by API") : t("Here and in connected apps"),
    tone: c.documents > 0 ? "ok" : "idle",
    status: c.documents > 0 ? t("Ready") : t("Empty"),
    link: { to: "/documents/$id", params: { id: c.id } },
  };
}

function askSolution(hasLanguage: boolean): Solution {
  return {
    kind: "ask", ref: "", name: t("Ask your data"), icon: IconMessageQuestion,
    about: t("Your data and models"),
    asks: [t("Answers questions in plain words")],
    out: t("Here and in connected apps"),
    tone: hasLanguage ? "ok" : "idle",
    status: hasLanguage ? t("Ready") : t("Needs a language model"),
    link: { to: "/ask" },
  };
}

// useSolutions lists every solution the person can open, newest kinds
// first: visit plans, document collections, then Ask your data.
export function useSolutions(): { solutions: Solution[]; loading: boolean } {
  const plans = useQuery({ ...listVisitPlans, refetchInterval: (q) => (q.state.data?.plans.some(planWaiting) ? 3000 : false) });
  const collections = useQuery(listCollections);
  const models = useQuery(listModels);
  const hasLanguage = !!models.data?.models.some((m) => m.language);
  const solutions = [
    ...(plans.data?.plans ?? []).map(planSolution),
    ...(collections.data?.collections ?? []).map(collectionSolution),
    askSolution(hasLanguage),
  ];
  return { solutions, loading: plans.isPending || collections.isPending };
}

// usePins gives the person's pinned solutions, in menu order, and ways to
// change them.
export function usePins() {
  const queryClient = useQueryClient();
  const { data } = useQuery(listSolutionPins);
  const pins = data?.pins ?? [];
  const set = (next: SolutionPin[]) => queryClient.setQueryData(listSolutionPins.queryKey, (old) => old ? { ...old, pins: next } : old);
  const fail = (err: unknown) => notifications.show({ color: "red", message: message(err) });
  const pin = useMutation(SolutionService.method.pinSolution, { onSuccess: (r) => set(r.pins), onError: fail });
  const unpin = useMutation(SolutionService.method.unpinSolution, { onSuccess: (r) => set(r.pins), onError: fail });
  const pinned = (kind: string, ref: string) => pins.some((p) => p.kind === kind && p.ref === ref);
  const toggle = (kind: string, ref: string) =>
    pinned(kind, ref) ? unpin.mutate({ pin: { kind, ref } }) : pin.mutate({ pin: { kind, ref } });
  return { pins, pinned, toggle, busy: pin.isPending || unpin.isPending };
}

// usePinnedSolutions resolves pins to solutions for the menu. It reads
// plans and collections only when something of theirs is pinned; a pin
// whose solution isn't loaded yet is left out until it is.
export function usePinnedSolutions(pins: SolutionPin[]): Solution[] {
  const plans = useQuery({ ...listVisitPlans, enabled: pins.some((p) => p.kind === "visits") });
  const collections = useQuery({ ...listCollections, enabled: pins.some((p) => p.kind === "documents") });
  const models = useQuery({ ...listModels, enabled: pins.some((p) => p.kind === "ask") });
  return pins.flatMap((p): Solution[] => {
    if (p.kind === "visits") {
      const plan = plans.data?.plans.find((x) => x.id === p.ref);
      return plan ? [planSolution(plan)] : [];
    }
    if (p.kind === "documents") {
      const c = collections.data?.collections.find((x) => x.id === p.ref);
      return c ? [collectionSolution(c)] : [];
    }
    if (p.kind === "ask") return [askSolution(!!models.data?.models.some((m) => m.language))];
    return [];
  });
}

// linkPath is where a solution's link goes, to tell which one is open.
export function linkPath(l: SolutionLink): string {
  return "params" in l ? l.to.replace("$id", l.params.id) : l.to;
}

// SolutionLinkTo is a link to a solution's page.
export function SolutionLinkTo({ link: l, className, children }: { link: SolutionLink; className?: string; children: ReactNode }) {
  if (l.to === "/visits/$id") return <Link to="/visits/$id" params={l.params} className={className}>{children}</Link>;
  if (l.to === "/documents/$id") return <Link to="/documents/$id" params={l.params} className={className}>{children}</Link>;
  return <Link to="/ask" className={className}>{children}</Link>;
}
