import { Badge, Button, Card, Group, Progress, Stack, Text, ThemeIcon, Title } from "@mantine/core";
import { IconChartLine, IconDownload, IconPlus, IconRoute } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { listVisitForecasts, listVisitPlans, whoAmI } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { Row, RowList } from "../../../components/ui";
import { ago } from "../../../lib/format";
import { forecastState, forecastTeaching, forecastTone } from "../../../lib/forecasts";
import { planDays, planProgress, planStatus, planWaiting, repeatText, visitsURL } from "../../../lib/visits";
import { t } from "../../../i18n";
import { count } from "../../../lib/templates";

export const Route = createFileRoute("/_app/visits/")({
  loader: ({ context }) => Promise.all([context.queryClient.ensureQueryData(listVisitPlans), context.queryClient.ensureQueryData(listVisitForecasts)]),
  component: VisitPlans,
});

function VisitPlans() {
  const { data } = useSuspenseQuery({ ...listVisitPlans, refetchInterval: (q) => (q.state.data?.plans.some(planWaiting) ? 2000 : false) });
  const { data: me } = useSuspenseQuery(whoAmI);
  const canMake = me.permissions.includes("models.write");
  const make = canMake && <ButtonLink to="/visits/new" leftSection={<IconRoute size={18} />}>{t("Plan visits")}</ButtonLink>;

  return (
    <Page
      title={t("Plan visits")}
      crumbs={[{ label: t("Try a model"), to: "/try" }, { label: t("Plan visits") }]}
      intro={t("Give each salesperson a route for the next 1 to 7 days: the customers most likely to order, in a sensible order, each day. Plans from a database can be made again every morning.")}
      actions={data.plans.length > 0 && make}
    >
      {data.plans.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <ThemeIcon size={44} radius="xl" variant="light" mx="auto" mb="sm"><IconRoute size={22} /></ThemeIcon>
          <Text fw={650}>{t("No visit plans yet")}</Text>
          <Text c="dimmed" mb="md">{t("Bring your customers with their places and salespeople, and try a plan before you make it.")}</Text>
          {make && <Group justify="center">{make}</Group>}
        </Card>
      ) : (
        <RowList>
          {data.plans.map((p) => (
            <Row
              key={p.id}
              tone={p.error || p.status === JobStatus.FAILED ? "bad" : planWaiting(p) ? "busy" : Number(p.needLook) > 0 ? "warn" : "ok"}
              icon={<IconRoute size={20} />}
              title={<Group gap="xs" wrap="nowrap">
                <AnchorLink fw={650} truncate to="/visits/$id" params={{ id: p.id }} c="inherit">{p.name}</AnchorLink>
                {p.repeatSeconds > 0n && <Badge variant="light" color="gray">{repeatText(p)}</Badge>}
              </Group>}
              detail={<>
                {planDays(p) || count(p.days, "day")} · {p.forecastName || p.modelName || t("by priority")} · {p.endTime ? t("made {endTime}", { endTime: ago(p.endTime) }) : t("asked {createTime}", { createTime: ago(p.createTime) })}<br />
                <Text span c={p.error ? "red" : undefined} size="sm">
                  {p.error || planStatus(p)}
                  {!planWaiting(p) && Number(p.needLook) > 0 ? t(" · {n1} need a look", { n1: Number(p.needLook).toLocaleString() }) : ""}
                </Text>
              </>}
              extra={planWaiting(p) && <Progress value={planProgress(p)} color="violet" size="sm" mt={8} maw={380} animated aria-label={t("Progress")} />}
            >
              {p.runs > 0 && !planWaiting(p) && <Button size="xs" variant="default" component="a" href={visitsURL(p.id)} download leftSection={<IconDownload size={14} />}>{t("Download")}</Button>}
            </Row>
          ))}
        </RowList>
      )}
      <Forecasts canMake={canMake} />
    </Page>
  );
}

// Forecasts lists the team's sales forecasts, which plans can rank by.
function Forecasts({ canMake }: { canMake: boolean }) {
  const { data } = useSuspenseQuery({ ...listVisitForecasts, refetchInterval: (q) => (q.state.data?.forecasts.some(forecastTeaching) ? 3000 : false) });
  return (
    <Stack gap="sm" mt="md">
      <Group justify="space-between" align="end">
        <div>
          <Title order={2}>{t("Sales forecasts")}</Title>
          <Text size="sm" c="dimmed">{t("Learned from your orders and visits: who will likely order in the coming days, and how much. A plan can visit them first.")}</Text>
        </div>
        {canMake && <ButtonLink to="/visits/forecasts/new" variant="default" leftSection={<IconPlus size={16} />}>{t("New sales forecast")}</ButtonLink>}
      </Group>
      {data.forecasts.length === 0 ? (
        <Card withBorder padding="lg"><Text size="sm" c="dimmed">{t("No sales forecasts yet. Bring your order history to rank visits by what customers will likely buy.")}</Text></Card>
      ) : (
        <RowList>
          {data.forecasts.map((f) => (
            <Row key={f.id} tone={forecastTone(f)} icon={<IconChartLine size={20} />}
              title={<Group gap="xs" wrap="nowrap">
                <AnchorLink fw={650} truncate to="/visits/forecasts/$id" params={{ id: f.id }} c="inherit">{f.name}</AnchorLink>
                {f.repeatSeconds > 0n && <Badge variant="light" color="gray">{t("Every week")}</Badge>}
              </Group>}
              detail={<>
                {t("{customers} customers · {orders} orders", { customers: (f.findings?.customers ?? 0).toLocaleString(), orders: (f.findings?.orders ?? 0).toLocaleString() })}
                {f.taughtTime ? t(" · taught {when}", { when: ago(f.taughtTime) }) : ""}<br />
                <Text span size="sm" c={forecastTone(f) === "bad" ? "red" : undefined}>{forecastState(f)}</Text>
              </>}
            />
          ))}
        </RowList>
      )}
    </Stack>
  );
}
