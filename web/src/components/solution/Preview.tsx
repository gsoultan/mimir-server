import { ActionIcon, Alert, Badge, Button, Group, Loader, SegmentedControl, Select, Stack, Text, UnstyledButton } from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconArrowDownRight, IconArrowUpRight, IconChevronDown, IconChevronLeft, IconChevronRight, IconChevronUp, IconTag } from "@tabler/icons-react";
import { useMemo, useState } from "react";

import { locale, t } from "../../i18n";
import { label, longId, rowLook, shortId, type RowLook } from "../../lib/rowlook";
import type { Result } from "../ResultShape";
import { colWhy, colArrive, colAssigned, colDay, colGroup, colPerson, colRank, colStop, dayName, find, fmt, number, palette, parseNotes, PlanMap, type Notes } from "../SolutionResult";
import { Few, FullTable, Name, OpenRow, RowList, useSheet, Value, type Sheet } from "./RowList";

export type Rows = { columns: string[]; rows: string[][] };

// What the server adds to a result besides the steps' own columns.
const shapeColumns = [colRank, colWhy, colAssigned, colPerson, colDay, colStop, colGroup, colArrive, "Leave", "Km", "problem"];

// Preview is the right half of the builder: how the result comes out on
// the first rows, in its own shape, or the rows it was made from.
export function Preview({ hint, result: r, shaped, answered, notes, chances, added, pending, error, note, empty, onNames }: {
  hint: string;
  result: Result;
  // shaped is the result in its shape, on the last step; answered the rows
  // with their answers, or the list as it is before any question.
  shaped?: Rows; answered?: Rows; notes?: string;
  // chances are answers that are chances; added says which columns the
  // steps added.
  chances: string[]; added: (c: string) => boolean;
  pending: boolean; error?: string;
  // note is what the result still needs; empty what to do when there is
  // nothing to show at all.
  note?: string; empty: string;
  // onNames, when given, opens the setting that shows names for ids.
  onNames?: () => void;
}) {
  const [picked, setView] = useState("result");
  const shape = shaped ? r.shape : "table";
  const add = (c: string) => added(c) || shapeColumns.includes(c);
  const main = useSheet(shaped?.columns ?? none, shaped?.rows ?? none2, chances, add);
  const plain = useSheet(answered?.columns ?? none, answered?.rows ?? none2, chances, add);
  const parsed = useMemo(() => parseNotes(notes), [notes]);
  const mappable = shape === "plan" && r.route && find(main.columns, r.lat) >= 0 && find(main.columns, r.lon) >= 0 && find(main.columns, colArrive) >= 0;
  const views = shaped ? [
    { value: "result", label: shape === "plan" ? t("Days") : t("Result") },
    ...(mappable ? [{ value: "map", label: t("Map") }] : []),
    { value: "rows", label: t("Rows") },
  ] : [];
  const view = views.some((v) => v.value === picked) ? picked : shaped ? "result" : "rows";
  const sheet = view === "rows" ? plain : main;
  const lookOf = (s: Sheet) => rowLook(s.columns, { key: r.key, keyName: r.keyName, main: r.main, by: r.by, added: (c) => added(c) || (c === "problem" && s.rows.some((x) => x[s.columns.indexOf(c)])), words: (i) => !s.numeric.has(i) });
  const look = lookOf(sheet);
  const has = sheet.columns.length > 0;
  // Every column shows for the shapes that are lists of rows.
  const wide = has && (view === "rows" || ["table", "ranked", "alerts", "assign"].includes(shape));
  return (
    <section className="half half-preview" aria-label={t("Preview")}>
      <Group justify="space-between" wrap="nowrap" mb="sm" align="flex-start">
        <div className="min-w-0">
          <Group gap={8} wrap="nowrap"><Text fw={650} fz={17} lh={1.3} component="h2">{t("Preview")}</Text>{pending && <Loader size={14} aria-label={t("Trying it on 20 rows…")} />}</Group>
          <Text size="sm" c="dimmed" lh={1.35}>{hint}</Text>
        </div>
        <Group gap={8} wrap="nowrap">
          {views.length > 0 && !error && <SegmentedControl size="xs" aria-label={t("What to show")} value={view} onChange={setView} data={views} />}
          {wide && !error && <FullTable sheet={sheet} name={Math.max(0, look.title)} title={t("Preview")} />}
        </Group>
      </Group>
      {note && <div className="note mb-3"><IconAlertCircle size={18} className="shrink-0" color="var(--mantine-color-orange-light-color)" /><Text size="sm" lh={1.4}>{note}</Text></div>}
      {error ? <Alert color="red" variant="light" icon={<IconAlertCircle />}>{error}</Alert>
        : !has ? <Text size="sm" c="dimmed" py="xs">{pending ? t("Trying it on 20 rows…") : empty}</Text>
        : <>
          {onNames && view !== "map" && <NamesNote sheet={sheet} look={look} result={r} shape={view === "rows" ? "table" : shape} onNames={onNames} />}
          {view === "rows" || shape === "table" ? <Plain sheet={sheet} look={look} />
            : <Shaped shape={shape} sheet={main} look={look} r={r} notes={parsed} map={view === "map"} />}
        </>}
    </section>
  );
}
const none: string[] = [], none2: string[][] = [];

