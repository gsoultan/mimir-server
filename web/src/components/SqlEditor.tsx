import { acceptCompletion, autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap, startCompletion, type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { MySQL, PostgreSQL, SQLite, StandardSQL, sql, type SQLDialect, type SQLNamespace } from "@codemirror/lang-sql";
import { linter, type Diagnostic } from "@codemirror/lint";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import { EditorView, highlightActiveLine, highlightActiveLineGutter, keymap, lineNumbers, placeholder as placeholderExt } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { ActionIcon, Group, Modal, Text, Tooltip } from "@mantine/core";
import { IconMaximize } from "@tabler/icons-react";
import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";

import type { DbColumn, DbTable } from "../api/gen/mimir/v1/connection_pb";
import { t } from "../i18n";
import { aliasesOf, problemsOf } from "../lib/sql";

export { problemsOf };

// SqlEditor is where SQL is written by hand. It suggests the connection's
// tables and columns as you type, writes the whole ON part of a join from
// the links between tables, and underlines a table or column that doesn't
// exist with a one-click fix. A name still being typed, with the cursor
// at its end, isn't underlined yet.

const kindWords: Record<string, string> = { number: t("number"), text: t("text"), time: t("date and time"), bool: t("yes or no"), other: t("other") };

export function dialectOf(kind?: string): SQLDialect {
  return kind === "postgres" ? PostgreSQL : kind === "mysql" ? MySQL : kind === "sqlite" ? SQLite : StandardSQL;
}

export function dialectName(kind?: string) {
  return kind === "postgres" ? "PostgreSQL" : kind === "mysql" ? "MySQL" : kind === "sqlite" ? "SQLite" : "SQL";
}

function rowsWords(n: number) {
  if (n < 0) return "";
  if (n === 1) return t("1 row");
  return t("about {rows} rows", { rows: n.toLocaleString() });
}

// The panel beside a suggestion, built as plain DOM because the editor
// shows it outside React.
function infoBox(head: string, tags: string[], lines: string[]) {
  const box = document.createElement("div");
  box.className = "sql-info";
  const h = document.createElement("div");
  h.className = "sql-info-head";
  h.textContent = head;
  box.append(h);
  if (tags.length) {
    const row = document.createElement("div");
    row.className = "sql-info-tags";
    for (const tag of tags) {
      const s = document.createElement("span");
      s.textContent = tag;
      row.append(s);
    }
    box.append(row);
  }
  for (const l of lines) {
    const p = document.createElement("div");
    p.textContent = l;
    box.append(p);
  }
  return box;
}

function columnInfo(table: DbTable, c: DbColumn, reads: Set<string>) {
  const tagsOf = [kindWords[c.kind] ?? c.type, c.nullable ? t("can be empty") : t("never empty")];
  if (c.key) tagsOf.push(t("ID"));
  if (c.indexed) tagsOf.push(t("quick to search"));
  if (c.large) tagsOf.push(t("large"));
  const lines = [t("A column of {table}, stored as {type}.", { table: table.name, type: c.type })];
  if (c.refTable) lines.push(t("Links to {table}.", { table: c.refTable }));
  if (c.large) lines.push(t("Long text or JSON. Leaving it out makes the query faster."));
  if (reads.has(c.name.toLowerCase())) lines.push(t("Your models read this column."));
  return () => infoBox(c.name, tagsOf, lines);
}

function tableInfo(x: DbTable) {
  const n = Number(x.rows);
  const tagsOf = [t("{n} columns", { n: x.columns.length })];
  if (n >= 0) tagsOf.unshift(rowsWords(n));
  const cols = x.columns.slice(0, 8).map((c) => c.name).join(" · ") + (x.columns.length > 8 ? " …" : "");
  return () => infoBox(x.name, tagsOf, [cols]);
}

// schemaOf turns the tables into what the SQL language suggests from.
function schemaOf(tables: DbTable[], reads: Set<string>): SQLNamespace {
  const ns: Record<string, SQLNamespace> = {};
  for (const x of tables) {
    const self: Completion = { label: x.name, type: "table", detail: rowsWords(Number(x.rows)), info: tableInfo(x), boost: 1 };
    const children: Completion[] = x.columns.map((c) => ({
      label: c.name, type: "column", detail: kindWords[c.kind] ?? c.type, info: columnInfo(x, c, reads),
      boost: reads.has(c.name.toLowerCase()) ? 2 : c.large ? -1 : 0,
    }));
    ns[x.name] = { self, children };
  }
  return ns;
}

// joinsFor suggests, right after JOIN, the tables linked to the ones the
// query already reads, with the whole ON part.
function joinsFor(tables: DbTable[]) {
  return (ctx: CompletionContext): CompletionResult | null => {
    const before = ctx.state.sliceDoc(Math.max(0, ctx.pos - 200), ctx.pos);
    const m = /\bjoin\s+(\w*)$/i.exec(before);
    if (!m) return null;
    const text = ctx.state.doc.toString();
    const aliases = aliasesOf(text, tables);
    const used = new Set([...aliases.values()].map((x) => x.name));
    const taken = new Set(aliases.keys());
    const aliasFor = (name: string) => {
      const base = name.split(".").pop()!.toLowerCase();
      for (const a of [base[0]!, base.slice(0, 2), base.slice(0, 3), base]) if (!taken.has(a)) return a;
      return base;
    };
    const options: Completion[] = [];
    const seen = new Set<string>();
    // Each table the query reads, by the shortest name it goes by.
    const by = new Map<DbTable, string>();
    for (const [a, x] of aliases) if (!by.has(x) || a.length < by.get(x)!.length) by.set(x, a);
    for (const [from, alias] of by) {
      // This table points at another one.
      for (const c of from.columns.filter((c) => c.refTable)) {
        const to = tables.find((x) => x.name === c.refTable);
        if (!to || used.has(to.name)) continue;
        const a = aliasFor(to.name);
        const label = `${to.name} ${a} ON ${a}.${c.refColumn} = ${alias}.${c.name}`;
        if (seen.has(label)) continue;
        seen.add(label);
        options.push({ label, type: "join", detail: t("one for each row"), boost: 5, info: () => infoBox(to.name, [rowsWords(Number(to.rows))], [t("Each row of {table} has one {other}, so adding it keeps one row for each.", { table: from.name, other: to.name }), t("Linked by {column}, so the whole ON part is written for you.", { column: c.name })]) });
      }
      // Another table points at this one.
      for (const to of tables) {
        if (used.has(to.name)) continue;
        for (const c of to.columns.filter((c) => c.refTable === from.name)) {
          const a = aliasFor(to.name);
          const label = `${to.name} ${a} ON ${a}.${c.name} = ${alias}.${c.refColumn}`;
          if (seen.has(label)) continue;
          seen.add(label);
          options.push({ label, type: "join", detail: t("many for each row"), boost: 3, info: () => infoBox(to.name, [rowsWords(Number(to.rows))], [t("A row of {table} can have many {other}, so adding it can give more rows. Add the rows up to keep one for each.", { table: from.name, other: to.name })]) });
        }
      }
    }
    if (options.length === 0) return null;
    return { from: ctx.pos - m[1]!.length, options, validFor: /^\w*$/ };
  };
}

// columnsFor suggests, for a bare word, the columns of the tables the
// query reads, written with the table's alias when it reads more than one.
function columnsFor(tables: DbTable[], reads: Set<string>) {
  return (ctx: CompletionContext): CompletionResult | null => {
    const word = ctx.matchBefore(/[\w]+/);
    const before = ctx.state.sliceDoc(Math.max(0, (word?.from ?? ctx.pos) - 1), word?.from ?? ctx.pos);
    if (before === "." || (!word && !ctx.explicit)) return null;
    const by = new Map<DbTable, string>();
    for (const [a, x] of aliasesOf(ctx.state.doc.toString(), tables)) if (!by.has(x) || a.length < by.get(x)!.length) by.set(x, a);
    if (by.size === 0) return null;
    const many = by.size > 1;
    const options: Completion[] = [];
    for (const [x, alias] of by) {
      for (const c of x.columns) {
        options.push({
          label: many ? `${alias}.${c.name}` : c.name, type: "column", detail: kindWords[c.kind] ?? c.type, info: columnInfo(x, c, reads),
          boost: reads.has(c.name.toLowerCase()) ? 3 : c.large ? 0 : 1,
        });
      }
    }
    return { from: word?.from ?? ctx.pos, options, validFor: /^[\w.]*$/ };
  };
}

const highlight = HighlightStyle.define([
  { tag: tags.keyword, color: "var(--sql-keyword)", fontWeight: "500" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--sql-string)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--sql-number)" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "var(--mimir-faint)", fontStyle: "italic" },
  { tag: [tags.operator, tags.punctuation], color: "var(--mantine-color-dimmed)" },
  { tag: tags.typeName, color: "var(--sql-number)" },
]);

