import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, NumberInput, Select, Stack, Switch, Text, Title } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconSchool } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { ModelService, PredictService, type Model, type ReviewAnswer } from "../api/gen/mimir/v1/model_pb";
import { DatasetService } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, allModelQueries, allTrainingQueries, modelReviews } from "../api/queries";
import { ago } from "../lib/format";
import { locale, t } from "../i18n";
import { Row, RowList } from "./ui";

// The review queue: the answers a model is unsure of wait here for
// someone to say whether they were right. Each one checked is feedback,
// and a row it can learn from.
export function ReviewQueue({ model: m, canWrite, canAnswer }: { model: Model; canWrite: boolean; canAnswer: boolean }) {
  const { data, error } = useQuery({ ...modelReviews(m.id), enabled: canAnswer });
  return (
    <Stack gap="lg">
      <ReviewSetting model={m} canWrite={canWrite} />
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      {m.reviewBelow > 0 && data && (
        data.answers.length === 0
          ? <Card withBorder padding="lg"><Text fw={700} mb={4}>{t("Nothing to check")}</Text><Text size="sm" c="dimmed">{t("Every answer it was less than {n}% sure of has been checked. New ones show up here as apps ask it.", { n: m.reviewBelow })}</Text></Card>
          : (
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{data.waiting === 1n ? t("1 answer waits to be checked. Say whether it was right, or pick the right answer.") : t("{n} answers wait to be checked, newest first. Say whether each was right, or pick the right answer.", { n: data.waiting.toLocaleString(locale) })}</Text>
              <RowList>
                {data.answers.map((a) => <Waiting key={a.id} model={m} answer={a} />)}
              </RowList>
            </Stack>
          )
      )}
      {canWrite && data && <TeachChecked model={m} checked={Number(data.checked)} />}
    </Stack>
  );
}

// ReviewSetting turns the queue on and sets how unsure an answer must be
// to wait in it.
function ReviewSetting({ model: m, canWrite }: { model: Model; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const [on, setOn] = useState(m.reviewBelow > 0);
  const [percent, setPercent] = useState<number>(m.reviewBelow || 70);
  const save = useMutation(ModelService.method.setReviewBelow, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      notifications.show({ color: "teal", message: t("Saved.") });
    },
  });
  const want = on ? percent : 0;
  return (
    <Card withBorder padding="lg">
      <Title order={2} mb={4}>{t("Check unsure answers")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{t("Answers it is unsure of wait here, for up to 30 days, for someone to say whether they were right. Each one checked tells you how well it does in use, and becomes a row it can learn from.")}</Text>
      <Stack gap="sm" maw={420}>
        <Switch label={t("Send unsure answers here")} checked={on} onChange={(e) => setOn(e.currentTarget.checked)} disabled={!canWrite} />
        {on && <NumberInput label={t("When it is less sure than")} suffix="%" min={1} max={99} clampBehavior="strict" allowDecimal={false} value={percent} onChange={(v) => setPercent(Number(v) || 1)} disabled={!canWrite} maw={200} />}
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        {canWrite && <Group><Button loading={save.isPending} disabled={want === m.reviewBelow} onClick={() => save.mutate({ modelId: m.id, percent: want })}>{t("Save")}</Button></Group>}
      </Stack>
    </Card>
  );
}

// fieldsText is a question in one line: each column and its cell, in
// the order the model reads them.
function fieldsText(m: Model, fields: Record<string, string>): string {
  const order = m.columns.map((c) => c.name);
  const rank = (k: string) => (order.indexOf(k) + order.length + 1) % (order.length + 1);
  return Object.entries(fields).sort(([a], [b]) => rank(a) - rank(b)).map(([k, v]) => `${k}: ${v === "" ? t("empty") : v}`).join(" · ");
}

// Waiting is one answer to check: confirm it, or pick the right one.
function Waiting({ model: m, answer: a }: { model: Model; answer: ReviewAnswer }) {
  const queryClient = useQueryClient();
  const send = useMutation(PredictService.method.sendFeedback, {
    onSuccess: () => queryClient.invalidateQueries({ queryKey: allModelQueries }),
  });
  const others = m.labels.filter((l) => l !== a.label);
  return (
    <Row
      title={t("It said {label}, {n}% sure", { label: a.label, n: Math.round(a.confidence * 100) })}
      detail={<>{fieldsText(m, a.fields)}</>}
      extra={<Text size="xs" c="var(--mimir-faint)">{ago(a.time)}{send.error ? ` · ${message(send.error)}` : ""}</Text>}
    >
      <Button variant="default" leftSection={<IconCheck size={16} />} loading={send.isPending} onClick={() => send.mutate({ predictionId: a.id, label: a.label })}>{t("Right")}</Button>
      <Select
        placeholder={t("It should be…")}
        data={others}
        value={null}
        onChange={(v) => v && send.mutate({ predictionId: a.id, label: v })}
        disabled={send.isPending}
        searchable={others.length > 8}
        w={170}
        aria-label={t("The right answer")}
      />
    </Row>
  );
}

// TeachChecked adds the checked answers to the examples and starts a pass.
function TeachChecked({ model: m, checked }: { model: Model; checked: number }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const teach = useMutation(DatasetService.method.teachCheckedAnswers, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ color: "teal", message: res.addedRows === 1n ? t("It's learning from 1 new row now.") : t("It's learning from {n} new rows now.", { n: res.addedRows.toLocaleString(locale) }) });
      if (res.job) await navigate({ to: "/training/$id", params: { id: res.job.id } });
    },
  });
  return (
    <Card withBorder padding="lg">
      <Title order={2} mb={4}>{t("Teach it what was checked")}</Title>
      <Text size="sm" c="dimmed" mb="sm">
        {checked === 0
          ? t("No answers from the last 30 days have been checked yet, here or by your apps.")
          : checked === 1 ? t("1 answer from the last 30 days has the right answer, checked here or sent by your apps. Add it to its examples, and it learns it in a new pass.") : t("{n} answers from the last 30 days have the right answer, checked here or sent by your apps. Add them to its examples, and it learns them in a new pass.", { n: checked.toLocaleString(locale) })}
        {" "}{t("The new version goes live only if it does at least as well.")}
      </Text>
      {teach.error && <Alert color="red" mb="sm" icon={<IconAlertCircle />}>{message(teach.error)}</Alert>}
      <Group>
        <Button variant="default" leftSection={<IconSchool size={18} />} disabled={checked === 0} loading={teach.isPending} onClick={() => teach.mutate({ modelId: m.id })}>{t("Teach it these answers")}</Button>
      </Group>
    </Card>
  );
}
