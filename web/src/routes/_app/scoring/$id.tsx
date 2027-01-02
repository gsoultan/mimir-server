import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";

import { message } from "../../../api/client";
import { getScoring } from "../../../api/queries";
import { Note, Page, Pane } from "../../../components/kit";
import { AnchorLink } from "../../../components/links";
import { ScoringTag, ScoringView } from "../../../components/ScoringView";
import { ago } from "../../../lib/format";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/scoring/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getScoring(params.id)),
  errorComponent: ({ error }) => (
    <Page title={t("Ask about a whole list")}>
      <Note tone="look">{message(error)} <Link to="/scoring">{t("Back to scoring")}</Link></Note>
    </Page>
  ),
  component: ScoringPage,
});

// ScoringPage is one list someone asked about, on a page of its own.
function ScoringPage() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery(getScoring(id));
  const s = data.scoring!;
  return (
    <Page
      title={s.name}
      crumbs={[{ label: t("Ask about a whole list"), to: "/scoring" }, { label: s.name }]}
      badge={<ScoringTag s={s} />}
      intro={<>{t("Rows from")}{" "}{s.sourceDetail}{t(", answered by")}{" "}<AnchorLink to="/models/$id" params={{ id: s.modelId }}>{s.modelName}</AnchorLink>{" "}{t("· made by")}{" "}{s.createdBy} {ago(s.createTime)}</>}
    >
      <Pane>
        <ScoringView id={id} full onDeleted={() => navigate({ to: "/scoring" })} />
      </Pane>
    </Page>
  );
}
