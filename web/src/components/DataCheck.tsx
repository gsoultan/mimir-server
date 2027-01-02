import { Badge, Button, Card, Group, Select, SimpleGrid, Stack, Table, Tabs, Text } from "@mantine/core";
import { IconDownload } from "@tabler/icons-react";
import { type ReactNode, useState } from "react";

import type { DataCheck as Check } from "../api/gen/mimir/v1/template_pb";
import { count, download } from "../lib/templates";
import { t } from "../i18n";
import { DataPictures } from "./DataPictures";
import { Unfold } from "./kit";
import { DateChoice } from "./ScoredOn";

const marks = {
  ok: { sign: "✓", cls: "bg-[var(--mantine-color-teal-light)] text-[var(--mantine-color-teal-8)]" },
  warn: { sign: "!", cls: "bg-[var(--mantine-color-orange-light)] text-[var(--mantine-color-orange-9)]" },
  bad: { sign: "×", cls: "bg-[var(--mantine-color-red-light)] text-[var(--mantine-color-red-9)]" },
  info: { sign: "i", cls: "bg-[var(--mantine-color-blue-light)] text-[var(--mantine-color-blue-9)]" },
};
type Level = keyof typeof marks;

function Row({ level, children }: { level: Level; children: ReactNode }) {
  const m = marks[level];
  return (
    <Group wrap="nowrap" align="flex-start" gap="sm">
      <span aria-hidden="true" className={`flex size-6 shrink-0 items-center justify-center rounded-full text-sm font-extrabold ${m.cls}`}>{m.sign}</span>
      <div className="min-w-0 flex-1 text-sm">{children}</div>
    </Group>
  );
}

// answers sums up the answer column in a sentence.
function answers(c: Check) {
  if (c.numberAnswer && c.answers.length >= 20) return t("Every row has a number.");
  const top = c.answers.slice(0, 5).map((a) => `${a.value} (${a.count.toLocaleString()})`);
  const more = c.answers.length > 5 ? t(" and {n1} more", { n1: c.answers.length - 5 }) : "";
  return t("{count} found: {top}{more}.", { count: count(c.answers.length, "answer"), top: top.join(", "), more });
}

// isDateNote says a note is about which rows the model is scored on,
// which the date choice says itself.
const IDEAS = "This data can answer:";

function isDateNote(title: string) {
  return title === "Scored on random rows." || title.startsWith("Scored on the latest rows by ") || title.endsWith(" doesn't hold dates in most rows.");
}

// DataCheck shows how well uploaded data fits, and lets people match
// columns the server couldn't find by name. onMatch gets the template
// column and the dataset column picked for it, "" for none.
// An idea the server has for a table ends "Pick {model type}." or "Pick
// {model type} and make … the answer.": the model type becomes a link when
// the page can take someone there.
function idea(body: string, kindLink?: (title: string) => ReactNode) {
  const m = kindLink && /^(.*\bPick )(.+?)((?: and make .*|;.*)?\.)$/s.exec(body);
  const link = m ? kindLink!(m[2]!) : undefined;
  if (!m || !link) return body;
  return <>{m[1]}{link}{m[3]}</>;
}

