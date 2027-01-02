import { ActionIcon, Badge, Button, Checkbox, Group, Menu, Modal, Text, Tooltip } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconArrowsMaximize, IconChevronDown, IconChevronUp, IconColumns } from "@tabler/icons-react";
import { useMemo, useState, type ReactNode } from "react";

import { t } from "../../i18n";
import { label, longId, shortId } from "../../lib/rowlook";
import { chanceColumns, number, shown } from "../SolutionResult";

// Sheet is some rows ready to show: what each column holds and how its
// cells read.
export type Sheet = {
  columns: string[]; rows: string[][];
  numeric: Set<number>;
  // tags are the columns of a few short words, such as a decision's
  // answers, with a colour for each word.
  tags: Map<number, Map<string, string>>;
  text: (i: number, v: string | undefined) => string;
};

const tagColors = ["teal", "violet", "orange", "indigo", "pink", "cyan"];
const place = /(^|[ _])(lat|lon|lng|long|latitude|longitude)$/i;

// useSheet reads what columns hold. chances names more columns that hold
// chances, besides those whose name says so; added says which columns the
// steps added, the only ones shown as tags.
export function useSheet(columns: string[], rows: string[][], chances: string[], added: (c: string) => boolean): Sheet {
  const names = chances.join("\u0000");
  return useMemo(() => {
    const numeric = new Set(columns.map((_, i) => i).filter((i) => rows.some((r) => r[i]) && rows.every((r) => !r[i] || number(r[i]) !== undefined)));
    const pct = chanceColumns(columns, rows);
    columns.forEach((c, i) => {
      if (names.split("\u0000").includes(c) && numeric.has(i) && rows.every((r) => { const n = number(r[i]); return n === undefined || (n >= 0 && n <= 1); })) pct.add(i);
    });
    const tags = new Map<number, Map<string, string>>();
    columns.forEach((c, i) => {
      if (numeric.has(i) || !added(c)) return;
      const words = [...new Set(rows.map((r) => r[i] ?? "").filter(Boolean))];
      if (words.length === 0 || words.length > 6 || words.some((w) => w.length > 24)) return;
      let k = 0;
      tags.set(i, new Map(words.map((w) => [w, /^(no|not|none|never|false|tidak|bukan|jangan)\b/i.test(w) ? "gray" : tagColors[k++ % tagColors.length]!])));
    });
    const text = (i: number, v: string | undefined) => {
      const raw = v ?? "";
      if (longId(raw)) return shortId(raw);
      if (place.test(columns[i] ?? "")) { const n = Number(raw); return raw && Number.isFinite(n) ? String(Math.round(n * 1e4) / 1e4) : raw; }
      return shown(columns[i], raw, pct.has(i));
    };
    return { columns, rows, numeric, tags, text };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [columns, rows, names]);
}

// Value is one cell: a tag, a number with its separators, or words.
export function Value({ sheet, i, row, strong }: { sheet: Sheet; i: number; row: string[]; strong?: boolean }) {
  const v = row[i] ?? "";
  const color = sheet.tags.get(i)?.get(v);
  if (color) return <Badge color={color} className="max-w-full" styles={{ label: { whiteSpace: "normal", lineHeight: 1.25 }, root: { height: "auto", minHeight: 20, paddingBlock: 1 } }}>{v}</Badge>;
  if (!v) return <Text size="sm" c="dimmed" component="span">–</Text>;
  return <Text size="sm" fw={strong ? 600 : 400} component="span" className="tabular-nums" lineClamp={sheet.numeric.has(i) ? undefined : 2}>{sheet.text(i, v)}</Text>;
}

// Name is a row's name, with what else it is about under it.
export function Name({ title, sub }: { title: string; sub?: string }) {
  return (
    <span className="block min-w-0">
      <Text size="sm" fw={600} className="block break-words" lh={1.35} component="span">{shortId(title) || "–"}</Text>
      {sub && <Text size="xs" c="dimmed" className="block break-words" component="span">{shortId(sub)}</Text>}
    </span>
  );
}

// OpenRow is a row that opens to show every column it has.
export function OpenRow({ sheet, row, children }: { sheet: Sheet; row: string[]; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const Chevron = open ? IconChevronUp : IconChevronDown;
  return (
    <div className="ro">
      <button type="button" className="ro-b" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="ro-in">{children}</span>
        <Chevron size={16} className="shrink-0" color="var(--mimir-faint)" />
      </button>
      {open && (
        <dl className="ro-all">
          {/* A whole id shows here, where there is room to copy it; what
              is long takes a line of its own, last. */}
          {sheet.columns.map((c, i) => ({ c, i, long: longId(row[i] ?? "") || (row[i]?.length ?? 0) > 60 })).sort((a, b) => Number(a.long) - Number(b.long)).map(({ c, i, long }) => (
            <div key={i} className={long ? "long" : undefined}><dt>{label(c)}</dt><dd>{longId(row[i] ?? "") ? row[i] : sheet.text(i, row[i]) || "–"}</dd></div>
          ))}
        </dl>
      )}
    </div>
  );
}

// Few shows the first of some items, and the rest when asked.
export function Few<T>({ items, first = 8, children }: { items: T[]; first?: number; children: (item: T, i: number) => ReactNode }) {
  const [all, setAll] = useState(false);
  // One or two more aren't worth a button.
  const cut = items.length > first + 1;
  return (
    <>
      {(cut && !all ? items.slice(0, first) : items).map(children)}
      {cut && <Button variant="subtle" size="sm" mt="xs" fullWidth onClick={() => setAll(!all)}>{all ? t("Show fewer") : t("Show {n} more", { n: items.length - first })}</Button>}
    </>
  );
}

// RowList is rows as a name and up to three values, each opening to all
// its columns. A narrow list leaves the first of three out.
export function RowList({ sheet, rows, look }: { sheet: Sheet; rows?: string[][]; look: { title: number; sub: number; values: number[] } }) {
  const vals = look.values.slice(-3);
  const cls = (k: number) => [vals.length === 3 && k === 0 ? "extra" : "", k === vals.length - 1 ? "last" : ""].join(" ").trim() || undefined;
  const head = look.sub >= 0 ? t("{a} and {b}", { a: label(sheet.columns[look.title] ?? ""), b: label(sheet.columns[look.sub]!).toLowerCase() }) : label(sheet.columns[look.title] ?? "");
  return (
    <div className="lots" data-n={vals.length}>
      <div className="prow phead">
        <Text size="xs" c="dimmed" lh={1.35} className="break-words">{head}</Text>
        {vals.map((i, k) => <Text key={i} size="xs" c="dimmed" lh={1.35} className={cls(k)}>{label(sheet.columns[i]!)}</Text>)}
      </div>
      <Few items={rows ?? sheet.rows}>
        {(row, j) => (
          <OpenRow key={j} sheet={sheet} row={row}>
            <span className="prow">
              <Name title={row[look.title] ?? ""} sub={look.sub >= 0 ? row[look.sub] : undefined} />
              {vals.map((i, k) => <span key={i} className={cls(k)}><Value sheet={sheet} i={i} row={row} strong={k === vals.length - 1} /></span>)}
            </span>
          </OpenRow>
        )}
      </Few>
    </div>
  );
}

// FullTable opens every column of the rows in a window of their own.
export function FullTable({ sheet, title, name = 0 }: { sheet: Sheet; title: string; name?: number }) {
  const [open, setOpen] = useState(false);
  const [off, setOff] = useState<string[]>([]);
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const order = [name, ...sheet.columns.map((_, i) => i).filter((i) => i !== name)];
  const rest = order.slice(1).filter((i) => !off.includes(sheet.columns[i]!));
  return (
    <>
      <Tooltip label={t("See every column")}>
        <ActionIcon variant="default" size={34} radius="md" aria-label={t("See every column")} onClick={() => setOpen(true)}><IconArrowsMaximize size={16} /></ActionIcon>
      </Tooltip>
      <Modal opened={open} onClose={() => setOpen(false)} fullScreen={!!phone} size="min(1360px, 94vw)" padding={phone ? "md" : "lg"}
        styles={{ content: { background: "var(--mimir-surface)" }, header: { background: "var(--mimir-surface)" } }}
        title={<>
          <Text fw={650} fz={17} lh={1.3} component="span" className="block">{title}</Text>
          <Text size="sm" c="dimmed" component="span" className="block">{sheet.rows.length === 1
            ? t("{n} of {m} columns, 1 row", { n: rest.length + 1, m: sheet.columns.length })
            : t("{n} of {m} columns, {rows} rows", { n: rest.length + 1, m: sheet.columns.length, rows: sheet.rows.length })}</Text>
        </>}>
        <Group justify="flex-end" mb="sm">
          <Menu closeOnItemClick={false} position="bottom-end" width={260}>
            <Menu.Target><Button variant="default" size="xs" leftSection={<IconColumns size={15} />}>{t("Columns")}</Button></Menu.Target>
            <Menu.Dropdown mah={340} style={{ overflowY: "auto" }}>
              {order.slice(1).map((i) => {
                const c = sheet.columns[i]!, on = !off.includes(c);
                return (
                  <Menu.Item key={i} role="menuitemcheckbox" aria-checked={on} onClick={() => setOff((o) => on ? [...o, c] : o.filter((x) => x !== c))}
                    leftSection={<Checkbox.Indicator size="xs" checked={on} aria-hidden />}><span className="break-words">{c}</span></Menu.Item>
                );
              })}
            </Menu.Dropdown>
          </Menu>
        </Group>
        <div className="wide" tabIndex={0} role="region" aria-label={t("Every column")}>
          <table>
            <thead><tr>
              <th><span>{sheet.columns[name]}</span></th>
              {rest.map((i) => <th key={i} data-num={sheet.numeric.has(i) || undefined}><span>{sheet.columns[i]}</span></th>)}
            </tr></thead>
            <tbody>
              {sheet.rows.map((row, j) => (
                <tr key={j}>
                  <th scope="row">{sheet.text(name, row[name]) || "–"}</th>
                  {rest.map((i) => <td key={i} data-num={sheet.numeric.has(i) || undefined}>{sheet.tags.get(i)?.has(row[i] ?? "") ? <Value sheet={sheet} i={i} row={row} /> : <span className="cut" title={row[i]}>{sheet.text(i, row[i])}</span>}</td>)}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Modal>
    </>
  );
}