const look = EditorView.theme({
  "&": { backgroundColor: "transparent", color: "var(--mantine-color-text)", fontSize: "13px" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--mantine-font-family-monospace)", lineHeight: "1.75" },
  ".cm-content": { padding: "12px 0", caretColor: "var(--mantine-primary-color-filled)" },
  ".cm-gutters": { backgroundColor: "transparent", border: "none", color: "var(--mimir-faint)" },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 12px 0 14px", minWidth: "36px" },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--mantine-primary-color-filled) 6%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--mantine-color-text)" },
  ".cm-cursor": { borderLeftColor: "var(--mantine-primary-color-filled)", borderLeftWidth: "2px" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "color-mix(in srgb, var(--mantine-primary-color-filled) 22%, transparent) !important" },
  ".cm-placeholder": { color: "var(--mimir-faint)" },
  ".cm-tooltip": { border: "none", borderRadius: "14px", backgroundColor: "var(--mimir-surface)", boxShadow: "0 24px 64px rgba(21,32,28,.18), 0 2px 6px rgba(21,32,28,.06)", overflow: "hidden" },
  ".cm-tooltip-autocomplete > ul": { fontFamily: "var(--mantine-font-family-monospace)", fontSize: "12.5px", maxHeight: "18em", padding: "6px" },
  ".cm-tooltip-autocomplete > ul > li": { padding: "5px 8px !important", borderRadius: "8px", display: "flex", alignItems: "center", gap: "8px" },
  ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--mantine-primary-color-light)", color: "var(--mantine-color-text)" },
  ".cm-completionLabel": { flex: "1" },
  ".cm-completionMatchedText": { textDecoration: "none", fontWeight: "700", color: "var(--mantine-primary-color-filled)" },
  ".cm-completionDetail": { fontFamily: "var(--mantine-font-family)", fontStyle: "normal", fontSize: "11.5px", color: "var(--mimir-faint)", marginLeft: "12px" },
  ".cm-completionIcon": { width: "20px", height: "20px", borderRadius: "6px", display: "grid", placeItems: "center", padding: "0", opacity: "1", fontSize: "11px" },
  ".cm-completionIcon-column": { backgroundColor: "var(--mantine-primary-color-light)", color: "var(--mantine-primary-color-light-color)" },
  ".cm-completionIcon-column:after": { content: "'#'" },
  ".cm-completionIcon-table, .cm-completionIcon-join": { backgroundColor: "var(--mantine-color-blue-light)", color: "var(--mantine-color-blue-light-color)" },
  ".cm-completionIcon-table:after": { content: "'▦'" },
  ".cm-completionIcon-join:after": { content: "'⇄'" },
  ".cm-completionIcon-keyword, .cm-completionIcon-type": { backgroundColor: "var(--mimir-sunken)", color: "var(--mantine-color-dimmed)" },
  ".cm-completionIcon-keyword:after": { content: "'K'" },
  ".cm-completionInfo": { padding: "0", maxWidth: "280px" },
  ".cm-completionInfo.cm-completionInfo-right": { borderLeft: "1px solid var(--mimir-line)" },
  ".cm-tooltip-lint": { maxWidth: "380px", whiteSpace: "normal" },
  ".cm-diagnostic": { fontFamily: "var(--mantine-font-family)", padding: "10px 12px", borderLeft: "none" },
  ".cm-diagnostic-error": { borderLeft: "none" },
  ".cm-diagnosticAction": { backgroundColor: "var(--mantine-primary-color-filled)", color: "var(--mantine-primary-color-contrast)", borderRadius: "8px", padding: "4px 10px", fontWeight: "650", marginLeft: "0", marginTop: "8px", display: "inline-block" },
  ".cm-lintRange-error": { backgroundImage: "none", textDecoration: "underline wavy #E5484D", textDecorationThickness: "1.5px", textUnderlineOffset: "4px" },
});