export function DataCheck({ check, template, photos, sounds, onMatch, onDate, busy, kindLink }: {
  check: Check;
  template?: string;
  photos?: boolean;
  // sounds marks folders of sounds rather than photos.
  sounds?: boolean;
  onMatch?: (column: string, found: string) => void;
  // onDate, when set, lets people pick the column that says when each
  // row happened ("" lets mimir pick).
  onDate?: (column: string) => void;
  busy?: boolean;
  // kindLink, when set, turns a model type named in an idea into a link.
  kindLink?: (title: string) => ReactNode;
}) {
  const answer = check.columns.find((c) => c.answer);
  const unit = sounds ? "sound" : "photo";
  const missingAnswer = !!template && !photos && !answer;
  const lost = check.columns.filter((c) => c.status === "missing");
  const found = check.columns.filter((c) => c.status !== "missing").length;
  // Notes the rows below already say in their own way.
  const notes = check.notes.filter((n) => !(template && (n.title === "Which column is the answer?" || (/(isn't|aren't) there/.test(n.title) || n.title.startsWith("More columns make answers")) && !photos)));
  const ideas = notes.filter((n) => n.title === IDEAS);
  const fixes = check.notes.filter((n) => n.level === "bad").length;
  const tips = check.notes.filter((n) => n.level === "warn").length;
  const pill = check.verdict === "bad"
    ? { color: "red", text: t("{fixes} to fix first", { fixes: count(fixes, "thing") }) }
    : tips > 0 ? { color: "orange", text: t("Ready, {tips} to look at", { tips: count(tips, "thing") }) } : { color: "teal", text: t("Ready") };
  const all = [...check.columns.filter((c) => c.found).map((c) => c.found), ...check.extraColumns];
  const choices = (keep: string) => [...new Set([...check.extraColumns, keep].filter(Boolean))];
  const pictures = !photos && !sounds && !!check.pictures;
  const [tab, setTab] = useState<string | null>("check");

  return (
    <Card withBorder radius="lg" padding="lg" aria-live="polite">
      <Group justify="space-between" mb="md">
        <Text fw={700}>{template ? t("Checking your data against the template") : t("Checking your data")}</Text>
        <Badge size="lg" radius="xl" variant="light" color={pill.color}>{pill.text}</Badge>
      </Group>
      {pictures && (
        <Tabs value={tab} onChange={setTab} mb="md">
          <Tabs.List>
            <Tabs.Tab value="check">{t("What we found")}</Tabs.Tab>
            <Tabs.Tab value="pictures">{t("Pictures")}</Tabs.Tab>
          </Tabs.List>
        </Tabs>
      )}
      {pictures && tab === "pictures" ? <DataPictures check={check} /> : (
        <Stack gap="sm">
          {photos || sounds ? check.folders.length > 0 && (
            <>
              <Row level="ok"><b>{count(check.folders.length, "folder")}{" "}{t("found.")}</b>{" "}{t("Each folder becomes one answer.")}</Row>
              <SimpleGrid cols={{ base: 2, sm: 4 }} spacing="xs">
                {check.folders.map((f) => {
                  const low = f.photos < (check.rowsMin > 0 ? check.rowsMin : 20);
                  return (
                    <div key={f.name} className={`rounded-lg border px-3 py-2 ${low ? "border-[var(--mantine-color-orange-3)] bg-[var(--mantine-color-orange-light)]" : "border-[var(--mantine-color-default-border)]"}`}>
                      <Text ff="monospace" size="sm" fw={600} truncate>{f.name}/</Text>
                      <Text size="xs" c="dimmed">{count(f.photos, unit)}{template && !f.expected ? t(" · new answer") : ""}</Text>
                    </div>
                  );
                })}
              </SimpleGrid>
              <Row level="ok"><b>{count(check.rows, unit)}{" "}{t("in all.")}</b> {sounds ? t("Each is heard as one second, from its middle; we convert every rate for you.") : t("They come in different sizes; we resize them for you.")}</Row>
            </>
          ) : (
            <>
              {template && <Row level={lost.some((c) => !c.optional) ? "warn" : "ok"}><b>{found}{" "}{t("of")}{" "}{check.columns.length}{" "}{t("columns found")}</b>{lost.length || check.columns.some((c) => c.status === "renamed") ? "." : t(" by name.")}</Row>}
              {template && check.columns.filter((c) => c.status === "renamed" && !c.answer).map((c) => (
                <Row key={c.name} level="ok"><b>{c.found}</b>{" "}{t("is used as")}{" "}<code>{c.name}</code>.</Row>
              ))}
              {template && lost.filter((c) => c.name !== check.columns[check.columns.length - 1]?.name).map((c) => (
                <Row key={c.name} level={c.optional ? "info" : "warn"}>
                  <div><b><code>{c.name}</code>{" "}{t("isn't in your file by that name.")}</b> {c.optional ? t("It's optional and makes answers more specific. Is it there under another one?") : t("Is it there under another one?")}</div>
                  <Select
                    mt={6}
                    className="max-w-xs"
                    size="sm"
                    aria-label={t("Your column for {name}", { name: c.name })}
                    placeholder={t("Not in my file")}
                    data={choices("")}
                    value={null}
                    disabled={busy || check.extraColumns.length === 0}
                    onChange={(v) => v && onMatch?.(c.name, v)}
                  />
                </Row>
              ))}
              {missingAnswer ? (
                <Row level="bad">
                  <div><b>{t("Which column is the answer?")}</b>{" "}{t("We couldn't find")}{" "}<code>{check.columns[check.columns.length - 1]?.name}</code>{t(", so")}{" "}<code>{check.answerColumn}</code>{" "}{t("is the answer for now.")}</div>
                  <Select
                    mt={6}
                    className="max-w-xs"
                    size="sm"
                    aria-label={t("The answer column")}
                    data={[...new Set([check.answerColumn, ...all])]}
                    value={check.answerColumn}
                    disabled={busy}
                    onChange={(v) => v && onMatch?.(check.columns[check.columns.length - 1]!.name, v)}
                  />
                  {onMatch && <Button mt={6} size="xs" variant="light" loading={busy} onClick={() => onMatch(check.columns[check.columns.length - 1]!.name, check.answerColumn)}>{t("Yes,")}{" "}{check.answerColumn}{" "}{t("is the answer")}</Button>}
                </Row>
              ) : check.answerColumn ? (
                <Row level="ok"><b>{t("The answer column is")}{" "}{check.answerColumn}.</b> {answers(check)}</Row>
              ) : (
                // Photos with boxes or masks have no answer column: the
                // answers are the things painted or boxed in them.
                <Row level="ok"><b>{t("What it learns to find.")}</b> {answers(check)}</Row>
              )}
              {!check.notes.some((n) => /, (enough to start|fewer than)/.test(n.title)) && <Row level="ok"><b>{count(check.rows, check.answerColumn ? "row" : "photo")}.</b></Row>}
              {!template && <Columns check={check} />}
            </>
          )}
          {onDate && (check.dateColumns.length > 0 || !!check.datePicked) && (
            <Row level="info"><DateChoice check={check} busy={busy} onPick={onDate} /></Row>
          )}
          {ideas.length > 0 && (
            <Row level="info">
              <b>{t("This data can answer:")}</b>
              <ul className="m-0 mt-1 ps-5">
                {ideas.map((n, i) => <li key={i}>{idea(n.body, kindLink)}</li>)}
              </ul>
            </Row>
          )}
          {notes.filter((n) => (!onDate || !isDateNote(n.title)) && n.title !== IDEAS).map((n, i) => (
            <Row key={i} level={n.level as Level}>
              <b>{n.title}</b> {n.body}
              {check.missingPhotos.length > 0 && /no photo/.test(n.title) && (
                <div className="mt-1">
                  <Button size="compact-sm" variant="subtle" leftSection={<IconDownload size={14} />} onClick={() => download("missing-photos.txt", "text/plain", check.missingPhotos.join("\n") + "\n")}>{t("Download the list")}</Button>
                </div>
              )}
            </Row>
          ))}
        </Stack>
      )}
    </Card>
  );
}

