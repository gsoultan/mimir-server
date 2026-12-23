import type { MessageInitShape } from "@bufbuild/protobuf";
import { ActionIcon, Alert, Button, Card, Checkbox, FileButton, Group, NumberInput, SegmentedControl, Select, Stack, Table, Text, Textarea, TextInput, Title } from "@mantine/core";
import { IconAlertCircle, IconArrowDown, IconArrowUp, IconPlus, IconTrash, IconUpload } from "@tabler/icons-react";
import { useState } from "react";

import type { Template, TemplateColumn, TemplateInput, TemplateInputSchema } from "../api/gen/mimir/v1/template_pb";
import { t } from "../i18n";
import { number, parse, profile } from "../lib/csv";
import { columnKinds } from "../lib/templates";

// A column as the form holds it. key keeps React rows steady while
// columns move.
type Col = { key: number; name: string; kind: string; meaning: string; example: string; optional: boolean };

export type Draft = {
  name: string;
  question: string;
  kind: string;
  rowMeans: string;
  source: string;
  rowsMin: number;
  tips: string;
  private: boolean;
  columns: Col[];
};

let next = 1;
const col = (c: Partial<Col> = {}): Col => ({ key: next++, name: "", kind: "number", meaning: "", example: "", optional: false, ...c });

const fromColumn = (c: TemplateColumn): Col => col({ name: c.name, kind: c.kind, meaning: c.meaning, example: c.examples[0] ?? "", optional: c.optional });

// draftOf fills the form from a template, or from a draft the server made
// of a model; empty when there is neither.
export function draftOf(tm?: Template | TemplateInput, copy = false): Draft {
  if (!tm) {
    return { name: "", question: "", kind: "yes_no", rowMeans: "", source: "", rowsMin: 500, tips: "", private: false, columns: [col(), col({ kind: "yesno" })] };
  }
  const isTemplate = "sourceShort" in tm;
  return {
    name: copy ? t("Copy of {name}", { name: tm.name }) : tm.name,
    question: tm.question,
    kind: tm.kind === "ranked" ? "group" : tm.kind || "yes_no",
    rowMeans: tm.rowMeans,
    source: tm.source,
    rowsMin: Number(tm.rowsMin) || 500,
    tips: tm.tips.join("\n"),
    private: isTemplate ? (tm as Template).private : (tm as TemplateInput).private,
    columns: tm.columns.filter((c) => c.kind !== "photo").map(fromColumn),
  };
}

// inputOf is what the server takes.
export function inputOf(d: Draft): MessageInitShape<typeof TemplateInputSchema> {
  return {
    name: d.name.trim(),
    question: d.question.trim(),
    kind: d.kind,
    rowMeans: d.rowMeans.trim(),
    source: d.source.trim(),
    rowsMin: BigInt(Math.round(d.rowsMin || 0)),
    tips: d.tips.split("\n").map((s) => s.trim()).filter(Boolean),
    private: d.private,
    columns: d.columns.map((c) => ({ name: c.name.trim(), kind: c.kind, meaning: c.meaning.trim(), examples: c.example.trim() ? [c.example.trim()] : [], optional: c.optional })),
  };
}

const answerKind: Record<string, string> = { yes_no: "yesno", group: "category", number: "number" };

