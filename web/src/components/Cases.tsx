import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Group, Modal, NumberInput, Select, Stack, Table, Text, Textarea, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPlayerPlay, IconPlus } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import { ModelService, type Architecture, type KnownAnswer, type Model, type RunTestQuestionsResponse, type TestQuestion } from "../api/gen/mimir/v1/model_pb";
import { allModelQueries, knownAnswers, testQuestions } from "../api/queries";
import { ago } from "../lib/format";
import { locale, t } from "../i18n";

// hasCases says whether a model can have known answers and test
// questions: one asked by column name that picks an answer or gives a
// number.
export const hasCases = (m: Model, arch?: Architecture) =>
  (arch?.output === "class" || arch?.output === "number") && m.columns.some((c) => c.kind !== "photo" && c.kind !== "id");

const isNumber = (arch?: Architecture) => arch?.output === "number";

// fieldsText writes a question's fields as people read them, in the
// order of the model's columns.
const fieldsText = (m: Model, fields: Record<string, string>) =>
  m.columns.filter((c) => fields[c.name] !== undefined).map((c) => `${c.name} = ${fields[c.name]}`).join(", ");

const answerText = (label: string, value: number, number: boolean) =>
  number ? value.toLocaleString(locale) : label;

type Draft = { id: string; fields: Record<string, string>; label: string; value: number; note: string };

