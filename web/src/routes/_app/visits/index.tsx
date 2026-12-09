import { Badge, Button, Card, Group, Progress, Text, ThemeIcon } from "@mantine/core";
import { IconArrowRight, IconDownload, IconInfoCircle, IconPlus, IconRoute } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import type { VisitPlan } from "../../../api/gen/mimir/v1/visit_pb";
import { listVisitPlans, whoAmI } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { HowItWorks } from "../../../components/HowItWorks";
import { Page } from "../../../components/Page";
import { Row, RowList } from "../../../components/ui";
import { ago } from "../../../lib/format";
import { planDays, planProgress, planStatus, planWaiting, repeatText, visitsURL } from "../../../lib/visits";
import { t } from "../../../i18n";
import { count } from "../../../lib/templates";

export const Route = createFileRoute("/_app/visits/")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listVisitPlans),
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
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Plan visits") }]}
      intro={t("Give each salesperson a route for the next 1 to 7 days: the customers most likely to order, in a sensible order, each day. Plans from a database can be made again every morning.")}
      actions={<Group gap="xs"><HowItWorks kind="visits" />{data.plans.length > 0 && make}</Group>}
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
                {planDays(p) || count(p.days, "day")} · <RankedBy plan={p} /> · {p.endTime ? t("made {endTime}", { endTime: ago(p.endTime) }) : t("asked {createTime}", { createTime: ago(p.createTime) })}<br />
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
      <UsesModel canMake={canMake} />
    </Page>
  );
}

// RankedBy names the model a plan ranks customers by, as a link to it:
// plans don't learn, models do.
function RankedBy({ plan: p }: { plan: VisitPlan }) {
  if (p.forecastId) return <>{t("ranks by")}{" "}<AnchorLink size="sm" to="/visits/forecasts/$id" params={{ id: p.forecastId }}>{p.forecastName || t("a deleted order forecast")}</AnchorLink></>;
  if (p.modelId) return <>{t("ranks by")}{" "}<AnchorLink size="sm" to="/models/$id" params={{ id: p.modelId }}>{p.modelName || t("a deleted model")}</AnchorLink></>;
  return <>{t("by priority")}</>;
}

// UsesModel says where the learning happens: a plan uses a model's answers,
// and the models, order forecasts too, are taught in Models.
function UsesModel({ canMake }: { canMake: boolean }) {
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group wrap="wrap" align="center" gap="md">
        <ThemeIcon variant="light" size={38} radius="md" color="gray"><IconInfoCircle size={22} /></ThemeIcon>
        <div className="min-w-0 flex-1 basis-[260px]">
          <Text fw={700}>{t("Plans don't learn, they use a model")}</Text>
          <Text size="sm" c="dimmed">{t("Each plan asks a model which customers will likely order, then turns the answers into routes. To rank better, teach the model: order forecasts are in Models, with their training, checks and keep-learning settings.")}</Text>
        </div>
        <Group gap="xs">
          <ButtonLink variant="default" to="/models" rightSection={<IconArrowRight size={16} />}>{t("Go to Models")}</ButtonLink>
          {canMake && <ButtonLink variant="subtle" to="/visits/forecasts/new" leftSection={<IconPlus size={16} />}>{t("New order forecast")}</ButtonLink>}
        </Group>
      </Group>
    </Card>
  );
}
