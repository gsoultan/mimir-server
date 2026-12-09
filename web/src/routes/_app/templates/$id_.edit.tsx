import { useMutation } from "@connectrpc/connect-query";
import { notifications } from "@mantine/notifications";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";

import { message } from "../../../api/client";
import { TemplateService } from "../../../api/gen/mimir/v1/template_pb";
import { listTemplates } from "../../../api/queries";
import { Page } from "../../../components/Page";
import { draftOf, inputOf, TemplateForm } from "../../../components/TemplateForm";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/templates/$id_/edit")({
  loader: async ({ context, params }) => {
    const data = await context.queryClient.ensureQueryData(listTemplates);
    if (!data.templates.some((tm) => tm.id === params.id && tm.canEdit)) throw notFound();
    return data;
  },
  component: EditTemplate,
});

function EditTemplate() {
  const { id } = Route.useParams();
  const { data } = useSuspenseQuery(listTemplates);
  const tm = data.templates.find((x) => x.id === id)!;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const back = () => void navigate({ to: "/templates/$id", params: { id } });
  const save = useMutation(TemplateService.method.updateTemplate, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: listTemplates.queryKey });
      notifications.show({ color: "teal", message: t("{name} is saved.", { name: res.template!.name }) });
      back();
    },
  });
  return (
    <Page
      title={t("Edit {name}", { name: tm.name })}
      intro={t("Models already built from this template keep working as they are.")}
      crumbs={[{ label: t("Templates"), to: "/templates" }, { label: tm.name, to: `/templates/${id}` }, { label: t("Edit") }]}
    >
      <TemplateForm
        initial={draftOf(tm)}
        saving={save.isPending}
        error={save.error ? message(save.error) : undefined}
        saveLabel={t("Save")}
        onCancel={back}
        onSave={(d) => save.mutate({ id, template: inputOf(d) })}
      />
    </Page>
  );
}