function Plain({ sheet, look }: { sheet: Sheet; look: RowLook }) {
  if (sheet.rows.length === 0) return <Text size="sm" c="dimmed" py="xs">{t("No rows are left. The steps leave all of the first 20 out.")}</Text>;
  return <RowList sheet={sheet} look={look} />;
}

// NamesNote offers to show names when all there is to read is long ids.
function NamesNote({ sheet, look, result: r, shape, onNames }: { sheet: Sheet; look: RowLook; result: Result; shape: string; onNames: () => void }) {
  const long = (i: number) => i >= 0 && sheet.rows.some((x) => longId(x[i] ?? ""));
  const bare = shape === "recommend" ? (!r.keyName && long(0)) || (!r.itemName && long(2)) : shape === "timeline" ? !r.keyName && long(0)
    : shape !== "summary" && shape !== "groups" && !r.keyName && long(look.title);
  if (!bare) return null;
  return (
    <Group gap="sm" wrap="nowrap" className="note my-3">
      <IconTag size={18} className="shrink-0" color="var(--mantine-color-orange-light-color)" />
      <Text size="sm" className="min-w-0 flex-1" lh={1.4}>{t("Only ids show here. Pick a column with names to show those instead.")}</Text>
      <Button size="xs" variant="default" className="shrink-0" onClick={onNames}>{t("Add names")}</Button>
    </Group>
  );
}

type ViewProps = { sheet: Sheet; look: RowLook; r: Result; notes: Notes };

function Shaped({ shape, map, ...p }: ViewProps & { shape: string; map: boolean }) {
  if (p.sheet.rows.length === 0 && shape !== "groups") {
    return <Text size="sm" c="dimmed" py="xs">{shape === "alerts" ? t("Nothing was flagged. No row matched a rule.") : shape === "recommend" ? t("No recommendations in this result.") : shape === "plan" || shape === "assign" ? t("No one was given any rows.") : t("No rows in this result.")}</Text>;
  }
  switch (shape) {
    case "ranked": return <Ranked {...p} />;
    case "summary": return <Summary {...p} />;
    case "alerts": return <Alerts {...p} />;
    case "assign": return <Assigned {...p} />;
    case "plan": return <Plan {...p} map={map} />;
    case "recommend": return <Recommend {...p} />;
    case "timeline": return <Timeline {...p} />;
    case "groups": return <Groups {...p} />;
  }
  return <Plain {...p} />;
}

// Pager goes through people, customers or groups one at a time.
function Pager({ title, hint, at, count, onAt }: { title: string; hint?: string; at: number; count: number; onAt: (i: number) => void }) {
  return (
    <div className="soft">
      <Group justify="space-between" wrap="nowrap" gap="sm">
        <div className="min-w-0"><Text fw={650} className="break-words">{shortId(title) || "–"}</Text>{hint && <Text size="xs" c="dimmed">{hint}</Text>}</div>
        {count > 1 && (
          <Group gap={6} wrap="nowrap">
            <ActionIcon variant="default" size={32} radius="md" aria-label={t("Previous")} disabled={at === 0} onClick={() => onAt(at - 1)}><IconChevronLeft size={16} /></ActionIcon>
            <Text size="xs" c="dimmed" className="whitespace-nowrap tabular-nums" aria-live="polite">{t("{n} of {m}", { n: at + 1, m: count })}</Text>
            <ActionIcon variant="default" size={32} radius="md" aria-label={t("Next")} disabled={at === count - 1} onClick={() => onAt(at + 1)}><IconChevronRight size={16} /></ActionIcon>
          </Group>
        )}
      </Group>
    </div>
  );
}