// CaseModal adds or changes a known answer (what it matches) or a test
// question (what it asks), with its answer and a note.
function CaseModal({ model: m, arch, opened, title, fieldsHint, draft, saving, error, onClose, onSave }: {
  model: Model;
  arch?: Architecture;
  opened: boolean;
  title: string;
  fieldsHint: string;
  draft?: Draft;
  saving: boolean;
  error?: string;
  onClose: () => void;
  onSave: (d: Draft) => void;
}) {
  const number = isNumber(arch);
  const [d, setD] = useState<Draft>(draft ?? { id: "", fields: {}, label: "", value: 0, note: "" });
  const columns = m.columns.filter((c) => c.kind !== "photo" && c.kind !== "id");
  const filled = Object.values(d.fields).some((v) => v.trim() !== "");
  return (
    <Modal opened={opened} onClose={onClose} centered title={<Text fw={700}>{title}</Text>}>
      <Stack gap="sm">
        <Text size="sm" c="dimmed">{fieldsHint}</Text>
        {columns.map((c) => (
          <TextInput
            key={c.name}
            label={c.name}
            maxLength={1000}
            value={d.fields[c.name] ?? ""}
            onChange={(e) => setD({ ...d, fields: { ...d.fields, [c.name]: e.currentTarget.value } })}
          />
        ))}
        {number
          ? <NumberInput label={t("The answer")} value={d.value} onChange={(v) => setD({ ...d, value: Number(v) || 0 })} />
          : <Select label={t("The answer")} data={[...new Set(m.labels)]} value={d.label || null} onChange={(v) => setD({ ...d, label: v ?? "" })} allowDeselect={false} />}
        <Textarea label={t("Note")} description={t("Why, for the people who look after the model.")} maxLength={500} autosize minRows={1} value={d.note} onChange={(e) => setD({ ...d, note: e.currentTarget.value })} />
        {error && <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>}
        <Group justify="flex-end" gap="xs">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button loading={saving} disabled={!filled || (!number && !d.label)} onClick={() => onSave(d)}>{t("Save")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// KnownAnswersCard lists a model's known answers: answers it gives without
// being asked, for the questions they match, with how often each was used.
export function KnownAnswersCard({ model: m, arch, canWrite }: { model: Model; arch?: Architecture; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const { data } = useQuery(knownAnswers(m.id));
  const [editing, setEditing] = useState<Draft | undefined>();
  const [adding, setAdding] = useState(false);
  const number = isNumber(arch);
  const refresh = () => queryClient.invalidateQueries({ queryKey: allModelQueries });
  const save = useMutation(ModelService.method.saveKnownAnswer, {
    onSuccess: async () => { await refresh(); setEditing(undefined); setAdding(false); notifications.show({ message: t("Saved. It answers this way from now on.") }); },
  });
  const remove = useMutation(ModelService.method.deleteKnownAnswer, { onSuccess: refresh });
  const list = data?.knownAnswers ?? [];
  const open = (k?: KnownAnswer) => {
    save.reset();
    if (k) setEditing({ id: k.id, fields: { ...k.match }, label: k.label, value: k.value, note: k.note });
    else setAdding(true);
  };
  return (
    <Card withBorder padding="lg">
      <Group justify="space-between" wrap="wrap" gap="sm" mb={4}>
        <Text fw={650}>{t("Known answers")}</Text>
        {canWrite && <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => open()}>{t("Add a known answer")}</Button>}
      </Group>
      <Text size="sm" c="dimmed" mb="sm">{t("Answers you already know, such as a customer who is always VIP. A question that matches one gets that answer straight away, and the model isn't asked. Changes take effect at once, with no retraining.")}</Text>
      {list.length === 0
        ? <Text size="sm" c="dimmed">{t("No known answers yet.")}</Text>
        : (
          <Table.ScrollContainer minWidth={520}>
            <Table verticalSpacing="xs" fz="sm">
              <Table.Thead><Table.Tr><Table.Th>{t("When the question has")}</Table.Th><Table.Th className="whitespace-nowrap">{t("It answers")}</Table.Th><Table.Th>{t("Used")}</Table.Th><Table.Th></Table.Th></Table.Tr></Table.Thead>
              <Table.Tbody>
                {list.map((k) => (
                  <Table.Tr key={k.id}>
                    <Table.Td>
                      <Text size="sm">{fieldsText(m, k.match)}</Text>
                      {k.note && <Text size="xs" c="dimmed">{k.note}</Text>}
                    </Table.Td>
                    <Table.Td>{answerText(k.label, k.value, number)}</Table.Td>
                    <Table.Td className="whitespace-nowrap">
                      {k.hits === 0n ? t("Not yet") : Number(k.hits) === 1 ? t("Once") : t("{n} times", { n: Number(k.hits).toLocaleString(locale) })}
                      {k.lastHitTime && <Text size="xs" c="dimmed">{t("last {when}", { when: ago(k.lastHitTime) })}</Text>}
                    </Table.Td>
                    <Table.Td className="whitespace-nowrap">
                      {canWrite && <Group gap={4} wrap="nowrap" justify="flex-end">
                        <Button size="xs" variant="subtle" onClick={() => open(k)}>{t("Edit")}</Button>
                        <Button size="xs" variant="subtle" color="red" loading={remove.isPending && remove.variables?.id === k.id} onClick={() => remove.mutate({ modelId: m.id, id: k.id })}>{t("Remove")}</Button>
                      </Group>}
                    </Table.Td>
                  </Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Table.ScrollContainer>
        )}
      {remove.error && <Alert color="red" mt="sm" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
      {(adding || editing) && (
        <CaseModal
          key={editing?.id ?? "new"}
          model={m}
          arch={arch}
          opened
          title={editing ? t("Change this known answer") : t("Add a known answer")}
          fieldsHint={t("Fill in only the columns to match. A question with these values gets the answer below; capitals and spaces around a value don't matter.")}
          draft={editing}
          saving={save.isPending}
          error={save.error ? message(save.error) : undefined}
          onClose={() => { setEditing(undefined); setAdding(false); }}
          onSave={(d) => save.mutate({ modelId: m.id, knownAnswer: { id: d.id, match: d.fields, label: d.label, value: d.value, note: d.note } })}
        />
      )}
    </Card>
  );
}

// TestQuestionsCard lists a model's test questions: questions with the
// answer people expect, which every new version must do as well on before
// it goes live. Run them to see how the version answering now does.
export function TestQuestionsCard({ model: m, arch, canWrite }: { model: Model; arch?: Architecture; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const { data } = useQuery(testQuestions(m.id));
  const [editing, setEditing] = useState<Draft | undefined>();
  const [adding, setAdding] = useState(false);
  const [results, setResults] = useState<RunTestQuestionsResponse | undefined>();
  const number = isNumber(arch);
  const refresh = () => queryClient.invalidateQueries({ queryKey: allModelQueries });
  const save = useMutation(ModelService.method.saveTestQuestion, {
    onSuccess: async () => { await refresh(); setEditing(undefined); setAdding(false); setResults(undefined); },
  });
  const remove = useMutation(ModelService.method.deleteTestQuestion, { onSuccess: async () => { await refresh(); setResults(undefined); } });
  const run = useMutation(ModelService.method.runTestQuestions, { onSuccess: (r) => setResults(r) });
  const list = data?.testQuestions ?? [];
  const byId = new Map(results?.results.map((r) => [r.testQuestionId, r]));
  const open = (q?: TestQuestion) => {
    save.reset();
    if (q) setEditing({ id: q.id, fields: { ...q.fields }, label: q.label, value: q.value, note: q.note });
    else setAdding(true);
  };
  return (
    <Card withBorder padding="lg">
      <Group justify="space-between" wrap="wrap" gap="sm" mb={4}>
        <Text fw={650}>{t("Test questions")}</Text>
        <Group gap="xs">
          {canWrite && list.length > 0 && <Button size="xs" variant="default" leftSection={<IconPlayerPlay size={14} />} loading={run.isPending} onClick={() => run.mutate({ modelId: m.id })}>{t("Run them now")}</Button>}
          {canWrite && <Button size="xs" variant="default" leftSection={<IconPlus size={14} />} onClick={() => open()}>{t("Add a test question")}</Button>}
        </Group>
      </Group>
      <Text size="sm" c="dimmed" mb="sm">
        {number
          ? t("Questions with the answer you expect; within 10% counts as right. Every new version answers them first, and one that gets fewer right than the version answering now isn't put live.")
          : t("Questions with the answer you expect. Every new version answers them first, and one that gets fewer right than the version answering now isn't put live.")}
      </Text>
      {results && (
        <Alert color={results.right === results.total ? "teal" : "yellow"} mb="sm">
          {t("Version {version} got {right} of {total} right.", { version: results.versionNumber, right: results.right, total: results.total })}
        </Alert>
      )}
      {list.length === 0
        ? <Text size="sm" c="dimmed">{t("No test questions yet.")}</Text>
        : (
          <Table.ScrollContainer minWidth={520}>
            <Table verticalSpacing="xs" fz="sm">
              <Table.Thead><Table.Tr><Table.Th>{t("Question")}</Table.Th><Table.Th>{t("Expected")}</Table.Th>{results && <Table.Th>{t("It said")}</Table.Th>}<Table.Th></Table.Th></Table.Tr></Table.Thead>
              <Table.Tbody>
                {list.map((q) => {
                  const r = byId.get(q.id);
                  return (
                    <Table.Tr key={q.id}>
                      <Table.Td>
                        <Text size="sm">{fieldsText(m, q.fields)}</Text>
                        {q.note && <Text size="xs" c="dimmed">{q.note}</Text>}
                      </Table.Td>
                      <Table.Td>{answerText(q.label, q.value, number)}</Table.Td>
                      {results && (
                        <Table.Td>
                          {r?.error
                            ? <Text size="xs" c="red">{r.error}</Text>
                            : r && <Group gap={6} wrap="nowrap"><Text size="sm">{answerText(r.label, r.value, number)}</Text><Badge variant="light" color={r.right ? "teal" : "red"}>{r.right ? t("Right") : t("Wrong")}</Badge></Group>}
                        </Table.Td>
                      )}
                      <Table.Td className="whitespace-nowrap">
                        {canWrite && <Group gap={4} wrap="nowrap" justify="flex-end">
                          <Button size="xs" variant="subtle" onClick={() => open(q)}>{t("Edit")}</Button>
                          <Button size="xs" variant="subtle" color="red" loading={remove.isPending && remove.variables?.id === q.id} onClick={() => remove.mutate({ modelId: m.id, id: q.id })}>{t("Remove")}</Button>
                        </Group>}
                      </Table.Td>
                    </Table.Tr>
                  );
                })}
              </Table.Tbody>
            </Table>
          </Table.ScrollContainer>
        )}
      {(run.error || remove.error) && <Alert color="red" mt="sm" icon={<IconAlertCircle />}>{message((run.error ?? remove.error)!)}</Alert>}
      {(adding || editing) && (
        <CaseModal
          key={editing?.id ?? "new"}
          model={m}
          arch={arch}
          opened
          title={editing ? t("Change this test question") : t("Add a test question")}
          fieldsHint={t("Fill in the question as an app would ask it. Columns left empty are asked as empty.")}
          draft={editing}
          saving={save.isPending}
          error={save.error ? message(save.error) : undefined}
          onClose={() => { setEditing(undefined); setAdding(false); }}
          onSave={(d) => save.mutate({ modelId: m.id, testQuestion: { id: d.id, fields: d.fields, label: d.label, value: d.value, note: d.note } })}
        />
      )}
    </Card>
  );
}
