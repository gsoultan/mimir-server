import { ActionIcon, Anchor, Badge, Button, Code, Group, Modal, ScrollArea, SegmentedControl, Stack, Text, TextInput, Tooltip, UnstyledButton } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import "./QueryWorkspace.css";
import type { EditorView } from "@codemirror/view";
import { IconChevronDown, IconChevronRight, IconCode, IconKey, IconLink, IconLock, IconPlayerPlay, IconSearch, IconTable, IconWand, IconCheck, IconMaximize } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";

import type { DbTable } from "../api/gen/mimir/v1/connection_pb";
import { listConnections, listTables } from "../api/queries";
import { t } from "../i18n";
import { count } from "../lib/templates";
import { dialectName, SqlEditor } from "./SqlEditor";
import { Builder, BuiltSql, noSpec, Preview, useBuilt, type Spec } from "./QueryBuilder";

export type Mode = "pick" | "sql";

const kindWords: Record<string, string> = { number: t("number"), text: t("text"), time: t("date and time"), bool: t("yes or no"), other: t("other") };

// QueryWorkspace is where a query is made, on the whole screen, the way a
// SQL tool lays it out: what the database holds on the left, the query
// at the top and its rows under it. Picking columns and writing SQL are
// two ways of working in the same place, switched at the top.
export function QueryWorkspace({ connectionId, title, names, current, start, mode: startMode, onClose, onUse }: {
  connectionId: string; title?: string; names?: string[]; current: string; start?: Spec; mode: Mode;
  onClose: () => void; onUse: (q: string, spec?: Spec) => void;
}) {
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const conns = useQuery(listConnections);
  const conn = conns.data?.connections.find((c) => c.id === connectionId);
  const tables = useQuery(listTables(connectionId));
  const [mode, setMode] = useState<Mode>(startMode);
  const [spec, setSpec] = useState<Spec>(start ?? noSpec);
  const { sql: built, error: buildError } = useBuilt(connectionId, spec);
  const [sql, setSql] = useState(current);
  const [tries, setTries] = useState(current.trim() && (startMode === "sql" || start) ? 1 : 0);
  const [pane, setPane] = useState<"left" | "query" | "rows">(startMode === "pick" ? "left" : "query");
  const [rowsHeight, setRowsHeight] = useState<number>();
  const view = useRef<EditorView>(null);
  const right = useRef<HTMLDivElement>(null);
  const query = mode === "pick" ? built : sql;
  const tryIt = () => { if (query.trim()) { setTries((n) => n + 1); if (phone) setPane("rows"); } };

  // Writing SQL starts from what the picks wrote.
  const toSql = () => { if (built.trim()) setSql(built); setMode("sql"); };
  const insert = (text: string) => {
    const v = view.current;
    if (!v) return;
    v.dispatch(v.state.replaceSelection(text));
    v.focus();
  };

  // The switch is laid out across, so only left and right flip it. Up and
  // down mean the lines of the query: they go into the editor instead of
  // swapping the page, which would also rewrite the SQL from the picks.
  // A click on SQL while it's already open puts the cursor back too.
  const keepArrows = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    e.preventDefault();
    if (mode === "sql") view.current?.focus();
  };
  const backToEditor = () => { if (mode === "sql") requestAnimationFrame(() => view.current?.focus()); };

  // The line between the query and its rows can be dragged.
  const drag = (e: PointerEvent<HTMLDivElement>) => {
    const box = right.current!.getBoundingClientRect();
    const grip = e.currentTarget;
    grip.setPointerCapture(e.pointerId);
    const move = (m: globalThis.PointerEvent) => setRowsHeight(Math.min(box.height - 140, Math.max(120, box.bottom - m.clientY)));
    const stop = () => { grip.removeEventListener("pointermove", move); grip.removeEventListener("pointerup", stop); };
    grip.addEventListener("pointermove", move);
    grip.addEventListener("pointerup", stop);
    e.preventDefault();
  };

  const left = mode === "pick"
    ? <ScrollArea className="ws-left" type="auto"><div className="p-3"><Builder connectionId={connectionId} spec={spec} setSpec={setSpec} names={names} /></div></ScrollArea>
    : <Schema tables={tables.data?.tables ?? []} loading={tables.isPending} names={names} onPick={insert} />;
  const top = (
    <div className="ws-query">
      <Group justify="space-between" wrap="nowrap" gap="xs" className="ws-bar">
        <Group gap={8} wrap="nowrap" className="min-w-0">
          {mode === "pick" ? <IconWand size={16} className="opacity-70" /> : <IconCode size={16} className="opacity-70" />}
          <Text size="sm" fw={650}>{mode === "pick" ? t("The SQL it wrote") : t("SQL · {dialect}", { dialect: dialectName(conn?.kind) })}</Text>
        </Group>
        {mode === "pick" && built && <Anchor size="sm" component="button" type="button" onClick={toSql}>{t("Edit the SQL")}</Anchor>}
      </Group>
      {mode === "pick"
        ? <ScrollArea className="min-h-0 flex-1" type="auto"><BuiltSql sql={built} error={buildError} /></ScrollArea>
        : <div className="flex min-h-0 flex-1 flex-col px-2 pb-2"><SqlEditor value={sql} onChange={setSql} tables={tables.data?.tables ?? []} kind={conn?.kind} names={names} label={title ?? t("Query")} fill autoFocus onRun={tryIt} onView={(v) => { view.current = v; }} /></div>}
    </div>
  );
  const rows = (
    <div className="ws-rows" style={!phone && rowsHeight ? { height: rowsHeight, flex: "none" } : undefined}>
      <Group justify="space-between" wrap="nowrap" gap="xs" className="ws-bar">
        <Group gap={8} wrap="nowrap"><IconTable size={16} className="opacity-70" /><Text size="sm" fw={650}>{t("The rows")}</Text></Group>
      </Group>
      <div className="flex min-h-0 flex-1 flex-col px-3 pb-3">
        {tries > 0 ? <Preview connectionId={connectionId} query={query} trigger={tries} fill />
          : <Stack gap={4} align="center" justify="center" className="flex-1 text-center">
              <div className="qb-skel">{[0, 1, 2].map((i) => <div key={i}><i /><i /><i /></div>)}</div>
              <Text fw={700}>{query.trim() ? t("Try it to see the first rows here") : mode === "pick" ? t("Pick a table to see its rows here") : t("Write the query, then try it")}</Text>
            </Stack>}
      </div>
    </div>
  );

  const header = (
    <div className="ws-head">
      <div className="min-w-0">
        <Text component="h2" fw={700} size="xl" ff="var(--font-display)" lh={1.2} m={0}>{t("The query")}</Text>
        <Text size="xs" c="dimmed" truncate>{title && conn ? t("For: {name} · from {connection}", { name: title, connection: conn.name }) : conn?.name}</Text>
      </div>
      <SegmentedControl value={mode} onChange={(v) => v === "sql" ? toSql() : setMode("pick")} className="ws-mode" onKeyDown={keepArrows} onClick={backToEditor}
        data={[{ value: "pick", label: <Group gap={6} wrap="nowrap" justify="center"><IconWand size={15} />{t("Pick")}</Group> }, { value: "sql", label: <Group gap={6} wrap="nowrap" justify="center"><IconCode size={15} />{t("SQL")}</Group> }]} />
      <Group gap="xs" wrap="nowrap" className="ws-actions" style={{ whiteSpace: "nowrap" }}>
        <Button variant="default" leftSection={<IconPlayerPlay size={15} />} disabled={!query.trim()} onClick={tryIt}
          rightSection={<span className="kbd" style={{ marginLeft: 2 }}>Ctrl ↵</span>} visibleFrom="sm">{tries > 0 ? t("Try it again") : t("Try it")}</Button>
        <Button variant="white" color="dark" onClick={onClose} visibleFrom="sm">{t("Cancel")}</Button>
        <Button leftSection={<IconCheck size={16} />} disabled={!query.trim()} onClick={() => onUse(query, mode === "pick" ? spec : undefined)} visibleFrom="sm">{t("Use this query")}</Button>
      </Group>
    </div>
  );

  return (
    // Escape is the editor's, such as to close its suggestions, so it
    // never throws the query away; Cancel does.
    // On a phone it takes the whole screen; elsewhere it is a big window
    // over the page, so people still see where they came from.
    <Modal opened onClose={onClose} fullScreen={phone} withCloseButton={false} closeOnEscape={false} padding={0} radius={phone ? 0 : "xl"}
      size={phone ? "100%" : "min(1440px, calc(100vw - 48px))"} yOffset={phone ? 0 : 24}
      styles={{ body: { height: phone ? "100dvh" : "calc(100dvh - 48px)", padding: 0 }, content: { overflow: "hidden" } }}>
      <div className="ws" style={{ height: "100%" }}>
        {header}
        {phone ? (
          <>
            <div className="px-3 pb-2">
              <SegmentedControl fullWidth value={pane} onChange={(v) => setPane(v as typeof pane)}
                data={[{ value: "left", label: mode === "pick" ? t("Picks") : t("Tables") }, { value: "query", label: t("Query") }, { value: "rows", label: t("Rows") }]} />
            </div>
            <div className="flex min-h-0 flex-1 flex-col px-3">{pane === "left" ? left : pane === "query" ? top : rows}</div>
            <div className="ws-foot">
              <Button variant="default" leftSection={<IconPlayerPlay size={15} />} disabled={!query.trim()} onClick={tryIt}>{t("Try it")}</Button>
              <Button variant="white" color="dark" onClick={onClose}>{t("Cancel")}</Button>
              <Button className="flex-1" leftSection={<IconCheck size={16} />} disabled={!query.trim()} onClick={() => onUse(query, mode === "pick" ? spec : undefined)}>{t("Use")}</Button>
            </div>
          </>
        ) : (
          <div className="ws-body" data-mode={mode}>
            {left}
            <div ref={right} className="ws-right">
              {top}
              <div className="ws-split" role="separator" aria-orientation="horizontal" aria-label={t("Make the rows taller or shorter")} onPointerDown={drag} onDoubleClick={() => setRowsHeight(undefined)} />
              {rows}
            </div>
          </div>
        )}
        <Group gap={8} wrap="nowrap" className="ws-note" visibleFrom="sm"><IconLock size={14} className="shrink-0" /><Text size="xs" c="dimmed">{t("mimir only reads, and stops after {seconds} seconds. It never changes your database.", { seconds: 30 })}</Text></Group>
      </div>
    </Modal>
  );
}

