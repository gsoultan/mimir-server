import { ActionIcon, Alert, Badge, Button, Card, Collapse, Group, Loader, ScrollArea, Select, Stack, Table, Text, Textarea, UnstyledButton } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconAlertCircle, IconArrowUp, IconCheck, IconChevronDown, IconChevronRight, IconMessagePlus, IconPlayerStopFilled, IconTable } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { z } from "zod";

import { listDatasets, listModels, whoAmI } from "../../api/queries";
import { ButtonLink } from "../../components/links";
import { HowItWorks } from "../../components/HowItWorks";
import { Note, Page, Pane, Says, Side } from "../../components/kit";
import { count } from "../../lib/templates";
import { t } from "../../i18n";

export const Route = createFileRoute("/_app/ask")({
  validateSearch: z.object({ model: z.string().optional() }),
  loader: ({ context }) => context.queryClient.ensureQueryData(listModels),
  component: AskData,
});

// What the server sends, a line at a time: the steps it took, then the
// answer, with the rows a model was asked about.
type Step = { tool: string; title: string; arguments: Record<string, unknown>; failed?: boolean; result: string };
type Rows = { dataset: string; columns: string[]; rows: string[][]; matched: number; kept: number };
type Event = { step?: Step; answer?: string; table?: Rows; error?: string; done?: boolean };

type Turn =
  | { role: "user"; content: string }
  | { role: "assistant"; content: string; steps: Step[]; table?: Rows; error?: string };

// examples are questions to start from, as people would ask them, made
// from the person's own models and data.
const examples = (model?: string, dataset?: string) => [
  t("What data and models do I have?"),
  ...(model ? [t("What can {model} answer?", { model })] : []),
  ...(model && dataset ? [t("Ask {model} about the rows of {dataset}. Which ones come first?", { model, dataset })] : []),
];