// usePager keeps a place in a list whose length can change.
function usePager(count: number) {
  const [at, setAt] = useState(0);
  return { at: Math.min(at, Math.max(0, count - 1)), setAt };
}

function HeadRow({ a, b, small }: { a: string; b?: string; small?: boolean }) {
  return (
    <Group justify="space-between" mt={small ? 0 : "lg"} mb={2} wrap="nowrap" gap="md">
      <Text size={small ? "xs" : "sm"} fw={small ? 400 : 650} c={small ? "dimmed" : undefined} className="min-w-0 break-words" component="h3">{a}</Text>
      {b && <Text size="xs" c="dimmed" ta="right" className="min-w-0 break-words">{b}</Text>}
    </Group>
  );
}

const Meter = ({ share, small, color }: { share: number; small?: boolean; color?: string }) => (
  <span className="meter" data-small={small || undefined} aria-hidden><i style={{ width: `${Math.max(1.5, Math.min(100, share * 100))}%`, background: color }} /></span>
);

const rowsWord = (n: number) => n === 1 ? t("1 row") : t("{n} rows", { n: n.toLocaleString(locale) });
const nameOf = (s: Sheet, look: RowLook) => look.sub >= 0 ? t("{a} and {b}", { a: label(s.columns[look.title] ?? ""), b: label(s.columns[look.sub]!).toLowerCase() }) : label(s.columns[look.title] ?? "");

function Ranked({ sheet, look, r }: ViewProps) {
  const { columns, rows } = sheet;
  const rank = find(columns, colRank), by = find(columns, r.by), g = r.groupBy ? find(columns, r.groupBy) : -1;
  // Ranked within each: one ranking at a time.
  const groups = useMemo(() => g < 0 ? [] : [...new Set(rows.map((x) => x[g] ?? ""))], [rows, g]);
  const { at, setAt } = usePager(groups.length);
  const list = g < 0 ? rows : rows.filter((x) => (x[g] ?? "") === groups[at]);
  const top = Math.max(0, ...list.map((x) => Math.abs(number(x[by]) ?? 0))) || 1;
  return (
    <>
      {groups.length > 0 && <div className="mb-3"><Pager title={groups[at] ?? ""} hint={rowsWord(list.length)} at={at} count={groups.length} onAt={setAt} /></div>}
      <HeadRow small a={nameOf(sheet, look)} b={label(columns[by] ?? "")} />
      <Few items={list}>
        {(row, i) => (
          <OpenRow key={i} sheet={sheet} row={row}>
            <span className="pick" data-bar>
              <span className="n" data-top={Number(row[rank]) <= 3 || undefined}>{row[rank]}</span>
              <span className="min-w-0"><Name title={row[look.title] ?? ""} sub={look.sub >= 0 && look.sub !== g ? row[look.sub] : undefined} /><Meter share={Math.abs(number(row[by]) ?? 0) / top} /></span>
              <span><Value sheet={sheet} i={by} row={row} strong /></span>
            </span>
          </OpenRow>
        )}
      </Few>
    </>
  );
}

