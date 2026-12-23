import { useMutation as useRpc } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Loader, SegmentedControl, Select, Slider, Stack, Text } from "@mantine/core";
import { useDebouncedValue } from "@mantine/hooks";
import { IconAlertCircle, IconArrowBackUp, IconArrowsExchange } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import { PredictService, type Column, type Model } from "../api/gen/mimir/v1/model_pb";
import { columnLabel, movable, numberRange, sliderStep } from "../lib/whatif";
import { locale, t } from "../i18n";
import { fieldText } from "../lib/cells";
import type { Answer, Question } from "./Ask";

const num = (v: number) => v.toLocaleString(locale, { maximumFractionDigits: 4 });

// said is an answer as people read it: the label and how sure, or the
// number.
function said(a: Answer | undefined) {
  if (!a) return "";
  if (a.number) return num(a.value ?? 0);
  const g = a.guesses?.[0];
  return g ? t("{label}, {n} out of 100", { label: g.label, n: Math.round(g.probability * 100) }) : "";
}

// WhatIf lets people move a row's values and see the answer move, and
// asks the server what the smallest change is that gives another answer.
// asked is the row as first asked and first its answer; answer asks the
// model again. flips says the model picks a label, so an answer can flip.
export function WhatIf({ model, columns, asked, first, answer, flips }: {
  model: Model; columns: Column[]; asked: Record<string, string>; first: Answer; answer: (q: Question) => Promise<Answer>; flips: boolean;
}) {
  const [row, setRow] = useState(asked);
  const [settled] = useDebouncedValue(row, 250);
  const moved = columns.some((c) => (row[c.name] ?? "") !== (asked[c.name] ?? ""));
  const now = useQuery({
    queryKey: ["what-if", model.id, model.version, settled],
    queryFn: () => answer({ fields: settled, topK: 1 }),
    enabled: columns.some((c) => (settled[c.name] ?? "") !== (asked[c.name] ?? "")),
    placeholderData: (prev) => prev,
    staleTime: Infinity,
  });
  const find = useRpc(PredictService.method.findFlips);
  const set = (name: string, v: string) => { find.reset(); setRow({ ...row, [name]: v }); };
  const shown = columns.filter(movable);
  if (shown.length === 0) return null;
  const changed = moved && now.data && said(now.data) !== said(first);

  return (
    <Card withBorder radius="lg" padding="lg">
      <Group justify="space-between" wrap="nowrap" align="flex-start" mb={4}>
        <Text fw={700}>{t("What if")}</Text>
        {moved && <Button variant="subtle" size="compact-sm" color="gray" leftSection={<IconArrowBackUp size={16} />} onClick={() => { find.reset(); setRow(asked); }}>{t("Back to the row you asked")}</Button>}
      </Group>
      <Text size="sm" c="dimmed" mb="md">{t("Move the values to see how the answer changes. Nothing is saved.")}</Text>

      <Card radius="md" padding="sm" bg="var(--mantine-color-default-hover)" mb="md" aria-live="polite">
        <Group justify="space-between" wrap="wrap" gap="xs">
          <div>
            <Text size="xs" c="dimmed">{moved ? t("Answer now") : t("Answer")}</Text>
            <Group gap="xs" wrap="nowrap">
              <Text fw={700} c={changed ? "var(--mantine-primary-color-light-color)" : undefined}>{said(moved && now.data ? now.data : first)}</Text>
              {moved && now.isFetching && <Loader size="xs" />}
            </Group>
          </div>
          {moved && (
            <div className="text-right">
              <Text size="xs" c="dimmed">{t("Was")}</Text>
              <Text size="sm">{said(first)}</Text>
            </div>
          )}
        </Group>
        {now.error && <Text size="sm" c="red" mt={4}>{message(now.error)}</Text>}
      </Card>

      <Stack gap="md">
        {shown.map((c) => <Mover key={c.name} column={c} value={row[c.name] ?? ""} was={asked[c.name] ?? ""} onChange={(v) => set(c.name, v)} />)}
      </Stack>

      {flips && (
        <Stack gap="xs" mt="lg">
          <Text size="sm" fw={600}>{t("What would change the answer?")}</Text>
          {!find.data && (
            <>
              <Text size="sm" c="dimmed">{t("Find the smallest change to this row that gives another answer.")}</Text>
              {find.error && <Alert color="red" icon={<IconAlertCircle />}>{message(find.error)}</Alert>}
              <Button variant="light" className="self-start" leftSection={<IconArrowsExchange size={18} />} loading={find.isPending} onClick={() => find.mutate({ modelId: model.id, fields: row })}>{t("Find it")}</Button>
            </>
          )}
          {find.data && find.data.flips.length === 0 && (
            <Text size="sm" c="dimmed">{t("No change within each column's usual range gives another answer: the model is set on {label} here.", { label: find.data.label })}</Text>
          )}
          {find.data?.flips.map((f, i) => (
            <Card key={i} withBorder radius="md" padding="sm">
              <Group justify="space-between" wrap="wrap" gap="xs" align="flex-start">
                <div className="min-w-0 flex-1">
                  {f.changes.map((ch) => (
                    <Text key={ch.column} size="sm">{t("{column} from {from} to {to}", { column: columnLabel(ch.column), from: ch.from, to: ch.to })}</Text>
                  ))}
                  <Text size="sm" c="dimmed">{t("The answer becomes {label}, {n} out of 100.", { label: f.label, n: Math.round(f.chance * 100) })}</Text>
                </div>
                <Button size="compact-sm" variant="default" onClick={() => setRow({ ...row, ...Object.fromEntries(f.changes.map((ch) => [ch.column, ch.to])) })}>{t("Try it")}</Button>
              </Group>
            </Card>
          ))}
        </Stack>
      )}
    </Card>
  );
}