function AskData() {
  const { model: selected } = Route.useSearch();
  const navigate = Route.useNavigate();
  const { data } = useSuspenseQuery(listModels);
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: sets } = useQuery({ ...listDatasets, enabled: me.permissions.includes("models.write") });
  const phone = useMediaQuery("(max-width: 47.99em)") ?? false;
  const language = data.models.filter((m) => m.language);
  const model = language.find((m) => m.id === selected) ?? language[0];
  const [turns, setTurns] = useState<Turn[]>([]);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const stop = useRef<AbortController | null>(null);
  const bottom = useRef<HTMLDivElement>(null);

  useEffect(() => { bottom.current?.scrollIntoView({ block: "end" }); }, [turns]);
  useEffect(() => () => stop.current?.abort(), []);

  if (!model) {
    return (
      <Page title={t("Ask your data")} crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Ask your data") }]}>
        <Pane title={t("First, a language model")} end={<ButtonLink to="/models">{t("Go to models")}</ButtonLink>}>
          <Says>{t("Asking in plain words needs a language model to read your question. Upload one first, such as Qwen 2.5 7B Instruct as a GGUF file, then come back.")}</Says>
        </Pane>
      </Page>
    );
  }

  const ask = async (question: string) => {
    const before = turns;
    const asked: Turn[] = [...before, { role: "user", content: question }];
    let answer: Extract<Turn, { role: "assistant" }> = { role: "assistant", content: "", steps: [] };
    const show = () => setTurns([...asked, answer]);
    show();
    setBusy(true);
    const ctl = new AbortController();
    stop.current = ctl;
    try {
      const res = await fetch("/api/ask-data", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          model: model.id,
          question,
          // Earlier answers, without their steps, so the model can follow
          // up on them.
          turns: before.map((turn) => ({ role: turn.role, content: turn.content })).filter((turn) => turn.content),
        }),
        signal: ctl.signal,
      });
      if (!res.ok || !res.body) {
        const body = await res.json().catch(() => ({}));
        throw new Error(body.error ?? t("The question couldn't be asked."));
      }
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
      let buffered = "";
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buffered += value;
        const lines = buffered.split("\n");
        buffered = lines.pop() ?? "";
        for (const line of lines) {
          if (!line.trim()) continue;
          const e = JSON.parse(line) as Event;
          if (e.step) answer = { ...answer, steps: [...answer.steps, e.step] };
          if (e.answer) answer = { ...answer, content: e.answer };
          if (e.table) answer = { ...answer, table: e.table };
          if (e.error) answer = { ...answer, error: e.error };
          show();
        }
      }
    } catch (err) {
      answer = { ...answer, error: ctl.signal.aborted ? t("Stopped.") : err instanceof Error ? err.message : String(err) };
      show();
    } finally {
      setBusy(false);
      stop.current = null;
    }
  };

  const send = (text = draft) => {
    const q = text.trim();
    if (!q || busy) return;
    setDraft("");
    void ask(q);
  };
  const fresh = () => {
    stop.current?.abort();
    setTurns([]);
  };

  const asks = data.models.find((m) => !m.language)?.name;
  const side = (
    <Pane title={t("Who reads your question")} end={turns.length > 0 && <Button variant="default" leftSection={<IconMessagePlus size={18} />} onClick={fresh}>{t("New question")}</Button>}>
      <Select
        label={t("Language model that reads your question")}
        data={language.map((m) => ({ value: m.id, label: m.name }))}
        value={model.id}
        allowDeselect={false}
        onChange={(id) => { fresh(); void navigate({ search: { model: id ?? undefined } }); }}
      />
      <Says>{t("It picks the model and the data to use and shows you each step, so you can check how it got there.")}</Says>
      <Note>{t("Answers come from your models, which can be wrong. Check the steps and rows before you act on them.")}</Note>
    </Pane>
  );

  return (
    <Page title={t("Ask your data")} crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Ask your data") }]} actions={<HowItWorks kind="ask" />} intro={t("Ask your tables in normal words, and see how mimir found the answer.")}>
      <Side min={300}>
        <Card padding={0} className="m-card flex flex-col" mih={phone ? 380 : 460} style={{ "--k-grow": 2, borderRadius: "var(--mantine-radius-lg)" } as CSSProperties}>
          <ScrollArea className="flex-1" px={phone ? "md" : "lg"} py="md" h={phone ? "calc(100dvh - 360px)" : "min(620px, calc(100dvh - 320px))"}>
            <Stack gap="lg" aria-live="polite">
              {turns.length === 0 && (
                <Stack gap="sm" align="center" mt="xl">
                  <Text c="dimmed" ta="center">{t("Try one of these, or write your own.")}</Text>
                  <Group justify="center" gap="xs">
                    {examples(asks, sets?.datasets[0]?.name).map((ex) => (
                      <Button key={ex} variant="light" radius="xl" h="auto" py={8} maw="100%" styles={{ label: { whiteSpace: "normal", textAlign: "center" } }} onClick={() => send(ex)}>{ex}</Button>
                    ))}
                  </Group>
                </Stack>
              )}
              {turns.map((turn, i) => turn.role === "user" ? (
                <div key={i} className="flex justify-end">
                  <div className="max-w-[80%] whitespace-pre-wrap rounded-2xl rounded-br-md px-4 py-2.5" style={{ background: "var(--mantine-color-teal-light)" }}>
                    <Text>{turn.content}</Text>
                  </div>
                </div>
              ) : (
                <Stack key={i} gap="xs" className="max-w-full sm:max-w-[92%]">
                  <Text size="xs" fw={700} c="teal.8">{model.name}</Text>
                  <Stack gap={4}>
                    {turn.steps.map((s, j) => <StepLine key={j} step={s} />)}
                    {busy && i === turns.length - 1 && !turn.content && !turn.error && (
                      <Group gap="xs"><Loader size={14} /><Text size="sm" c="dimmed">{t("Working it out…")}</Text></Group>
                    )}
                  </Stack>
                  {turn.content && <Text className="whitespace-pre-wrap">{turn.content}</Text>}
                  {turn.table && <RowsTable table={turn.table} />}
                  {turn.error && <Alert color="red" icon={<IconAlertCircle />}>{turn.error}</Alert>}
                </Stack>
              ))}
              <div ref={bottom} />
            </Stack>
          </ScrollArea>
          <Stack gap={6} p={phone ? "sm" : "md"} pt={4}>
            <div className="flex items-end gap-2 rounded-xl border px-3 py-2" style={{ borderColor: "var(--mantine-color-default-border)" }}>
              <Textarea
                variant="unstyled"
                className="flex-1"
                autosize
                minRows={1}
                maxRows={6}
                placeholder={t("Ask a question about your data")}
                aria-label={t("Your question")}
                value={draft}
                onChange={(e) => setDraft(e.currentTarget.value)}
                onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !phone) { e.preventDefault(); send(); } }}
              />
              {busy ? (
                <Button size="sm" variant="default" leftSection={<IconPlayerStopFilled size={14} />} mb={2} onClick={() => stop.current?.abort()}>{t("Stop")}</Button>
              ) : (
                <ActionIcon size="lg" radius="xl" mb={2} aria-label={t("Send")} disabled={!draft.trim()} onClick={() => send()}><IconArrowUp size={18} /></ActionIcon>
              )}
            </div>
          </Stack>
        </Card>
        {side}
      </Side>
    </Page>
  );
}