function Summary({ sheet, r }: ViewProps) {
  const { columns, rows } = sheet;
  const sums = columns.map((_, i) => i).slice(1);
  const [pick, setPick] = useState("");
  const i = sums.find((x) => columns[x] === pick) ?? sums[0] ?? 0;
  const show = (v?: string) => { const n = number(v); return n === undefined ? v || "–" : fmt(n); };
  if (!r.groupBy) {
    return (
      <div className="two">
        {sums.map((x) => <div key={x} className="soft"><Text ff="var(--font-display)" fz={26} fw={700} lh={1.2} className="break-words">{show(rows[0]?.[x])}</Text><Text size="sm" c="dimmed" className="break-words">{columns[x]}</Text></div>)}
      </div>
    );
  }
  const top = Math.max(0, ...rows.map((x) => Math.abs(number(x[i]) ?? 0))) || 1;
  const names = sums.map((x) => columns[x]!);
  const count = names.indexOf("Rows") >= 0 ? sums[names.indexOf("Rows")]! : -1;
  return (
    <>
      {sums.length > 1 && (sums.length <= 3 && names.join("").length < 40
        ? <SegmentedControl fullWidth size="sm" mb="xs" aria-label={t("Number to show")} data={names} value={columns[i]} onChange={setPick} />
        : <Select size="sm" mb="xs" aria-label={t("Number to show")} allowDeselect={false} data={names} value={columns[i] ?? null} onChange={(v) => setPick(v ?? "")} />)}
      <Few items={rows}>
        {(row, j) => (
          <div key={j} className="bar-row">
            <Group justify="space-between" wrap="nowrap" align="baseline" gap="md">
              <Text size="sm" fw={600} className="min-w-0 break-words">{shortId(row[0] ?? "") || t("Empty")}</Text>
              <Text size="sm" fw={600} className="shrink-0 tabular-nums">{show(row[i])}</Text>
            </Group>
            <Meter share={Math.abs(number(row[i]) ?? 0) / top} />
            {count >= 0 && count !== i && <Text size="xs" c="dimmed" mt={5}>{rowsWord(number(row[count]) ?? 0)}</Text>}
          </div>
        )}
      </Few>
    </>
  );
}

function Alerts({ sheet, look, r }: ViewProps) {
  const { columns, rows } = sheet;
  const why = find(columns, colWhy);
  // The number beside each: what a rule looks at, else what they are
  // sorted by, else the answer.
  const n = [r.by, ...r.rules.map((x) => x.column), r.main].map((c) => find(columns, c)).find((i) => i >= 0 && i !== look.title && i !== look.sub) ?? -1;
  return (
    <>
      <div className="note mb-1"><IconAlertTriangle size={18} className="shrink-0" color="var(--mantine-color-orange-light-color)" />
        <Text size="sm" fw={600}>{rows.length === 1 ? t("1 row needs a look") : t("{n} rows need a look", { n: rows.length })}</Text></div>
      <Few items={rows}>
        {(row, j) => (
          <OpenRow key={j} sheet={sheet} row={row}>
            <span className="prow" style={{ "--c": "minmax(0,1.3fr) minmax(0,1fr)" } as React.CSSProperties}>
              <Name title={row[look.title] ?? ""} sub={look.sub >= 0 ? row[look.sub] : undefined} />
              <span className="flex flex-col items-end gap-1">
                {n >= 0 && <Value sheet={sheet} i={n} row={row} strong />}
                {(row[why] ?? "").split("; ").filter(Boolean).map((w) => <Badge key={w} color="orange" size="sm" className="max-w-full" styles={{ label: { whiteSpace: "normal", lineHeight: 1.25 }, root: { height: "auto", minHeight: 18, paddingBlock: 1 } }}>{w}</Badge>)}
              </span>
            </span>
          </OpenRow>
        )}
      </Few>
    </>
  );
}

// Left says which rows nobody took, and why, under a plan or a list of
// who took what.
function Left({ notes }: { notes: Notes }) {
  const lines = [
    (notes.left_out ?? 0) > 0 && (notes.left_out === 1 ? t("1 row went to no one: everyone who could take it was full.") : t("{n} rows went to no one: everyone who could take them was full.", { n: notes.left_out!.toLocaleString(locale) })),
    (notes.no_place ?? 0) > 0 && (notes.no_place === 1 ? t("1 row has no place on the map, so it isn't planned.") : t("{n} rows have no place on the map, so they aren't planned.", { n: notes.no_place!.toLocaleString(locale) })),
    ...(notes.warnings ?? []),
  ].filter((x): x is string => !!x);
  if (lines.length === 0) return null;
  return <div className="note mb-3"><IconAlertTriangle size={18} className="shrink-0 self-start" color="var(--mantine-color-orange-light-color)" /><Stack gap={4} className="min-w-0">{lines.map((l) => <Text key={l} size="sm" lh={1.4} className="break-words">{l}</Text>)}</Stack></div>;
}