// Schema lists the database's tables and their columns. Clicking a name
// types it into the query where the cursor is.
function Schema({ tables, loading, names, onPick }: { tables: DbTable[]; loading: boolean; names?: string[]; onPick: (text: string) => void }) {
  const [find, setFind] = useState("");
  const [open, setOpen] = useState<Set<string>>(new Set());
  const wanted = useMemo(() => new Set((names ?? []).map((n) => n.toLowerCase())), [names]);
  const q = find.trim().toLowerCase();
  const shown = tables.filter((x) => !q || x.name.toLowerCase().includes(q) || x.columns.some((c) => c.name.toLowerCase().includes(q)));
  useEffect(() => { if (tables.length > 0 && open.size === 0) setOpen(new Set([tables[0]!.name])); }, [tables]); // eslint-disable-line react-hooks/exhaustive-deps
  const toggle = (name: string) => setOpen((s) => { const n = new Set(s); if (n.has(name)) n.delete(name); else n.add(name); return n; });
  return (
    <div className="ws-left flex flex-col">
      <div className="p-3 pb-2">
        <TextInput size="sm" leftSection={<IconSearch size={15} />} placeholder={t("Find a table or column")} value={find} onChange={(e) => setFind(e.currentTarget.value)} aria-label={t("Find a table or column")} />
        <Text size="xs" c="dimmed" mt={8}>{loading ? t("Reading the tables…") : t("{tables}. Click a name to put it in the query.", { tables: count(tables.length, "table") })}</Text>
      </div>
      <ScrollArea className="min-h-0 flex-1" type="auto">
        <div className="px-2 pb-3">
          {shown.map((x) => {
            const isOpen = open.has(x.name) || !!q;
            const cols = q && !x.name.toLowerCase().includes(q) ? x.columns.filter((c) => c.name.toLowerCase().includes(q)) : x.columns;
            return (
              <div key={x.name}>
                <div className="ws-table">
                  <ActionIcon variant="subtle" color="gray" size="sm" onClick={() => toggle(x.name)} aria-label={isOpen ? t("Hide its columns") : t("Show its columns")}>
                    {isOpen ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
                  </ActionIcon>
                  <UnstyledButton className="ws-name" onClick={() => onPick(x.name)}>
                    <IconTable size={15} className="shrink-0 opacity-70" />
                    <Text size="sm" fw={650} truncate className="flex-1">{x.name}</Text>
                    <Text size="xs" c="dimmed">{Number(x.rows) >= 0 ? Number(x.rows).toLocaleString() : ""}</Text>
                  </UnstyledButton>
                </div>
                {isOpen && cols.map((c) => (
                  <Tooltip key={c.name} label={c.type} openDelay={500} position="right">
                    <UnstyledButton className="ws-col" onClick={() => onPick(c.name)} data-wanted={wanted.has(c.name.toLowerCase()) || undefined}>
                      {c.key ? <IconKey size={12} className="shrink-0 opacity-60" /> : c.refTable ? <IconLink size={12} className="shrink-0 opacity-60" /> : <span className="w-3 shrink-0" />}
                      <Text size="xs" ff="monospace" truncate className="flex-1">{c.name}</Text>
                      {wanted.has(c.name.toLowerCase()) ? <Badge size="xs" variant="light" className="status-pill">{t("read")}</Badge>
                        : <Text size="xs" c="dimmed">{c.refTable || kindWords[c.kind] || c.type}</Text>}
                    </UnstyledButton>
                  </Tooltip>
                ))}
              </div>
            );
          })}
          {!loading && shown.length === 0 && <Text size="sm" c="dimmed" p="sm">{t("Nothing is called that.")}</Text>}
        </div>
      </ScrollArea>
    </div>
  );
}

// QueryCard is the query on the form: its first lines, with the
// workspace a click away, so the form stays short however long the query
// is. picks names what was picked when the builder wrote it.
export function QueryCard({ query, kind, picks, onOpen, onTry, trying, children }: { query: string; kind?: string; picks?: string[]; onOpen: () => void; onTry?: () => void; trying?: boolean; children?: ReactNode }) {
  const lines = query.trim().split("\n");
  return (
    <div className="q-box">
      <div className="q-top">
        <Group gap={6} className="min-w-0 flex-1" wrap="wrap">
          {picks
            ? <><IconWand size={16} className="shrink-0 opacity-70" />{picks.map((c) => <Badge key={c} variant="white" color="dark" radius="sm" className="normal-case">{c}</Badge>)}</>
            : <><IconCode size={16} className="opacity-70" /><Text size="xs" fw={650} c="dimmed">{t("SQL · {dialect}", { dialect: dialectName(kind) })}</Text>
              <Text size="xs" c="dimmed">· {lines.length === 1 ? t("1 line") : t("{n} lines", { n: lines.length })}</Text></>}
        </Group>
        {onTry && <Button size="compact-sm" variant="white" color="dark" leftSection={<IconPlayerPlay size={14} />} loading={trying} onClick={onTry}>{t("Try it")}</Button>}
        <Button size="compact-sm" leftSection={<IconMaximize size={14} />} onClick={onOpen}>{t("Open the query")}</Button>
      </div>
      <UnstyledButton className="q-peek" onClick={onOpen} aria-label={t("Open the query")}>
        <Code block className="q-peek-code">{lines.slice(0, 7).join("\n")}</Code>
        {lines.length > 7 && <div className="q-peek-more"><Text size="xs" fw={650}>{lines.length - 7 === 1 ? t("1 more line") : t("{n} more lines", { n: lines.length - 7 })}</Text></div>}
      </UnstyledButton>
      {children}
    </div>
  );
}