// StepLine is one tool the model used, in words, with what it gave
// behind a toggle.
function StepLine({ step }: { step: Step }) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <UnstyledButton onClick={() => setOpen((o) => !o)} aria-expanded={open} className="rounded px-1 py-0.5">
        <Group gap={6} wrap="nowrap">
          {step.failed ? <IconAlertCircle size={16} color="var(--mantine-color-orange-7)" /> : <IconCheck size={16} color="var(--mantine-color-teal-7)" />}
          <Text size="sm" c="dimmed">{describe(step)}</Text>
          {open ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
        </Group>
      </UnstyledButton>
      <Collapse expanded={open}>
        <Text component="pre" size="xs" c="dimmed" className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap rounded-md p-2" style={{ background: "var(--mantine-color-default-hover)" }}>{step.result}</Text>
      </Collapse>
    </div>
  );
}

// describe says what a step did, in plain words.
function describe(s: Step): string {
  const a = s.arguments ?? {};
  const str = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
  const where = a.where && typeof a.where === "object" ? Object.entries(a.where as Record<string, unknown>).map(([k, v]) => `${k} ${String(v)}`).join(", ") : "";
  const failed = s.failed ? t(" (didn't work)") : "";
  switch (s.tool) {
    case "list_models":
      return t("Looked at your models and data");
    case "score_dataset":
      return (where
        ? t("Asked {model} about the rows of {dataset} where {where}", { model: str("model"), dataset: str("dataset"), where })
        : t("Asked {model} about the rows of {dataset}", { model: str("model"), dataset: str("dataset") })) + failed;
    case "predict":
      return t("Asked {model} about one case", { model: str("model") }) + failed;
    case "score_table":
      return t("Asked {model} about a list", { model: str("model") }) + failed;
    case "search_documents":
      return t("Searched {collection} for “{query}”", { collection: str("collection"), query: str("query") }) + failed;
    case "ask_documents":
      return t("Asked the documents in {collection}", { collection: str("collection") }) + failed;
  }
  return s.title + failed;
}

// RowsTable shows the rows a model was asked about, with its answers.
function RowsTable({ table }: { table: Rows }) {
  if (table.rows.length === 0) {
    return <Text size="sm" c="dimmed">{t("No rows of {dataset} matched.", { dataset: table.dataset })}</Text>;
  }
  const heading = (c: string) => (c === "answer" ? t("Answer") : c === "chance" ? t("Chance") : c);
  return (
    <Card withBorder radius="md" padding="sm">
      <Group gap="xs" mb="xs">
        <IconTable size={16} />
        <Text size="sm" fw={600}>{table.dataset}</Text>
        <Badge variant="light" color="gray">
          {table.kept > table.rows.length
            ? t("{shown} of {kept} rows shown", { shown: table.rows.length, kept: table.kept })
            : count(table.rows.length, "row", "rows")}
        </Badge>
      </Group>
      <Table.ScrollContainer minWidth={420}>
        <Table striped highlightOnHover verticalSpacing={4} fz="sm">
          <Table.Thead>
            <Table.Tr>{table.columns.map((c) => <Table.Th key={c}>{heading(c)}</Table.Th>)}</Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {table.rows.map((r, i) => <Table.Tr key={i}>{r.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Card>
  );
}