function Assigned({ sheet, look, r, notes }: ViewProps) {
  const { columns, rows } = sheet;
  const who = find(columns, colAssigned);
  const people = notes.people?.map((p) => ({ name: p.name, rows: p.rows })) ?? [...new Set(rows.map((x) => x[who] ?? ""))].map((name) => ({ name, rows: rows.filter((x) => x[who] === name).length }));
  const { at, setAt } = usePager(people.length);
  const p = people[at];
  const most = Math.max(1, ...people.map((x) => x.rows));
  const list = rows.filter((x) => x[who] === p?.name);
  const n = [find(columns, r.by), find(columns, r.main), ...look.values].find((i) => i >= 0 && i !== look.title && i !== look.sub && i !== who) ?? -1;
  const match = r.people.find((x) => x.name.trim() === p?.name)?.match.trim();
  return (
    <>
      <Left notes={notes} />
      <Stack gap={10} mb="lg">
        <Few items={people} first={6}>
          {(x, i) => (
            <UnstyledButton key={x.name} className="share" onClick={() => setAt(i)} aria-label={t("Show the rows of {name}", { name: x.name })} aria-pressed={i === at}>
              <Text size="sm" fw={i === at ? 600 : 400} className="min-w-0 break-words">{shortId(x.name)}</Text><Meter share={x.rows / most} /><Text size="sm" fw={600} ta="right" className="tabular-nums">{x.rows}</Text>
            </UnstyledButton>
          )}
        </Few>
      </Stack>
      <Pager title={p?.name ?? ""} hint={match && r.matchColumn ? t("{rows}, {match}", { rows: rowsWord(p?.rows ?? 0), match }) : rowsWord(p?.rows ?? 0)} at={at} count={people.length} onAt={setAt} />
      <div className="h-4" />
      {list.length === 0 ? <Text size="sm" c="dimmed">{t("None of the rows shown here are theirs.")}</Text> : <>
        <HeadRow small a={nameOf(sheet, look)} b={n >= 0 ? label(columns[n]!) : undefined} />
        <Few items={list} first={6}>
          {(row, j) => (
            <OpenRow key={j} sheet={sheet} row={row}>
              <span className="prow" style={{ "--c": "minmax(0,1fr) minmax(0,auto)" } as React.CSSProperties}><Name title={row[look.title] ?? ""} sub={look.sub >= 0 ? row[look.sub] : undefined} />{n >= 0 && <span><Value sheet={sheet} i={n} row={row} strong /></span>}</span>
            </OpenRow>
          )}
        </Few>
      </>}
    </>
  );
}

