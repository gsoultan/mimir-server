import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";

import { cloudGpu, listWorkers } from "../../../api/queries";
import { Page, Pills } from "../../../components/kit";
import { Workers } from "../../../components/Workers";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/workers/")({
  validateSearch: z.object({ tab: z.enum(["yours", "add", "rent"]).optional() }),
  loader: ({ context }) => Promise.all([context.queryClient.ensureQueryData(listWorkers), context.queryClient.ensureQueryData(cloudGpu)]),
  component: WorkersPage,
});

// WorkersPage: the computers that teach models or answer for this server,
// adding one, and renting a fast one while a model learns.
function WorkersPage() {
  const tab = Route.useSearch().tab ?? "yours";
  const navigate = useNavigate();
  return (
    <Page title={t("Workers")} crumbs={[{ label: t("Settings"), to: "/settings" }, { label: t("Workers") }]}
      intro={t("Other computers that teach models or answer questions. You do not need one to start.")}>
      <Pills label={t("Parts of this page")} value={tab} onChange={(v) => navigate({ to: "/workers", search: { tab: v }, replace: true })}
        data={[{ value: "yours", label: t("Yours") }, { value: "add", label: t("Add one") }, { value: "rent", label: t("Rent a fast one") }]} />
      <Workers part={tab} />
    </Page>
  );
}