// TemplateForm is where people write a template of their own: the
// question, the columns its data needs (the last is the answer), and how
// much data and which tips.
export function TemplateForm({ initial, saving, error, onSave, onCancel, saveLabel }: {
  initial: Draft;
  saving: boolean;
  error?: string;
  onSave: (d: Draft) => void;
  onCancel: () => void;
  saveLabel: string;
}) {
  const [d, setD] = useState(initial);
  const [fileNote, setFileNote] = useState("");
  const set = (patch: Partial<Draft>) => setD((cur) => ({ ...cur, ...patch }));
  const setCol = (i: number, patch: Partial<Col>) => setD((cur) => ({ ...cur, columns: cur.columns.map((c, j) => (j === i ? { ...c, ...patch } : c)) }));
  const move = (i: number, by: number) => setD((cur) => {
    const cols = [...cur.columns];
    const [c] = cols.splice(i, 1);
    cols.splice(i + by, 0, c!);
    return { ...cur, columns: cols };
  });
  const last = d.columns.length - 1;
  const kindOptions = ["number", "category", "yesno", "text"].map((k) => ({ value: k, label: columnKinds[k]!.label }));

  const fromFile = async (f: File | null) => {
    if (!f) return;
    const text = await f.slice(0, 512 * 1024).text();
    const p = parse(text, { maxRows: 500, cut: f.size > 512 * 1024 });
    if (p.columns.length < 2) {
      setFileNote(t("We couldn't find at least two columns in {name}. Is it a CSV with a header row?", { name: f.name }));
      return;
    }
    const prof = profile(p);
    const end = prof[prof.length - 1]!.kind;
    const kind = end === "number" ? "number" : end === "yesno" ? "yes_no" : "group";
    const cols = prof.map((c, i) => col({
      name: c.name,
      kind: i === prof.length - 1 ? answerKind[kind]! : c.kind === "number" || c.kind === "yesno" || c.kind === "text" ? c.kind : "category",
      example: c.kind === "number" ? String(number(c.samples[0] ?? "", c.comma) ?? "") : c.samples[0] ?? "",
    }));
    set({ columns: cols, kind });
    setFileNote(t("Filled in {n} columns from {name}. The last one is the answer; move another to the end if that's not right. Nothing from the file is saved but the column names and one example each.", { n: cols.length, name: f.name }));
  };

  const ready = d.name.trim() !== "" && d.question.trim() !== "" && d.columns.length >= 2 && d.columns.every((c) => c.name.trim() !== "");
  return (
    <Stack gap="lg">
      <Card withBorder radius="lg" padding="lg">
        <Title order={2} fz="lg" mb="sm">{t("The question")}</Title>
        <Stack gap="sm">
          <TextInput label={t("Name")} placeholder={t("For example: Late delivery risk")} maxLength={100} value={d.name} onChange={(e) => set({ name: e.currentTarget.value })} required />
          <TextInput label={t("What it answers, in one sentence")} placeholder={t("Will this delivery arrive after the promised day?")} maxLength={300} value={d.question} onChange={(e) => set({ question: e.currentTarget.value })} required />
          <div>
            <Text size="sm" fw={500} mb={4}>{t("The answer is")}</Text>
            <SegmentedControl
              value={d.kind}
              onChange={(k) => setD((cur) => ({ ...cur, kind: k, columns: cur.columns.map((c, i) => (i === cur.columns.length - 1 ? { ...c, kind: answerKind[k]!, optional: false } : c)) }))}
              data={[{ value: "yes_no", label: t("Yes or no") }, { value: "group", label: t("A group") }, { value: "number", label: t("A number") }]}
            />
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <TextInput label={t("One row is")} placeholder={t("One delivery")} maxLength={300} value={d.rowMeans} onChange={(e) => set({ rowMeans: e.currentTarget.value })} />
            <TextInput label={t("Data usually comes from")} placeholder={t("The delivery app")} maxLength={300} value={d.source} onChange={(e) => set({ source: e.currentTarget.value })} />
          </div>
        </Stack>
      </Card>

      <Card withBorder radius="lg" padding="lg">
        <Group justify="space-between" align="flex-start" gap="sm">
          <div className="max-w-2xl">
            <Title order={2} fz="lg">{t("The data it needs")}</Title>
            <Text size="sm" c="dimmed">{t("One line per column. The last column is the answer the model learns to give. Use the arrows to change the order.")}</Text>
          </div>
          <FileButton onChange={(f) => void fromFile(f)} accept=".csv,text/csv">
            {(props) => <Button {...props} variant="default" leftSection={<IconUpload size={16} />}>{t("Fill in from a file")}</Button>}
          </FileButton>
        </Group>
        {fileNote && <Text size="sm" c="dimmed" mt="xs">{fileNote}</Text>}
        <Table.ScrollContainer minWidth={760} mt="sm">
          <Table verticalSpacing="xs">
            <Table.Thead>
              <Table.Tr>
                <Table.Th w="20%">{t("Column")}</Table.Th>
                <Table.Th>{t("What it means")}</Table.Th>
                <Table.Th w={150}>{t("Kind of value")}</Table.Th>
                <Table.Th w="15%">{t("Example")}</Table.Th>
                <Table.Th w={80} ta="center">{t("Optional")}</Table.Th>
                <Table.Th w={110} />
              </Table.Tr>
            </Table.Thead>
            <Table.Tbody>
              {d.columns.map((c, i) => {
                const answer = i === last;
                return (
                  <Table.Tr key={c.key} bg={answer ? "var(--mantine-color-teal-light)" : undefined}>
                    <Table.Td>
                      <TextInput size="sm" ff="monospace" aria-label={t("Column name")} maxLength={100} value={c.name} onChange={(e) => setCol(i, { name: e.currentTarget.value })} />
                      {answer && <Text size="xs" c="teal.8" fw={700} mt={4}>{t("The answer")}</Text>}
                    </Table.Td>
                    <Table.Td><TextInput size="sm" aria-label={t("What it means")} maxLength={300} value={c.meaning} onChange={(e) => setCol(i, { meaning: e.currentTarget.value })} /></Table.Td>
                    <Table.Td>
                      {answer
                        ? <Text size="sm" px="xs">{columnKinds[answerKind[d.kind]!]!.label}</Text>
                        : <Select size="sm" aria-label={t("Kind of value")} data={kindOptions} value={c.kind} allowDeselect={false} onChange={(v) => v && setCol(i, { kind: v })} />}
                    </Table.Td>
                    <Table.Td><TextInput size="sm" aria-label={t("Example")} maxLength={100} value={c.example} onChange={(e) => setCol(i, { example: e.currentTarget.value })} /></Table.Td>
                    <Table.Td ta="center">{!answer && <Checkbox aria-label={t("Optional")} checked={c.optional} onChange={(e) => setCol(i, { optional: e.currentTarget.checked })} className="inline-block" />}</Table.Td>
                    <Table.Td>
                      <Group gap={2} wrap="nowrap">
                        <ActionIcon variant="subtle" color="gray" aria-label={t("Move up")} disabled={i === 0} onClick={() => move(i, -1)}><IconArrowUp size={16} /></ActionIcon>
                        <ActionIcon variant="subtle" color="gray" aria-label={t("Move down")} disabled={answer} onClick={() => move(i, 1)}><IconArrowDown size={16} /></ActionIcon>
                        <ActionIcon variant="subtle" color="gray" aria-label={t("Remove column")} disabled={d.columns.length <= 2} onClick={() => set({ columns: d.columns.filter((_, j) => j !== i) })}><IconTrash size={16} /></ActionIcon>
                      </Group>
                    </Table.Td>
                  </Table.Tr>
                );
              })}
            </Table.Tbody>
          </Table>
        </Table.ScrollContainer>
        <Group mt="xs">
          <Button variant="subtle" leftSection={<IconPlus size={16} />} disabled={d.columns.length >= 100}
            onClick={() => set({ columns: [...d.columns.slice(0, last), col(), d.columns[last]!] })}>{t("Add a column")}</Button>
        </Group>
      </Card>

      <Card withBorder radius="lg" padding="lg">
        <Title order={2} fz="lg" mb="sm">{t("How much data, and tips")}</Title>
        <Stack gap="sm">
          <div className="grid gap-3 sm:grid-cols-2">
            <NumberInput
              label={t("Rows to start")} min={10} max={10_000_000} thousandSeparator="," value={d.rowsMin}
              onChange={(v) => set({ rowsMin: Number(v) || 0 })}
              description={t("We suggest {good} rows for good answers and {best} for the best.", { good: (d.rowsMin * 5).toLocaleString(), best: (d.rowsMin * 20).toLocaleString() })}
            />
            <div>
              <Text size="sm" fw={500} mb={4}>{t("Who can use it")}</Text>
              <SegmentedControl value={d.private ? "me" : "team"} onChange={(v) => set({ private: v === "me" })}
                data={[{ value: "team", label: t("Everyone in my team") }, { value: "me", label: t("Only me") }]} />
            </div>
          </div>
          <Textarea label={t("Tips for people using it")} description={t("One tip per line. Optional.")} autosize minRows={2} maxRows={8} value={d.tips} onChange={(e) => set({ tips: e.currentTarget.value })} />
        </Stack>
      </Card>

      {error && <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>}
      <Group justify="flex-end">
        <Button variant="default" onClick={onCancel}>{t("Cancel")}</Button>
        <Button disabled={!ready} loading={saving} onClick={() => onSave(d)}>{saveLabel}</Button>
      </Group>
    </Stack>
  );
}
