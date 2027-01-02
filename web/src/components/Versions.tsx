import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Card, Group, Modal, Select, Stack, Text, Tooltip, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconArrowBackUp, IconFlask, IconTrash } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { ModelService, ModelVersionSource, type Model, type ModelVersion } from "../api/gen/mimir/v1/model_pb";
import { allModelQueries, modelVersions } from "../api/queries";
import { ago } from "../lib/format";
import { score } from "../lib/training";
import { t } from "../i18n";
import { newVersionChoices } from "../lib/trial";
import { Trial, TryVersion } from "./Trial";

const from: Record<ModelVersionSource, string> = {
  [ModelVersionSource.UNSPECIFIED]: "",
  [ModelVersionSource.UPLOADED]: t("Uploaded"),
  [ModelVersionSource.TRAINED]: t("Taught here"),
  [ModelVersionSource.KEEP_LEARNING]: t("Kept learning"),
};

// Versions lists the weights a model has had, newest first, and lets
// people put an earlier one back, try one on part of the questions first
// (trialable), or delete one they won't want again. The model keeps its id, so apps carry on.
export function Versions({ model: m, number, canWrite, trialable }: { model: Model; number: boolean; canWrite: boolean; trialable: boolean }) {
  const queryClient = useQueryClient();
  const { data, error } = useQuery(modelVersions(m.id));
  const [picked, setPicked] = useState<ModelVersion>();
  const [trying, setTrying] = useState<ModelVersion>();
  const [deleting, setDeleting] = useState<ModelVersion>();
  const remove = useMutation(ModelService.method.deleteModelVersion, {
    onSuccess: async () => {
      const n = deleting?.number;
      setDeleting(undefined);
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      notifications.show({ color: "teal", message: t("Version {n} is deleted.", { n }) });
    },
  });
  const newShare = useMutation(ModelService.method.setNewVersionShare, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      notifications.show({ color: "teal", message: t("Saved.") });
    },
  });
  const use = useMutation(ModelService.method.useModelVersion, {
    onSuccess: async () => {
      const n = picked?.number;
      setPicked(undefined);
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      notifications.show({ color: "teal", message: t("The model answers with version {n} now.", { n }) });
    },
  });
  const versions = data?.versions ?? [];
  const live = versions.find((v) => v.live);

  return (
    <Stack gap="lg">
      {trialable && m.trial && <Trial model={m} number={number} canWrite={canWrite} />}
      <Card withBorder radius="lg" padding="lg">
        <Title order={2} mb={4}>{t("Versions")}</Title>
        <Text size="sm" c="dimmed" mb="sm">
          {versions.length > 1
            ? t("Each time the model learns, the weights it had are kept, so you can go back. Apps keep using the same model id.")
            : t("When the model keeps learning, each pass is kept here as a version you can go back to.")}
        </Text>
        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        <Stack gap="xs">
          {versions.map((v) => (
            <Group key={v.id} justify="space-between" wrap="nowrap" align="flex-start" className="border-t border-[var(--mantine-color-default-border)] pt-2">
              <div className="min-w-0">
                <Group gap="xs">
                  <Text fw={600}>{t("Version {number}", { number: v.number })}</Text>
                  {v.live && <Badge color="teal" variant="light">{t("Answering now")}</Badge>}
                  {m.trial?.versionId === v.id && <Badge color="grape" variant="light">{t("Being tried")}</Badge>}
                </Group>
                <Text size="sm" c="dimmed">
                  {[from[v.source], ago(v.createTime), v.accuracy > 0 && score(v.accuracy, number)].filter(Boolean).join(" · ")}
                  {v.jobId && <> · <Link to="/training/$id" params={{ id: v.jobId }}>{t("how it learned")}</Link></>}
                </Text>
                {v.note && <Text size="xs" c="dimmed">{v.note}</Text>}
              </div>
              {canWrite && !v.live && (
                <Group gap="xs" wrap="nowrap" className="shrink-0">
                  {trialable && m.trial?.versionId !== v.id && (
                    <Button size="xs" variant="default" leftSection={<IconFlask size={14} />} onClick={() => setTrying(v)}>
                      {t("Try it first")}
                    </Button>
                  )}
                  <Button size="xs" variant="light" leftSection={<IconArrowBackUp size={14} />} onClick={() => setPicked(v)}>
                    {t("Use this one")}
                  </Button>
                  {m.trial?.versionId !== v.id && (
                    <Tooltip label={t("Delete version {number}", { number: v.number })} withArrow>
                      <ActionIcon size={30} variant="subtle" color="red" aria-label={t("Delete version {number}", { number: v.number })} onClick={() => { remove.reset(); setDeleting(v); }}>
                        <IconTrash size={16} />
                      </ActionIcon>
                    </Tooltip>
                  )}
                </Group>
              )}
            </Group>
          ))}
        </Stack>

        {trialable && canWrite && (
          <div className="border-t border-[var(--mantine-color-default-border)] pt-3 mt-3">
            <Select
              label={t("When it keeps learning and does at least as well")}
              description={t("Trying a new version on part of the questions first lets you see how it does on real ones before everyone gets it.")}
              data={newVersionChoices}
              value={newVersionChoices.some((c) => c.value === String(m.newVersionShare)) ? String(m.newVersionShare) : null}
              placeholder={t("Try it on {share}% of questions first", { share: m.newVersionShare })}
              onChange={(v) => v !== null && newShare.mutate({ modelId: m.id, share: Number(v) })}
              allowDeselect={false}
              className="max-w-md"
            />
            {newShare.error && <Alert color="red" mt="xs" icon={<IconAlertCircle />}>{message(newShare.error)}</Alert>}
          </div>
        )}

        <TryVersion model={m} version={trying} onClose={() => setTrying(undefined)} />

        <Modal opened={!!deleting} onClose={() => setDeleting(undefined)} title={t("Delete version {number}?", { number: deleting?.number })} centered>
          <Text mb="xs">{t("Its weights are deleted for good, so you can't switch back to it. The version answering now doesn't change.")}</Text>
          <Text size="sm" c="dimmed" mb="lg">{t("The rows it learned from stay under Datasets. Delete them there once nothing uses them.")}</Text>
          {remove.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setDeleting(undefined)}>{t("Cancel")}</Button>
            <Button color="red" leftSection={<IconTrash size={16} />} loading={remove.isPending} onClick={() => deleting && remove.mutate({ modelId: m.id, versionId: deleting.id })}>{t("Delete version {number}", { number: deleting?.number })}</Button>
          </Group>
        </Modal>

        <Modal opened={!!picked} onClose={() => setPicked(undefined)} title={t("Answer with version {number}?", { number: picked?.number })} centered>
          <Text mb="lg">
            {t("From the next question on, {name} answers with version {next}{nextScore} instead of version {now}{nowScore}. Version {now} stays here, so you can switch back.", {
              name: m.name,
              next: picked?.number,
              nextScore: picked && picked.accuracy > 0 ? ` (${score(picked.accuracy, number)})` : "",
              now: live?.number,
              nowScore: live && live.accuracy > 0 ? ` (${score(live.accuracy, number)})` : "",
            })}
          </Text>
          {use.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(use.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setPicked(undefined)}>{t("Cancel")}</Button>
            <Button loading={use.isPending} onClick={() => picked && use.mutate({ modelId: m.id, versionId: picked.id })}>{t("Use version {number}", { number: picked?.number })}</Button>
          </Group>
        </Modal>
      </Card>
    </Stack>
  );
}