function Plan({ sheet, look, r, notes, map }: ViewProps & { map: boolean }) {
  const { columns, rows } = sheet;
  const pc = find(columns, colPerson), dc = find(columns, colDay), sc = find(columns, colStop), ac = find(columns, colArrive);
  const people = useMemo(() => [...new Set(rows.map((x) => x[pc] ?? ""))], [rows, pc]);
  const { at, setAt } = usePager(people.length);
  const who = people[at];
  const mine = rows.filter((x) => x[pc] === who);
  const days = (notes.days ?? [...new Set(rows.map((x) => x[dc] ?? ""))]).filter((d) => mine.some((x) => x[dc] === d));
  const [picked, setDay] = useState("");
  const day = days.includes(picked) ? picked : days[0] ?? "";
  const stops = mine.filter((x) => x[dc] === day);
  const person = notes.people?.find((p) => p.name === who);
  const route = notes.routes?.find((x) => x.person === who && x.day === day);
  const n = [find(columns, r.by), find(columns, r.main), ...look.values].find((i) => i >= 0 && i !== look.title && i !== look.sub && ![pc, dc, sc, ac].includes(i)) ?? -1;
  // What to offer at each visit, when the plan offers products too.
  const reorder = r.fromList ? columns.lastIndexOf("Reorder") : -1, tryToo = r.fromList ? columns.lastIndexOf("Try too") : -1;
  const count = mine.length === 1 ? t("1 stop") : t("{n} stops", { n: mine.length });
  const latC = find(columns, r.lat), lonC = find(columns, r.lon);
  return (
    <>
      <Left notes={notes} />
      <Pager title={who ?? ""} hint={person?.km !== undefined ? t("{stops}, {km} km in all", { stops: count, km: fmt(person.km) }) : count} at={at} count={people.length} onAt={setAt} />
      {map ? (
        <div className="mt-4">
          <PlanMap days={days} start={person}
            stops={(d) => mine.filter((x) => x[dc] === d).map((x) => ({ lat: number(x[latC]) ?? 0, lon: number(x[lonC]) ?? 0, name: x[look.title] ?? "", arrive: x[ac] ?? "" }))} />
        </div>
      ) : <>
        {days.length > 1 && (
          <div className="dates" role="group" aria-label={t("Days")}>
            {days.slice(0, 14).map((d) => {
              const date = new Date(`${d}T00:00:00`);
              return (
                <button key={d} type="button" className="date" data-on={d === day || undefined} aria-pressed={d === day} aria-label={dayName(d)} onClick={() => setDay(d)}>
                  <Text size="xs" inherit>{date.toLocaleDateString(locale, { weekday: "short" })}</Text><Text fw={650} inherit>{date.getDate()}</Text>
                </button>
              );
            })}
          </div>
        )}
        <HeadRow a={new Date(`${day}T00:00:00`).toLocaleDateString(locale, { weekday: "long", day: "numeric", month: "long" })}
          b={route ? t("{km} km, back by {time}", { km: fmt(route.km), time: route.back }) : n >= 0 ? label(columns[n]!) : undefined} />
        {stops.map((row, j) => (
          <div key={j} className="stop" data-timed={ac >= 0 || undefined}>
            {ac >= 0 && <Text size="xs" c="dimmed" className="tabular-nums" pt={3}>{row[ac]}</Text>}
            <span className="stop-n">{row[sc]}</span>
            <div className="min-w-0">
              <Name title={row[look.title] ?? ""} sub={look.sub >= 0 ? row[look.sub] : undefined} />
              {reorder >= 0 && row[reorder] && <Text size="xs" mt={3} lineClamp={3} title={row[reorder]}>{t("Reorder: {items}", { items: row[reorder]! })}</Text>}
              {tryToo >= 0 && row[tryToo] && <Text size="xs" c="dimmed" mt={3} lineClamp={3} title={row[tryToo]}>{t("Try too: {items}", { items: row[tryToo]! })}</Text>}
            </div>
            <span className="text-right">{n >= 0 && <Value sheet={sheet} i={n} row={row} strong />}</span>
          </div>
        ))}
      </>}
    </>
  );
}

