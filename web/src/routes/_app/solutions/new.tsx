import { Badge, Card, Group, SimpleGrid, Text, ThemeIcon, Title } from "@mantine/core";
import { IconArrowRight, IconChartLine, IconFileText, IconMessageQuestion, IconRoute, IconSparkles, IconUsersPlus, type Icon } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { listModels, whoAmI } from "../../../api/queries";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/solutions/new")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listModels),
  component: NewSolution,
});

function NewSolution() {
  const { data: models } = useSuspenseQuery(listModels);
  const language = models.models.some((m) => m.language);
  const forecasting = models.models.some((m) => !m.language);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canMake = me.permissions.includes("models.write");
  return (
    <Page
      title={t("New solution")}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution") }]}
      intro={t("Build your own from any of your models and your own data, or start from a ready-made one.")}
    >
      {canMake && (
        <Card withBorder padding="lg" radius="lg" className="border-[var(--mantine-color-teal-6)]">
          <div className="flex flex-col gap-4 sm:flex-row sm:items-center">
            <ThemeIcon variant="light" size={44} radius="md" className="shrink-0"><IconSparkles size={24} /></ThemeIcon>
            <div className="flex-1">
              <Text fw={700} fz="lg">{t("Build your own")}</Text>
              <Text size="sm" c="dimmed">{t("Pick a list of anything (machines, invoices, students, shipments), ask your models about each row, and put the answers together. Any model that reads table rows can be a question: from a template, built from your data or uploaded.")}</Text>
            </div>
            <ButtonLink to="/solutions/build" rightSection={<IconArrowRight size={18} />} className="shrink-0">{t("Start building")}</ButtonLink>
          </div>
        </Card>
      )}
      {canMake && <>
        <div>
          <Title order={3} fz="lg">{t("Start from a preset")}</Title>
          <Text size="sm" c="dimmed">{t("Build your own with the steps already filled in. It is an ordinary solution: change any step, and download or call the result like any other.")}</Text>
        </div>
        <SimpleGrid cols={{ base: 1, sm: 2, lg: 3 }} spacing="md">
          <Link to="/solutions/build" search={{ preset: "visits" }} className="text-inherit no-underline">
            <ReadyCard icon={IconRoute} title={t("Plan visits")} kind={t("Preset")}
              hint={t("Who to visit each day and in what order: your customers, your people and their days off, routed by the shortest drive.")}
              uses={forecasting ? t("Asks your order forecast who is likeliest to order") : t("Works from a priority column; a model makes it better")} />
          </Link>
          <Link to="/solutions/build" search={{ preset: "leads" }} className="text-inherit no-underline">
            <ReadyCard icon={IconUsersPlus} title={t("Visits with new leads")} kind={t("Preset")}
              hint={t("Your customers and the leads another solution found, planned together with at most 2 leads a day.")}
              uses={t("Reads the leads from another solution's result")} />
          </Link>
          <Link to="/solutions/build" search={{ preset: "orders" }} className="text-inherit no-underline">
            <ReadyCard icon={IconChartLine} title={t("Who will order")} kind={t("Preset")}
              hint={t("Your customers ranked by how likely they are to order soon, fresh every morning.")}
              uses={forecasting ? t("Asks your order forecast") : t("Needs an order forecast first")} />
          </Link>
        </SimpleGrid>
      </>}
      <Title order={3} fz="lg">{t("Ready-made")}</Title>
      <SimpleGrid cols={{ base: 1, sm: 2, lg: 3 }} spacing="md">
        {canMake && (
          <Link to="/visits/forecasts/new" className="text-inherit no-underline">
            <ReadyCard icon={IconChartLine} title={t("Forecast orders")} kind={t("Sales")}
              hint={t("Who will order in the coming days and how much, from your order history. It teaches two models and puts their answers together.")}
              uses={t("Needs order history; visit plans and your own solutions can use it")} />
          </Link>
        )}
        <Link to="/visits/new" className="text-inherit no-underline">
          <ReadyCard icon={IconRoute} title={t("Plan visits")} kind={t("Sales")}
            hint={t("A route for each salesperson: who to visit, in what order, each day.")}
            uses={forecasting ? t("Uses an order forecast or any model that ranks customers") : t("Works from a priority column; a model makes it better")} />
        </Link>
        <Link to="/documents" search={{ new: true }} className="text-inherit no-underline">
          <ReadyCard icon={IconFileText} title={t("Ask your documents")} kind={t("Any work")}
            hint={t("Questions answered from handbooks, policies and recordings, with the passages each answer came from.")}
            uses={language ? t("Uses a language model") : t("Needs a language model first")} />
        </Link>
        <Link to="/ask" className="text-inherit no-underline">
          <ReadyCard icon={IconMessageQuestion} title={t("Ask your data")} kind={t("Any work")}
            hint={t("Ask about your data in plain words. It picks the model and the data, and shows each step.")}
            uses={language ? t("Uses a language model") : t("Needs a language model first")} />
        </Link>
      </SimpleGrid>
    </Page>
  );
}

function ReadyCard({ icon: I, title, kind, hint, uses }: { icon: Icon; title: string; kind: string; hint: string; uses: ReactNode }) {
  return (
    <Card withBorder padding="lg" radius="lg" className="group flex h-full flex-col transition-colors hover:border-[var(--mantine-color-teal-6)]">
      <Group justify="space-between" align="flex-start" mb="xs">
        <ThemeIcon variant="light" size={38} radius="md"><I size={22} /></ThemeIcon>
        <Badge variant="light" color="gray" size="sm">{kind}</Badge>
      </Group>
      <Text fw={700} fz="lg">{title}</Text>
      <Text size="sm" c="dimmed" className="flex-1">{hint}</Text>
      <Group justify="space-between" wrap="nowrap" mt="sm">
        <Text size="xs" c="dimmed">{uses}</Text>
        <IconArrowRight size={16} className="shrink-0 opacity-50 transition group-hover:translate-x-0.5 group-hover:opacity-100" />
      </Group>
    </Card>
  );
}
