import { Badge, Card, Group, SimpleGrid, Text, ThemeIcon } from "@mantine/core";
import { IconArrowRight, IconFileText, IconMessageQuestion, IconRoute, type Icon } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { listModels } from "../../../api/queries";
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
  return (
    <Page
      title={t("New solution")}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution") }]}
      intro={t("Start from a ready-made solution. Each one uses models you already have, and you can change its steps later.")}
    >
      <SimpleGrid cols={{ base: 1, sm: 2, lg: 3 }} spacing="md">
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
