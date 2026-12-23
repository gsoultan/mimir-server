import type { MessageInitShape } from "@bufbuild/protobuf";
import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Group, Loader, Select, Stack, Text, TextInput, ThemeIcon } from "@mantine/core";
import { IconAlertCircle, IconDatabase, IconKeyboard, IconPlus, IconSparkles, IconTable, IconTrash, IconUpload } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState, type CSSProperties } from "react";

import { message } from "../api/client";
import { SolutionRowsSchema, SolutionService, type SolutionList } from "../api/gen/mimir/v1/solution_pb";
import { DatasetKind } from "../api/gen/mimir/v1/training_pb";
import { listConnections, listDatasets, listSolutions, whoAmI } from "../api/queries";
import { locale, t } from "../i18n";
import { splitLine } from "../lib/cells";
import { Choices } from "./Choices";
import { ConnectionPicker } from "./Connections";
import { CsvDrop, type CsvFile } from "./CsvDrop";
import { QueryEditor } from "./QueryBuilder";

// ExtraList is one more list a solution reads besides its main one, such
// as its people or their days off, as the builder keeps it.
export type ExtraList = {
  name: string;
  source: "typed" | "upload" | "query" | "dataset" | "solution";
  file?: CsvFile;
  typed: string[][];
  datasetId: string;
  connId: string;
  query: string;
  // read is the query last read, so typing doesn't read on every key.
  read: string;
  solutionId: string;
  // saved is what the server already keeps for an uploaded list.
  saved?: { columns: string[]; rows: number };
};

export const newList = (name: string, source: ExtraList["source"] = "typed"): ExtraList =>
  ({ name, source, typed: [], datasetId: "", connId: "", query: "", read: "", solutionId: "" });

// listOf is a saved list, ready to change.
export function listOf(l: SolutionList): ExtraList {
  const out = newList(l.name, "upload");
  const r = l.rows;
  if (r?.datasetId) return { ...out, source: "dataset", datasetId: r.datasetId };
  if (r?.query) return { ...out, source: "query", connId: r.connection?.connectionId ?? "", query: r.query, read: r.query };
  if (r?.solutionId) return { ...out, source: "solution", solutionId: r.solutionId };
  return { ...out, saved: { columns: [...l.columns], rows: Number(l.rowsCount) } };
}