function Recommend({ sheet, r, notes }: ViewProps) {
  const { columns, rows } = sheet;
  const groups = useMemo(() => {
    const m = new Map<string, string[][]>();
    for (const row of rows) m.set(row[0] ?? "", [...(m.get(row[0] ?? "") ?? []), row]);
    return [...m.values()];
  }, [rows]);
  const { at, setAt } = usePager(groups.length);
  const items = groups[at] ?? [];
  const nameAt = find(columns, notes.key_name), itemAt = find(columns, notes.item_name);
  const first = items[0] ?? [];
  const title = (nameAt > 0 && first[nameAt]) || first[0] || "";
  const itemOf = (row: string[]) => (itemAt > 0 && row[itemAt]) || row[2] || "";
  const id = title !== first[0] ? shortId(first[0] ?? "") : "";
  if (!r.fromList) {
    return (
      <>
        <Pager title={title} hint={id || label(columns[0] ?? "")} at={at} count={groups.length} onAt={setAt} />
        <HeadRow a={t("Best picks")} b={label(columns[3] ?? "")} />
        <Few key={at} items={items}>
          {(row, i) => <div key={i} className="pick"><span className="n" data-top={i < 3 || undefined}>{row[1]}</span><Name title={itemOf(row)} /><span><Value sheet={sheet} i={3} row={row} strong /></span></div>}
        </Few>
      </>
    );
  }
  const usual = columns.indexOf("Usual amount an order"), of = columns.indexOf("Compared with"), within = columns.indexOf("Within km"), says = columns.indexOf("Says"), forAt = columns.indexOf("For");
  const re = forAt >= 0 ? items.filter((x) => x[forAt] === "reorder") : [], fresh = forAt >= 0 ? items.filter((x) => x[forAt] !== "reorder") : items;
  const one = fresh[0];
  const all = Number(one?.[of] ?? 0), km = one?.[within] ?? "";
  const compared = !one ? id : km ? (all === 1 ? t("1 similar one within {km} km", { km }) : t("{n} similar ones within {km} km", { n: all, km }))
    : r.nearKm ? (all === 1 ? t("Nobody similar that near, so compared with the 1 there is") : t("Nobody similar that near, so compared with all {n}", { n: all }))
    : all === 1 ? t("Compared with 1 similar one") : t("Compared with {n} similar ones", { n: all });
  return (
    <>
      <Pager title={title} hint={compared} at={at} count={groups.length} onAt={setAt} />
      {re.length > 0 && <>
        <HeadRow a={t("Reorder")} b={label(columns[forAt - 1] ?? "")} />
        <Few key={`r${at}`} items={re} first={5}>
          {(row, i) => <div key={i} className="pick"><span className="n">{row[1]}</span><Name title={itemOf(row)} /><span><Value sheet={sheet} i={forAt - 1} row={row} strong /></span></div>}
        </Few>
      </>}
      {fresh.length > 0 && <>
        <HeadRow a={forAt >= 0 ? t("Try too") : t("Best picks")} b={usual >= 0 ? t("Usual order") : undefined} />
        <Few key={`n${at}`} items={fresh} first={6}>
          {(row, i) => {
            const have = Number(row[3] ?? 0), out = Number(row[of] ?? 0);
            return (
              <div key={i} className="pick">
                <span className="n" data-top={i < 3 || undefined}>{row[1]}</span>
                <div className="min-w-0">
                  <Name title={itemOf(row)} />
                  {says >= 0 && row[says] ? <Text size="xs" c="dimmed" mt={2} className="break-words">{row[says]}</Text>
                    : <Group gap={8} wrap="nowrap" mt={3}><Meter small share={out ? have / out : 0} /><Text size="xs" c="dimmed" className="tabular-nums">{t("{n} of {all} have it", { n: have.toLocaleString(locale), all: out.toLocaleString(locale) })}</Text></Group>}
                </div>
                <span>{usual >= 0 && <Value sheet={sheet} i={usual} row={row} strong />}</span>
              </div>
            );
          }}
        </Few>
      </>}
    </>
  );
}

function Spark({ v }: { v: number[] }) {
  const a = Math.min(...v), span = Math.max(...v) - a || 1;
  const pt = v.map((y, i) => [4 + (v.length < 2 ? 41 : (i / (v.length - 1)) * 82), Math.max(...v) === a ? 16 : 26 - ((y - a) / span) * 20] as const);
  const end = pt.at(-1);
  return (
    <svg width={90} height={32} viewBox="0 0 90 32" aria-hidden className="shrink-0">
      <path d={"M" + pt.map((p) => p.map((x) => x.toFixed(1)).join(",")).join("L")} fill="none" stroke="var(--mantine-primary-color-filled)" strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" />
      {end && <circle cx={end[0]} cy={end[1]} r={3} fill="var(--mantine-primary-color-filled)" />}
    </svg>
  );
}

function Change({ v }: { v: number[] }) {
  const a = v[0], b = v.at(-1);
  if (a === undefined || b === undefined) return <Text size="xs" c="dimmed" ta="right">–</Text>;
  const c = a === 0 ? (b > 0 ? 100 : b < 0 ? -100 : 0) : Math.round(((b - a) / Math.abs(a)) * 100);
  if (Math.abs(c) < 5) return <Text size="xs" c="dimmed" ta="right" className="whitespace-nowrap">{t("Steady")}</Text>;
  const I = c > 0 ? IconArrowUpRight : IconArrowDownRight;
  return (
    <Group gap={2} wrap="nowrap" justify="flex-end">
      <I size={15} className="shrink-0" color={c > 0 ? "var(--mantine-primary-color-filled)" : "var(--mantine-color-red-6)"} aria-label={c > 0 ? t("Going up") : t("Going down")} />
      <Text size="xs" className="tabular-nums">{Math.abs(c) > 999 ? ">999%" : `${Math.abs(c)}%`}</Text>
    </Group>
  );
}

