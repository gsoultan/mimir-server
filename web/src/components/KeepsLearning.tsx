import { useMutation } from "@connectrpc/connect-query";
import { Badge, Card, Group, Stack, Switch, Text, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";

import { message } from "../api/client";
import { JobStatus, TrainingService, type Job } from "../api/gen/mimir/v1/training_pb";
import { VisitService, type VisitForecast, type VisitPlan } from "../api/gen/mimir/v1/visit_pb";
import { allTrainingQueries, allVisitQueries, listVisitForecasts, listVisitPlans, whoAmI } from "../api/queries";
import { ago, percent } from "../lib/format";
import { repeatWord, score } from "../lib/training";
import { repeatText } from "../lib/visits";
import { t } from "../i18n";
import { AnchorLink } from "./links";

// KeepsLearning lists, in one place, everything that learns or is made
// again on its own: models, order forecasts and visit plans, with when
// next and how the last one went, and a switch to stop each.
export function KeepsLearning({ jobs, numbers }: { jobs: Job[]; numbers: Set<string> }) {
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: fs } = useSuspenseQuery(listVisitForecasts);
  const { data: ps } = useSuspenseQuery(listVisitPlans);
  const canChange = me.permissions.includes("models.write");
  const queryClient = useQueryClient();
  const done = async (name: string) => {
    await Promise.all([queryClient.invalidateQueries({ queryKey: allTrainingQueries }), queryClient.invalidateQueries({ queryKey: allVisitQueries })]);
    notifications.show({ message: t("{name} won't run again on its own.", { name }) });
  };
  const failed = (err: unknown) => notifications.show({ color: "red", message: message(err) });
  const stopJob = useMutation(TrainingService.method.setRepeat, { onError: failed });
  const stopForecast = useMutation(VisitService.method.setVisitForecastRepeat, { onError: failed });
  const stopPlan = useMutation(VisitService.method.setVisitPlanRepeat, { onError: failed });

  const models = jobs.filter((j) => j.repeatSeconds > 0n);
  const forecasts = fs.forecasts.filter((f) => f.repeatSeconds > 0n);
  const plans = ps.plans.filter((p) => p.repeatSeconds > 0n);
  const none = models.length + forecasts.length + plans.length === 0;

  return (
    <Card withBorder padding="lg">
      <Stack gap="sm">
        <Stack gap={2}>
          <Title order={2}>{t("Keeps learning")}</Title>
          <Text size="sm" c="dimmed">{t("Models, order forecasts and visit plans that run again on their own, so they keep up with new rows.")}</Text>
        </Stack>
        {none && (
          <Text size="sm" c="dimmed">
            {t("Nothing runs on its own yet. Turn it on from a model's run (Keep learning), an order forecast that reads a database (Learn again every week), or a visit plan that reads a database (Make it again).")}
          </Text>
        )}
        {models.map((j) => (
          <Item key={`j${j.id}`} kind={t("Model")} name={<AnchorLink to="/training/$id" params={{ id: j.id }} fw={600}>{j.name}</AnchorLink>}
            when={repeatWord(j.repeatSeconds)} next={j.nextRunTime ? ago(j.nextRunTime) : ""}
            last={j.status === JobStatus.FAILED ? t("Last pass failed") : j.status === JobStatus.SUCCEEDED ? t("Last pass: {score}", { score: score(j.accuracy, numbers.has(j.architecture)) }) : ""}
            canStop={canChange} stopping={stopJob.isPending}
            onStop={() => stopJob.mutate({ id: j.id, repeatSeconds: 0n }, { onSuccess: () => done(j.name) })} />
        ))}
        {forecasts.map((f) => (
          <Item key={`f${f.id}`} kind={t("Order forecast")} name={<AnchorLink to="/visits/forecasts/$id" params={{ id: f.id }} fw={600}>{f.name}</AnchorLink>}
            when={repeatWord(f.repeatSeconds)} next={f.nextRunTime ? ago(f.nextRunTime) : ""} last={forecastLast(f)}
            canStop={canChange} stopping={stopForecast.isPending}
            onStop={() => stopForecast.mutate({ id: f.id, repeatSeconds: 0n }, { onSuccess: () => done(f.name) })} />
        ))}
        {plans.map((p) => (
          <Item key={`p${p.id}`} kind={t("Visit plan")} name={<AnchorLink to="/visits/$id" params={{ id: p.id }} fw={600}>{p.name}</AnchorLink>}
            when={repeatText(p).toLowerCase()} next={p.nextRunTime ? ago(p.nextRunTime) : ""} last={planLast(p)}
            canStop={canChange} stopping={stopPlan.isPending}
            onStop={() => stopPlan.mutate({ id: p.id, repeatSeconds: 0n }, { onSuccess: () => done(p.name) })} />
        ))}
      </Stack>
    </Card>
  );
}

function forecastLast(f: VisitForecast): string {
  if (f.error || f.status === JobStatus.FAILED) return t("Last teaching failed");
  if (f.ready && f.chanceScore > 0) return t("Order or not, right {score}", { score: percent(f.chanceScore) });
  return "";
}

function planLast(p: VisitPlan): string {
  if (p.error || p.status === JobStatus.FAILED) return t("Last plan failed");
  if (p.runs > 0) return t("{visits} visits, {covered} of likely orders", { visits: Number(p.visits).toLocaleString(), covered: percent(p.covered) });
  return "";
}

function Item({ kind, name, when, next, last, canStop, stopping, onStop }: { kind: string; name: ReactNode; when: string; next: string; last: string; canStop: boolean; stopping: boolean; onStop: () => void }) {
  return (
    <Group justify="space-between" wrap="wrap" gap="sm" className="border-t border-[var(--mantine-color-default-border)] pt-3">
      <div className="min-w-0 flex-1 basis-[260px]">
        <Group gap="xs" wrap="wrap"><Badge variant="light" color="gray">{kind}</Badge>{name}</Group>
        <Text size="sm" c="dimmed" mt={2}>
          {next ? t("Runs {when}, next {next}.", { when, next }) : t("Runs {when}.", { when })}{last ? ` ${last}.` : ""}
        </Text>
      </div>
      {canStop && <Switch checked label={t("On")} disabled={stopping} onChange={onStop} aria-label={t("Keep running on its own")} />}
    </Group>
  );
}