const csvCell = (v: string) => /[",\n]/.test(v) ? `"${v.replace(/"/g, '""')}"` : v;
const enc = new TextEncoder();

// typedCsv writes typed rows under header as a CSV file.
export function typedCsv(header: string[], rows: string[][]): Uint8Array {
  const lines = [header, ...rows.filter((r) => r.some((c) => c.trim()))].map((r) => r.map((c) => csvCell(c.trim())).join(","));
  return enc.encode(lines.join("\n") + "\n");
}

// listRows is how a list goes to the server; undefined keeps the file the
// solution already has for it, or means nothing is given yet.
export function listRows(l: ExtraList, typedHeader: string[]): MessageInitShape<typeof SolutionRowsSchema> | undefined {
  switch (l.source) {
    case "typed": return l.typed.some((r) => r.some((c) => c.trim())) ? { csv: typedCsv(typedHeader, l.typed) } : undefined;
    case "upload": return l.file ? { csv: l.file.csv } : undefined;
    case "dataset": return l.datasetId ? { datasetId: l.datasetId } : undefined;
    case "query": return l.connId && l.read ? { connection: { connectionId: l.connId }, query: l.read } : undefined;
    case "solution": return l.solutionId ? { solutionId: l.solutionId } : undefined;
  }
}

// listReady says whether a list has rows to read.
export const listReady = (l: ExtraList, typedHeader: string[]) => !!listRows(l, typedHeader) || (l.source === "upload" && !!l.saved);

// useListColumns reads a list's columns and how many rows it has, so the
// pickers offer its columns and nothing has to be typed.
export function useListColumns(l: ExtraList | undefined, typedHeader: string[]): { columns: string[]; rows?: number; reading: boolean; error?: string } {
  const sols = useQuery(listSolutions);
  const check = useMutation(SolutionService.method.checkSolution);
  const [got, setGot] = useState<{ key: string; columns: string[]; rows: number }>();
  const [error, setError] = useState<string>();
  const key = !l ? "" : l.source === "upload" ? (l.file ? `f:${l.file.name}:${l.file.csv.length}` : "")
    : l.source === "dataset" ? (l.datasetId ? `d:${l.datasetId}` : "")
    : l.source === "query" ? (l.connId && l.read ? `q:${l.connId}:${l.read}` : "") : "";
  useEffect(() => {
    setError(undefined);
    if (!key || !l) return;
    const rows = listRows(l, typedHeader);
    check.mutate({ rows }, {
      onSuccess: (r) => setGot({ key, columns: r.columns, rows: Number(r.rows) }),
      onError: (e) => setError(message(e)),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  if (!l) return { columns: [], reading: false };
  if (l.source === "typed") return { columns: typedHeader, rows: l.typed.filter((r) => r.some((c) => c.trim())).length, reading: false };
  if (l.source === "solution") {
    const s = sols.data?.solutions.find((x) => x.id === l.solutionId);
    return { columns: s?.latest?.columns ?? [], rows: s?.latest ? Number(s.latest.results) : undefined, reading: false };
  }
  if (got && got.key === key) return { columns: got.columns, rows: got.rows, reading: false, error };
  if (!key && l.saved) return { columns: l.saved.columns, rows: l.saved.rows, reading: false };
  return { columns: [], reading: check.isPending, error };
}

type ListInfo = ReturnType<typeof useListColumns>;

// useListTitle is what a list is, in a few words: its file, table,
// connection or solution. "" until one is picked.
export function useListTitle(l: ExtraList): string {
  const me = useQuery(whoAmI);
  const { data: conns } = useQuery({ ...listConnections, enabled: l.source === "query" && !!me.data?.permissions.includes("databases.query") });
  const { data: datasets } = useQuery(listDatasets);
  const { data: sols } = useQuery(listSolutions);
  switch (l.source) {
    case "typed": return l.typed.some((r) => r.some((c) => c.trim())) ? t("Typed here") : "";
    case "upload": return l.file?.name ?? (l.saved ? t("The file you uploaded") : "");
    case "dataset": return datasets?.datasets.find((d) => d.id === l.datasetId)?.name ?? "";
    case "solution": return sols?.solutions.find((s) => s.id === l.solutionId)?.name ?? "";
    case "query": return l.read ? conns?.connections.find((c) => c.id === l.connId)?.name ?? t("A database") : "";
  }
}

const rowCount = (n: number) => n === 1 ? t("1 row") : t("{n} rows", { n: n.toLocaleString(locale) });

// listSays is a list in one line, such as "Athena, 41,293 rows".
export const listSays = (title: string, info: ListInfo) => title && info.rows !== undefined ? t("{name}, {rows}", { name: title, rows: rowCount(info.rows) }) : title;

// ListPart is a list as one line once it is picked, with Change to pick
// another; before that it is ListSource. info is what useListColumns read.
export function ListPart({ info, ...p }: Parameters<typeof ListSource>[0] & { info: ListInfo }) {
  const l = p.value;
  const [open, setOpen] = useState(false);
  const title = useListTitle(l);
  if (open || l.source === "typed" || !title || info.error || !info.columns.length) {
    return <ListSource {...p} onChange={(next) => { p.onChange(next); if (next.source !== "typed" && listReady(next, p.typedHeader)) setOpen(false); }} />;
  }
  const I = { upload: IconUpload, dataset: IconTable, solution: IconSparkles, query: IconDatabase }[l.source];
  return (
    <div className="conn-row">
      <ThemeIcon size={36} radius="md" bg="var(--mimir-surface)" c="var(--mantine-color-text)" className="shrink-0"><I size={18} /></ThemeIcon>
      <div className="min-w-0 flex-1">
        <Text size="sm" fw={650} className="break-words" lh={1.35}>{title}</Text>
        <Text size="xs" c="dimmed">{[info.rows !== undefined ? rowCount(info.rows) : "", l.source === "query" || l.source === "solution" ? t("read again on every run") : ""].filter(Boolean).join(", ")}</Text>
      </div>
      <Button variant="default" size="xs" onClick={() => setOpen(true)}>{t("Change")}</Button>
    </div>
  );
}

// ListSource picks where a list comes from: typed here, a file, a
// database, a table already here or another solution's latest result.
export function ListSource({ value: l, onChange, typedHeader, typedLabels, canConnect, exclude, hint }: {
  value: ExtraList; onChange: (l: ExtraList) => void;
  // typedHeader names the columns of a list typed here; typedLabels are
  // what people see over them.
  typedHeader: string[]; typedLabels: string[];
  canConnect: boolean; exclude?: string; hint: string;
}) {
  const set = (p: Partial<ExtraList>) => onChange({ ...l, ...p });
  const { data: datasets } = useQuery(listDatasets);
  const { data: sols } = useQuery(listSolutions);
  const info = useListColumns(l, typedHeader);
  const [query, setQuery] = useState(l.query);
  const tables = (datasets?.datasets ?? []).filter((d) => d.kind === DatasetKind.TABLE && (!d.madeFor || d.id === l.datasetId)).map((d) => ({ value: d.id, label: d.name }));
  const solutions = (sols?.solutions ?? []).filter((s) => s.id !== exclude).map((s) => ({ value: s.id, label: s.name }));
  return (
    <Stack gap="sm">
      <Choices label={t("Where the rows come from")} min={136} value={l.source} onChange={(v) => set({ source: v as ExtraList["source"] })} data={[
        ...(typedHeader.length ? [{ value: "typed", label: t("Type them"), icon: IconKeyboard }] : []),
        { value: "upload", label: t("Upload"), icon: IconUpload },
        ...(canConnect || l.source === "query" ? [{ value: "query", label: t("Database"), icon: IconDatabase }] : []),
        { value: "dataset", label: t("Table here"), icon: IconTable },
        { value: "solution", label: t("A solution"), icon: IconSparkles },
      ]} />
      {l.source === "typed" && <TypedRows header={typedLabels} rows={l.typed} onChange={(typed) => set({ typed })} />}
      {l.source === "upload" && (
        <CsvDrop file={l.file} onFile={(file) => set({ file })} sheets
          hint={l.saved ? t("Keeps the file you uploaded before. Drop a new one to replace it.") : hint} />
      )}
      {l.source === "dataset" && (
        <Select placeholder={t("Pick a table")} data={tables} value={l.datasetId || null} onChange={(v) => set({ datasetId: v ?? "" })} searchable
          nothingFoundMessage={t("No tables yet.")} />
      )}
      {l.source === "solution" && (
        <Select placeholder={t("Pick a solution")} data={solutions} value={l.solutionId || null} onChange={(v) => set({ solutionId: v ?? "" })} searchable
          description={t("Its latest result is read each time this one runs.")} nothingFoundMessage={t("No other solutions yet.")} />
      )}
      {l.source === "query" && (
        <Stack gap="sm">
          <Text size="sm" c="dimmed">{t("Read again every time the solution runs, so a daily run always has today's rows.")}</Text>
          <ConnectionPicker only={["database"]} value={l.connId} onChange={(connId) => set({ connId, read: "" })} />
          {l.connId && <QueryEditor connectionId={l.connId} query={query} onQuery={setQuery} stacked placeholder="SELECT name, area FROM salespeople WHERE active" />}
          <Group>
            <Button variant="default" disabled={!l.connId || !query.trim() || l.read === query.trim()} loading={info.reading}
              onClick={() => set({ query: query.trim(), read: query.trim() })}>{t("Read the list")}</Button>
          </Group>
        </Stack>
      )}
      {info.reading && <Group gap="xs"><Loader size="xs" /><Text size="sm" c="dimmed">{t("Reading the list…")}</Text></Group>}
      {info.error && <Alert color="red" icon={<IconAlertCircle />}>{info.error}</Alert>}
      {l.source !== "typed" && info.columns.length > 0 && (
        <Group gap={6}>
          {info.rows !== undefined && <Badge variant="light" color="gray">{info.rows === 1 ? t("1 row") : t("{n} rows", { n: info.rows.toLocaleString(locale) })}</Badge>}
          <Text size="xs" c="dimmed" truncate className="min-w-0 flex-1">{info.columns.join(", ")}</Text>
        </Group>
      )}
    </Stack>
  );
}

// TypedRows is a small table to type a few rows into; pasting lines from
// a spreadsheet fills it.
function TypedRows({ header, rows, onChange }: { header: string[]; rows: string[][]; onChange: (rows: string[][]) => void }) {
  const shown = rows.length ? rows : [header.map(() => "")];
  const setAt = (i: number, j: number, v: string) => onChange(shown.map((r, k) => k === i ? r.map((c, m) => m === j ? v : c) : r));
  const paste = (i: number, text: string) => {
    const lines = text.split(/\r?\n/).filter((x) => x.trim()).map((x) => splitLine(x));
    if (lines.length < 2 && (lines[0]?.length ?? 0) < 2) return false;
    onChange([...shown.slice(0, i), ...lines.map((c) => header.map((_, m) => c[m] ?? "")), ...shown.slice(i + 1)]);
    return true;
  };
  // On a phone each row's fields stack, each saying what it is; wider,
  // they line up under one header.
  const cols = { "--cols": `repeat(${header.length}, minmax(0, 1fr)) auto` } as CSSProperties;
  const grid = "grid gap-2 @lg:[grid-template-columns:var(--cols)]";
  return (
    <Stack gap={6} className="sized">
      <div className={`hidden @lg:grid ${grid}`} style={cols}>
        {header.map((h) => <Text key={h} size="xs" fw={600} c="dimmed">{h}</Text>)}
        <span />
      </div>
      {shown.map((r, i) => (
        <div key={i} className={`${grid} items-center rounded-[14px] @max-lg:bg-[var(--mimir-sunken)] @max-lg:p-3`} style={cols}>
          {header.map((h, j) => (
            <TextInput key={h} size="sm" aria-label={h} placeholder={h} value={r[j] ?? ""} onChange={(e) => setAt(i, j, e.currentTarget.value)}
              onPaste={(e) => { if (paste(i, e.clipboardData.getData("text"))) e.preventDefault(); }} />
          ))}
          <ActionIcon variant="subtle" color="gray" className="@max-lg:justify-self-end" aria-label={t("Remove this row")} onClick={() => onChange(shown.filter((_, k) => k !== i))}><IconTrash size={14} /></ActionIcon>
        </div>
      ))}
      <Group justify="space-between">
        <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange([...shown, header.map(() => "")])}>{t("Add a row")}</Button>
        <Text size="xs" c="dimmed">{t("Paste rows from a spreadsheet to fill it.")}</Text>
      </Group>
    </Stack>
  );
}