function Timeline({ sheet, r, notes }: ViewProps) {
  const { columns, rows } = sheet;
  const periods = notes.periods ?? columns.slice(1);
  const nameAt = find(columns, notes.key_name);
  const [open, setOpen] = useState(0);
  const n = periods.length;
  const over = r.every === "day" ? (n === 1 ? t("Change over 1 day") : t("Change over {n} days", { n })) : r.every === "month" ? (n === 1 ? t("Change over 1 month") : t("Change over {n} months", { n })) : n === 1 ? t("Change over 1 week") : t("Change over {n} weeks", { n });
  return (
    <>
      <HeadRow small a={label(columns[nameAt > 0 ? nameAt : 0] ?? "")} b={over} />
      <Few items={rows}>
        {(row, j) => {
          const cells = row.slice(1, n + 1), v = cells.map(number).filter((x): x is number => x !== undefined);
          const on = j === open, C = on ? IconChevronUp : IconChevronDown;
          return (
            <div key={j} className="serie">
              <button type="button" className="serie-top" aria-expanded={on} onClick={() => setOpen(on ? -1 : j)}>
                <Name title={(nameAt > 0 && row[nameAt]) || row[0] || ""} /><Spark v={v} /><Change v={v} /><C size={16} color="var(--mimir-faint)" />
              </button>
              {on && <div className="weeks">{cells.map((x, k) => <div key={k} className="min-w-0"><Text size="xs" c="dimmed">{new Date(`${periods[k]}T00:00:00`).toLocaleDateString(locale, { day: "numeric", month: "short" })}</Text><Text size="sm" fw={600} className="break-words tabular-nums">{sheet.text(k + 1, x) || "–"}</Text></div>)}</div>}
            </div>
          );
        }}
      </Few>
    </>
  );
}

function Groups({ sheet, look, notes }: ViewProps) {
  const gc = find(sheet.columns, colGroup);
  const groups = notes.groups ?? [];
  const [open, setOpen] = useState("");
  const color = (i: number) => `var(--mantine-color-${palette[i % palette.length]}-5)`;
  return (
    <>
      <div className="split" role="img" aria-label={groups.map((g) => t("{name}: {value}", { name: g.name, value: rowsWord(g.rows) })).join(", ")}>
        {groups.filter((g) => g.rows > 0).map((g) => <i key={g.name} style={{ flex: g.rows, background: color(groups.indexOf(g)) }} />)}
      </div>
      {groups.map((g, i) => {
        const list = sheet.rows.filter((x) => x[gc] === g.name), on = open === g.name;
        return (
          <div key={g.name} className="grp">
            <Group justify="space-between" wrap="nowrap" align="flex-start">
              <Group gap={10} wrap="nowrap" align="baseline" className="min-w-0">
                <span className="gdot" style={{ background: color(i) }} />
                <div className="min-w-0"><Text fw={650} lh={1.35} className="break-words">{g.name}</Text><Text size="sm" c="dimmed" className="break-words">{g.about.charAt(0).toUpperCase() + g.about.slice(1)}</Text></div>
              </Group>
              <Text size="sm" c="dimmed" className="whitespace-nowrap">{rowsWord(g.rows)}</Text>
            </Group>
            <div className="avg">
              {Object.entries(g.averages).map(([k, v]) => <div key={k} className="min-w-0"><Text size="xs" c="dimmed" className="break-words">{t("Average {name}", { name: k })}</Text><Text size="sm" fw={600} className="tabular-nums">{fmt(v)}</Text></div>)}
            </div>
            {list.length > 0 && <Button variant="subtle" size="compact-sm" mt={8} ml={12} aria-expanded={on} onClick={() => setOpen(on ? "" : g.name)}>{on ? t("Hide its rows") : t("Show its rows")}</Button>}
            {on && <div className="mt-1 pl-5"><RowList sheet={sheet} rows={list} look={look} /></div>}
          </div>
        );
      })}
    </>
  );
}
