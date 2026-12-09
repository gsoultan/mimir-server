import { useMutation } from "@connectrpc/connect-query";
import { notifications } from "@mantine/notifications";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";

import { message } from "../../../api/client";
import { TemplateService } from "../../../api/gen/mimir/v1/template_pb";
import { listTemplates } from "../../../api/queries";
import { Page } from "../../../components/Page";
import { draftOf, inputOf, TemplateForm } from "../../../components/TemplateForm";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/templates/new")({
  // from copies a template, built-in or the team's.
  validateSearch: z.object({ from: z.string().optional() }),
  loader: ({ context }) => context.queryClient.ensureQueryData(listTemplates),
  component: NewTemplate,
});

function NewTemplate() {
  const { from } = Route.useSearch();
  const { data } = useSuspenseQuery(listTemplates);
  const source = data.templates.find((tm) => tm.id === from && tm.data !== "photos" && tm.data !== "photo_table");
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const create = useMutation(TemplateService.method.createTemplate, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: listTemplates.queryKey });
      notifications.show({ color: "teal", message: t("{name} is saved. It's in your team's templates now.", { name: res.template!.name }) });
      await navigate({ to: "/templates/$id", params: { id: res.template!.id } });
    },
  });
  return (
    <Page
      title={t("Make a template")}
      intro={t("Describe a problem your team solves again and again, and the data it needs. People can then build a model from it in a few clicks.")}
      crumbs={[{ label: t("Templates"), to: "/templates" }, { label: t("Make a template") }]}
    >
      <TemplateForm
        initial={draftOf(source, true)}
        saving={create.isPending}
        error={create.error ? message(create.error) : undefined}
        saveLabel={t("Save template")}
        onCancel={() => void navigate({ to: source ? "/templates/$id" : "/templates", params: source ? { id: source.id } : undefined })}
        onSave={(d) => create.mutate({ template: inputOf(d) })}
      />
    </Page>
  );
}