// How the server reads a column, in plain words.
function holds(c: Check["columns"][number], rows: bigint): string {
  const filled = Number(rows - c.empty);
  // Checks made before all values were counted stop at 1,001.
  const values = Number(c.values || c.distinct);
  const n1 = values > 1000 ? (c.values ? t("about {n}", { n: values.toLocaleString() }) : "1,000+") : values.toLocaleString();
  const each = values >= (values > 1000 ? 0.95 * filled : filled) || (!c.values && values > 1000);
  const sentences = c.foundKind === "text" && c.words >= 3 && !c.codes;
  if (filled >= 20 && each && c.foundKind !== "number" && c.foundKind !== "date" && !sentences) return t("an ID, to tell rows apart");
  switch (c.foundKind) {
    case "id": return each ? t("an ID, to tell rows apart") : t("an ID that comes back");
    case "number": return t("numbers");
    case "yesno": return t("yes or no");
    case "category": return c.distinct === 1n ? t("always the same") : t("one of {n1} values", { n1 });
    case "text": return c.codes ? t("one of {n1} codes", { n1 }) : t("text, about {words} words", { words: Math.round(c.words) });
    case "photo": return t("photo names");
    case "date": return t("dates");
  }
  return c.foundKind;
}

// Columns lists how the server read each column of someone's own table,
// so what the model learns from is no mystery.
function Columns({ check }: { check: Check }) {
  const cols = check.columns.filter((c) => !c.answer);
  if (cols.length === 0) return null;
  // IDs are listed, but nothing is learned from them.
  const learned = cols.filter((c) => c.foundKind !== "id").length;
  const empty = (c: Check["columns"][number]) => check.rows > 0n ? Number(c.empty) / Number(check.rows) : 0;
  return (
    <Unfold title={t("The model learns from {columns}.", { columns: count(learned, "column") })} names={t("What each column holds and how full it is")}>
      <Table.ScrollContainer minWidth={360}>
        <Table fz="xs" withTableBorder verticalSpacing={4}>
          <Table.Thead><Table.Tr><Table.Th>{t("Column")}</Table.Th><Table.Th>{t("Read as")}</Table.Th><Table.Th>{t("Filled")}</Table.Th></Table.Tr></Table.Thead>
          <Table.Tbody>
            {cols.map((c) => (
              <Table.Tr key={c.name}>
                <Table.Td ff="monospace">{c.name}</Table.Td>
                <Table.Td>{holds(c, check.rows)}{c.tellsAnswer ? <Badge ml={6} size="xs" color="orange" variant="light">{t("gives the answer away")}</Badge> : null}</Table.Td>
                <Table.Td c={empty(c) > 0.2 ? "orange.8" : undefined}>{Math.round(100 * (1 - empty(c)))}%</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Unfold>
  );
}
