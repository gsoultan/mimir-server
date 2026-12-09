import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Loader, Modal, SegmentedControl, Stack, Text, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconTable } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { TemplateService } from "../api/gen/mimir/v1/template_pb";
import { draftTemplate, listTemplates } from "../api/queries";
import { t } from "../i18n";

// SaveAsTemplate turns a model taught from a table into a template for
// the team: its columns and what it answers, never its rows.
export function SaveAsTemplate({ modelId, modelName, onClose }: { modelId: string; modelName: string; onClose: () => void }) {
  const draft = useQuery(draftTemplate(modelId));
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [name, setName] = useState(modelName);
  const [question, setQuestion] = useState("");
  const [rowMeans, setRowMeans] = useState("");
  const [source, setSource] = useState("");
  const [who, setWho] = useState("team");
  const create = useMutation(TemplateService.method.createTemplate, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: listTemplates.queryKey });
      notifications.show({ color: "teal", message: t("{name} is saved as a template. Use Edit to change its columns or add what they mean.", { name: res.template!.name }) });
      await navigate({ to: "/templates/$id", params: { id: res.template!.id } });
    },
  });
  const d = draft.data?.template;
  const cols = d?.columns ?? [];
  const answer = cols[cols.length - 1]?.name ?? "";
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Save as a template")}</Text>} size="lg" radius="lg" centered>
      <Stack gap="sm">
        <Text size="sm" c="dimmed">{t("Others can then build a model like this one with their own data. We save the columns and what the model answers. No rows of your data go into the template.")}</Text>
        {draft.isPending && <Group justify="center" py="md"><Loader size="sm" /></Group>}
        {draft.error && <Alert color="red" icon={<IconAlertCircle />}>{message(draft.error)}</Alert>}
        {d && (
          <>
            <TextInput label={t("Name")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} required />
            <TextInput label={t("What it answers, in one sentence")} placeholder={t("How many orders will each outlet get next week?")} maxLength={300} value={question} onChange={(e) => setQuestion(e.currentTarget.value)} required />
            <div className="grid gap-3 sm:grid-cols-2">
              <TextInput label={t("One row is")} placeholder={t("One outlet in one week")} maxLength={300} value={rowMeans} onChange={(e) => setRowMeans(e.currentTarget.value)} />
              <TextInput label={t("Data usually comes from")} placeholder={t("The sales system")} maxLength={300} value={source} onChange={(e) => setSource(e.currentTarget.value)} />
            </div>
            <div>
              <Text size="sm" fw={500} mb={4}>{t("Who can use it")}</Text>
              <SegmentedControl value={who} onChange={setWho} data={[{ value: "team", label: t("Everyone in my team") }, { value: "me", label: t("Only me") }]} />
            </div>
            <Alert color="cyan" variant="light" icon={<IconTable />}>
              {cols.length - 1 === 1
                ? t("It takes the 1 column this model reads, with {answer} as the answer. You can change them after saving.", { answer })
                : t("It takes the {n} columns this model reads, with {answer} as the answer. You can change them after saving.", { n: cols.length - 1, answer })}
            </Alert>
          </>
        )}
        {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button disabled={!d || !name.trim() || !question.trim()} loading={create.isPending}
            onClick={() => d && create.mutate({ template: { ...d, name: name.trim(), question: question.trim(), rowMeans: rowMeans.trim(), source: source.trim(), private: who === "me" } })}>
            {t("Save template")}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}