// Mover is one column's control: a slider for a number, a list for a
// category, yes or no.
function Mover({ column: c, value, was, onChange }: { column: Column; value: string; was: string; onChange: (v: string) => void }) {
  const name = columnLabel(c.name);
  if (c.kind === "category") {
    return <Select label={name} data={c.values} value={value || null} onChange={(v) => onChange(v ?? "")} searchable allowDeselect={false} placeholder={t("Pick one")} />;
  }
  if (c.kind === "yesno") {
    return (
      <Stack gap={4}>
        <Text size="sm" fw={500}>{name}</Text>
        <SegmentedControl className="self-start" data={[{ value: "yes", label: t("Yes") }, { value: "no", label: t("No") }, ...(c.blank ? [{ value: "", label: t("Not known") }] : [])]} value={value || (c.blank ? "" : "no")} onChange={onChange} />
      </Stack>
    );
  }
  const read = (v: string) => (v.trim() === "" || Number.isNaN(Number(v)) ? c.fill : Number(v));
  const n = read(value);
  const start = read(was);
  const lo = Math.min(numberRange(c, n)[0], numberRange(c, start)[0]);
  const hi = Math.max(numberRange(c, n)[1], numberRange(c, start)[1]);
  const step = sliderStep(lo, hi, start);
  const places = Math.max(0, -Math.floor(Math.log10(step)));
  return (
    <Stack gap={4}>
      <Group justify="space-between" wrap="nowrap">
        <Text size="sm" fw={500} truncate>{name}</Text>
        <Text size="sm" ff="monospace">{c.blank && value.trim() === "" ? t("Not known") : num(n)}</Text>
      </Group>
      <Slider
        min={lo}
        max={hi}
        step={step}
        value={n}
        onChange={(v) => onChange(fieldText(c, Number(v.toFixed(places))))}
        label={num}
        marks={[{ value: start }]}
        aria-label={name}
      />
      <Group justify="space-between">
        <Text size="xs" c="dimmed">{num(lo)}</Text>
        <Text size="xs" c="dimmed">{num(hi)}</Text>
      </Group>
    </Stack>
  );
}