// The box grows with the query from minHeight up to maxHeight, then
// scrolls. Dragging the grip under it sets a height of its own, and the
// button in its corner opens the same query on the whole screen.
export function SqlEditor({ value, onChange, tables, kind, names, placeholder, minHeight = 160, maxHeight = "min(70dvh, 760px)", onRun, label, autoFocus, fill, onView }: {
  value: string; onChange: (v: string) => void; tables: DbTable[];
  // kind is the connection's kind, for its SQL dialect.
  kind?: string;
  // names are the columns the models read; they come first in the list.
  names?: string[];
  placeholder?: string; minHeight?: number | string; maxHeight?: number | string;
  // onRun is Ctrl+Enter: try the query.
  onRun?: () => void;
  label: string; autoFocus?: boolean;
  // fill makes the editor take all the height it's given, as on the
  // whole screen.
  fill?: boolean;
  // onView hands over the editor, such as to type a table's name in at
  // the cursor.
  onView?: (v: EditorView) => void;
}) {
  const [height, setHeight] = useState<number>();
  const [full, setFull] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView>(null);
  const lang = useRef(new Compartment());
  const lint = useRef(new Compartment());
  const latest = useRef({ onChange, onRun });
  latest.current = { onChange, onRun };

  useEffect(() => {
    const state = EditorState.create({
      doc: value,
      extensions: [
        lineNumbers(), highlightActiveLine(), highlightActiveLineGutter(), history(), closeBrackets(),
        autocompletion({ icons: true, activateOnTyping: true, maxRenderedOptions: 40 }),
        Prec.highest(keymap.of([
          { key: "Tab", run: acceptCompletion },
          { key: "Mod-Enter", run: () => { latest.current.onRun?.(); return true; } },
          { key: "Ctrl-Space", run: startCompletion },
        ])),
        keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...historyKeymap, ...completionKeymap, indentWithTab]),
        syntaxHighlighting(highlight), look, placeholderExt(placeholder ?? ""),
        lang.current.of([]), lint.current.of([]),
        // data-autofocus lets a dialog that opens on the editor focus it.
        EditorView.contentAttributes.of(autoFocus ? { "aria-label": label, "data-autofocus": "true" } : { "aria-label": label }),
        EditorView.updateListener.of((u) => { if (u.docChanged) latest.current.onChange(u.state.doc.toString()); }),
      ],
    });
    const v = new EditorView({ state, parent: host.current! });
    view.current = v;
    onView?.(v);
    if (autoFocus) v.focus();
    return () => v.destroy();
    // The editor is made once; the effects below keep it current.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The language follows the connection: its dialect and its tables.
  useEffect(() => {
    const reads = new Set((names ?? []).map((n) => n.toLowerCase()));
    const dialect = dialectOf(kind);
    const s = sql({ dialect, schema: schemaOf(tables, reads), upperCaseKeywords: true });
    view.current?.dispatch({
      effects: [
        lang.current.reconfigure([s, s.language.data.of({ autocomplete: joinsFor(tables) }), s.language.data.of({ autocomplete: columnsFor(tables, reads) })]),
        lint.current.reconfigure(linter((v): Diagnostic[] => problemsOf(v.state.doc.toString(), tables).filter((p) => !(v.hasFocus && v.state.selection.main.head === p.to)).map((p) => ({
          from: p.from, to: p.to, severity: "error", message: p.message,
          actions: p.fix ? [{ name: t("Change to {fix}", { fix: p.fix }), apply: (ev, from, to) => ev.dispatch({ changes: { from, to, insert: p.fix! } }) }] : [],
        })), { delay: 400 })),
      ],
    });
  }, [tables, kind, names]);

  // Text set from outside, such as the builder's SQL, replaces the doc.
  useEffect(() => {
    const v = view.current;
    if (v && v.state.doc.toString() !== value) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: value } });
  }, [value]);

  // The grip: drag it, or use the arrow keys, for a taller or shorter
  // box. A double click goes back to growing with the query.
  const most = () => Math.round(window.innerHeight * 0.9);
  const drag = (e: PointerEvent<HTMLDivElement>) => {
    const from = e.clientY;
    const start = box.current!.getBoundingClientRect().height;
    const grip = e.currentTarget;
    grip.setPointerCapture(e.pointerId);
    const move = (m: globalThis.PointerEvent) => setHeight(Math.min(most(), Math.max(80, start + m.clientY - from)));
    const stop = () => { grip.removeEventListener("pointermove", move); grip.removeEventListener("pointerup", stop); grip.removeEventListener("pointercancel", stop); };
    grip.addEventListener("pointermove", move);
    grip.addEventListener("pointerup", stop);
    grip.addEventListener("pointercancel", stop);
    e.preventDefault();
  };
  const step = (e: KeyboardEvent<HTMLDivElement>) => {
    const by = e.key === "ArrowDown" ? 46 : e.key === "ArrowUp" ? -46 : 0;
    if (!by) return;
    e.preventDefault();
    const now = box.current!.getBoundingClientRect().height;
    setHeight(Math.min(most(), Math.max(80, now + by)));
  };
  const size = fill ? { height: "100%" } : height ? { height, minHeight: 0, maxHeight: "none" } : { minHeight, maxHeight };

  return (
    <>
      <div ref={box} className="sql-editor" style={size}>
        <div ref={host} className="sql-cm" />
        {!fill && (
          <Tooltip label={t("Full screen")} openDelay={300}>
            <ActionIcon className="sql-expand" variant="default" size="md" radius="md" aria-label={t("Full screen")} onClick={() => setFull(true)}>
              <IconMaximize size={15} />
            </ActionIcon>
          </Tooltip>
        )}
        {!fill && (
          <div className="sql-grip" role="separator" aria-orientation="horizontal" tabIndex={0} aria-label={t("Make the box taller or shorter")}
            title={t("Drag to make the box taller or shorter")} onPointerDown={drag} onKeyDown={step} onDoubleClick={() => setHeight(undefined)} />
        )}
      </div>
      {full && (
        <Modal opened onClose={() => setFull(false)} fullScreen closeOnEscape={false} padding={0}
          styles={{ header: { padding: "14px 20px 10px" }, body: { padding: "0 16px 16px", flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }, content: { display: "flex", flexDirection: "column" } }}
          title={
            <Group gap="md" wrap="wrap">
              <Text fw={700} ff="var(--font-display)">{label}</Text>
              <Group gap={10} wrap="nowrap" visibleFrom="sm">
                <Text size="xs" c="dimmed"><span className="kbd">Ctrl</span> <span className="kbd">Space</span> {t("suggestions")}</Text>
                {onRun && <Text size="xs" c="dimmed"><span className="kbd">Ctrl</span> <span className="kbd">Enter</span> {t("try it")}</Text>}
                <Text size="xs" c="dimmed"><span className="kbd">Esc</span> {t("back")}</Text>
              </Group>
            </Group>
          }>
          {/* Escape leaves the whole screen, unless the editor used it,
              such as to close its suggestions. */}
          <div className="flex min-h-0 flex-1 flex-col" onKeyDown={(e) => { if (e.key === "Escape" && !e.defaultPrevented) setFull(false); }}>
            <SqlEditor value={value} onChange={onChange} tables={tables} kind={kind} names={names} placeholder={placeholder} label={label} autoFocus fill
              onRun={onRun && (() => { setFull(false); onRun(); })} />
          </div>
        </Modal>
      )}
    </>
  );
}
