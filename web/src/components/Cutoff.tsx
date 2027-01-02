import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Modal, Stack, Text, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { message } from "../api/client";
import { ModelService, type Architecture, type Model } from "../api/gen/mimir/v1/model_pb";
import { allModelQueries, getModel, whoAmI } from "../api/queries";
import { locale, t } from "../i18n";
import { AnchorLink } from "./links";

// Answering is what a run's pictures need to let someone choose when a
// yes/no model says a label: the cut-off it answers by now, whether this
// person may change it from here, and how.
export type Answering = {
  // cutoff is the one saved; undefined when it says the likelier answer.
  cutoff?: { label: string; percent: number };
  // "save" may change it; "view" may only see it; "other" is a run whose
  // version isn't the one answering now, so its pictures aren't the live
  // model's.
  can: "save" | "view" | "other";
  saving: boolean;
  error?: string;
  // save keeps a cut-off; percent 0 says the likelier answer again.
  save: (label: string, percent: number) => void;
};

// yesNo says whether a model picks one of exactly two answers, the only
// kind that can answer by a cut-off.
export const yesNo = (m: Model, arch?: Architecture) => arch?.output === "class" && m.labels.length === 2;

const cutoffOf = (m?: Model) => (m?.cutoff ? { label: m.cutoff.label, percent: m.cutoff.percent } : undefined);

// useSetCutoff saves a model's cut-off and tells the person what changed.
function useSetCutoff() {
  const queryClient = useQueryClient();
  return useMutation(ModelService.method.setModelCutoff, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      const c = res.model?.cutoff;
      notifications.show({
        message: c
          ? t("{name} now says {label} whenever it's at least {percent}% sure.", { name: res.model?.name ?? "", label: c.label, percent: c.percent })
          : t("{name} says whichever answer is likelier again.", { name: res.model?.name ?? "" }),
      });
    },
  });
}

// useAnswering is Answering for the model training run jobId made, once
// it has one; undefined while it loads, or when the model is gone.
export function useAnswering(modelId: string, jobId: string): Answering | undefined {
  const model = useQuery({ ...getModel(modelId), enabled: modelId !== "" });
  const me = useQuery(whoAmI);
  const set = useSetCutoff();
  const m = model.data?.model;
  if (!m) return undefined;
  const live = m.jobId === jobId;
  return {
    cutoff: cutoffOf(m),
    can: !live ? "other" : me.data?.permissions.includes("models.write") ? "save" : "view",
    saving: set.isPending,
    error: set.error ? message(set.error) : undefined,
    save: (label, percent) => set.mutate({ modelId: m.id, label, percent }),
  };
}

// ConfirmCutoff asks before a model starts answering by a new cut-off,
// saying what changes and what it would have done on the examples scored.
export function ConfirmCutoff({ opened, onClose, onConfirm, saving, label, other, cut, found, real, wrong, said }: {
  opened: boolean;
  onClose: () => void;
  onConfirm: () => void;
  saving: boolean;
  label: string;
  other: string;
  cut: number;
  found: string;
  real: string;
  wrong: string;
  said: number;
}) {
  return (
    <Modal opened={opened} onClose={onClose} centered title={<Text fw={700}>{t("Answer {label} from {cut}%?", { label, cut })}</Text>}>
      <Stack gap="sm">
        <Text size="sm">{t("From now on it says {label} whenever it's at least {cut}% sure, and {other} otherwise. That is for every answer it gives: your apps, Try, scoring a list, trials and browsers it runs in.", { label, cut, other })}</Text>
        <Text size="sm" c="dimmed">
          {said === 0
            ? t("On the examples it was scored on, it would never have said {label}.", { label })
            : t("On the examples it was scored on, it would have found {found} of the {real} that were {label}, and been wrong {wrong} of the {said} times it said {label}.", { found, real, label, wrong, said: said.toLocaleString(locale) })}
        </Text>
        <Text size="sm" c="dimmed">{t("Its chances stay the same; only the answer it gives changes. You can go back to the likelier answer at any time.")}</Text>
        <Group justify="flex-end" gap="xs" mt="xs">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button color="teal" loading={saving} onClick={onConfirm}>{t("Answer with {cut}%", { cut })}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// CutoffCard shows a yes/no model's cut-off on its settings, and lets
// someone who may change the model go back to the likelier answer. The
// cut-off is chosen on a run's Look closer pictures, which show what each
// would do.
export function CutoffCard({ model: m, canWrite }: { model: Model; canWrite: boolean }) {
  const set = useSetCutoff();
  const c = m.cutoff;
  return (
    <Card withBorder padding="lg">
      <Title order={2} mb={4}>{t("When it says each answer")}</Title>
      <Text size="sm" c="dimmed">
        {c
          ? t("It says {label} whenever it's at least {percent}% sure, and {other} otherwise.", { label: c.label, percent: c.percent, other: m.labels.find((l) => l !== c.label) ?? "" })
          : t("It says whichever of {first} and {second} is likelier, which is the same as saying {first} from 50%.", { first: m.labels[0] ?? "", second: m.labels[1] ?? "" })}
      </Text>
      <Text size="sm" c="dimmed" mt={4}>
        {t("To say one of them more or less readily, choose a cut-off under Look closer on the run that made it.")}{" "}
        {m.jobId && <AnchorLink to="/training/$id" params={{ id: m.jobId }} size="sm">{t("Open that run")}</AnchorLink>}
      </Text>
      {canWrite && c && (
        <Group justify="flex-end" mt="sm">
          <Button variant="default" loading={set.isPending} onClick={() => set.mutate({ modelId: m.id, label: "", percent: 0 })}>{t("Back to the likelier answer")}</Button>
        </Group>
      )}
      {set.error && <Alert color="red" mt="sm" icon={<IconAlertCircle />}>{message(set.error)}</Alert>}
    </Card>
  );
}
