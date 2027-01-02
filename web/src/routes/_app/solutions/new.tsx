import { IconChartBar, IconFileText, IconListCheck, IconMessageQuestion, IconRoute, IconSparkles } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { listModels, whoAmI } from "../../../api/queries";
import { GoCard, Grid, Page, Pane, Says, Small } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/solutions/new")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listModels),
  component: NewSolution,
});

function NewSolution() {
  const { data: models } = useSuspenseQuery(listModels);
  const language = models.models.some((m) => m.language);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canMake = me.permissions.includes("models.write");
  const uses = language ? t("Uses a language model") : t("Needs a language model first");
  return (
    <Page
      title={t("New solution")}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution") }]}
      intro={t("Build your own from any of your models and your own data, or start from a ready-made one.")}
    >
      {canMake && (
        <Pane title={t("Build your own")} end={<ButtonLink to="/solutions/build" leftSection={<IconSparkles size={18} />}>{t("Start building")}</ButtonLink>}>
          <Says>{t("Pick a list of anything (machines, invoices, students, shipments), ask your models about each row, and put the answers together. Any model that reads table rows can be a question: from a template, built from your data or uploaded.")}</Says>
        </Pane>
      )}
      <Small>{t("Ready-made")}</Small>
      <Grid min={260}>
        <GoCard icon={<IconFileText />} title={t("Ask your documents")} text={<>{t("Questions answered from handbooks, policies and recordings, with the passages each answer came from.")} {uses}.</>} to={{ to: "/documents", search: { new: true } }} />
        <GoCard icon={<IconMessageQuestion />} title={t("Ask your data")} text={<>{t("Ask about your data in plain words. It picks the model and the data, and shows each step.")} {uses}.</>} to={{ to: "/ask" }} />
        {canMake && <GoCard icon={<IconChartBar />} title={t("Order forecast")} text={t("Who will order, and how much? Ready-made.")} to={{ to: "/visits/forecasts/new" }} />}
        {canMake && <GoCard icon={<IconRoute />} title={t("Plan visits")} text={t("Who goes where, and when? Ready-made.")} to={{ to: "/visits/new" }} />}
        <GoCard icon={<IconListCheck />} title={t("Ask about a whole list")} text={t("Just the answers, without rules.")} to={{ to: "/scoring" }} />
      </Grid>
    </Page>
  );
}
