import { ActionIcon, Badge, Button, Group, Select, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconCircleCheck, IconColumns, IconPlus, IconTrash } from "@tabler/icons-react";
import { useEffect } from "react";

import { t } from "../../i18n";
import { below } from "../ResultShape";
import type { SolutionJoin, SolutionList } from "../../api/gen/mimir/v1/solution_pb";
import { ListPart, listOf, listReady, listRows, newList, useListColumns } from "../ListSource";
import { Section } from "./Section";
import { newKey, type Column, type Join } from "./model";

export const newJoin = (list = ""): Join => ({ key: newKey(), list, column: "", listColumn: "", bring: [], several: "first", none: "empty", src: newList(list, "upload") });

// joinsOf reads saved joins; lists are the solution's saved lists.
export const joinsOf = (js: SolutionJoin[], lists: SolutionList[]): Join[] => js.map((j) => {
  const l = lists.find((x) => x.name === j.list);
  return { key: newKey(), list: j.list, column: j.column, listColumn: j.listColumn, bring: [...j.bring], several: j.several || "first", none: j.none || "empty", src: l ? listOf(l) : newList(j.list, "upload") };
});
// joinReady tells a join that can be saved: named, with rows and columns.
export const joinReady = (j: Join) => !!j.list.trim() && j.bring.length > 0 && listReady(j.src, []);
export const joinsFor = (js: Join[]) => js.filter(joinReady).map((j) => ({ list: j.list.trim(), column: j.column, listColumn: j.listColumn, bring: j.bring, several: j.several, none: j.none }));
// joinLists are the joins' lists, as the steps send them.
export const joinLists = (js: Join[]) => js.filter(joinReady).map((j) => ({ name: j.list.trim(), rows: listRows(j.src, []) }));

// Joins is "add columns from another list": each row gets columns of
// another list's rows that match it by a key, such as each customer's
// debt from a receivables list. Math, decisions and filters can then use
// them. The other list is read again every time the solution runs.
export function Joins({ joins, onChange, columns, canConnect, self, taken }: {
  joins: Join[]; onChange: (j: Join[]) => void;
  // columns are the list's own; taken the names other lists use already.
  columns: string[]; canConnect: boolean; self?: string; taken: string[];
}) {
  const set = (i: number, j: Join) => onChange(joins.map((x, k) => k === i ? j : x));
  const fresh = () => {
    let n = joins.length + 1, name = t("Lookup {n}", { n });
    const used = [...taken, ...joins.map((j) => j.list)];
    while (used.includes(name)) name = t("Lookup {n}", { n: ++n });
    return newJoin(name);
  };
  const brought = joins.filter(joinReady);
  const says = joins.length === 0 ? t("None added") : brought.length === 0 ? t("Pick a list and the columns to bring") : t("{columns} from {lists}", { columns: brought.flatMap((j) => j.bring).join(", "), lists: brought.map((j) => j.list).join(", ") });
  return (
    <Section icon={IconColumns} title={t("Columns from other lists")} tag={t("Optional")} need={joins.some((j) => !joinReady(j) && (j.bring.length > 0 || listReady(j.src, [])))} says={says}>
      <Stack gap="sm">
        <Text size="sm" c="dimmed">{t("Bring in targets, debts or anything kept in another list. Its columns join each row, and math, decisions and filters can use them.")}</Text>
        {joins.map((j, i) => (
          <JoinCard key={j.key} join={j} columns={columns} canConnect={canConnect} self={self}
            clash={[...taken, ...joins.filter((_, k) => k !== i).map((x) => x.list)].some((n) => n.trim().toLowerCase() === j.list.trim().toLowerCase())}
            onChange={(x) => set(i, x)} onRemove={() => onChange(joins.filter((_, k) => k !== i))} />
        ))}
        <Group><Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => onChange([...joins, fresh()])}>{joins.length ? t("Add another list") : t("Add a list")}</Button></Group>
      </Stack>
    </Section>
  );
}

// several are what to take when more than one row matches.
const severals = () => [
  { value: "first", label: t("Take the first") },
  { value: "sum", label: t("Add them up") },
  { value: "avg", label: t("Average") },
  { value: "count", label: t("Count them") },
  { value: "min", label: t("Smallest") },
  { value: "max", label: t("Largest") },
];

function JoinCard({ join, columns, canConnect, self, clash, onChange, onRemove }: {
  join: Join; columns: string[]; canConnect: boolean; self?: string; clash: boolean; onChange: (j: Join) => void; onRemove: () => void;
}) {
  const info = useListColumns(join.src, []);
  const theirs = info.columns;
  // A key with the same name in both is the likely match.
  const same = theirs.find((c) => columns.some((m) => m.toLowerCase() === c.toLowerCase()));
  const key = theirs.join(",");
  useEffect(() => {
    if (join.column || join.listColumn || !same) return;
    onChange({ ...join, listColumn: same, column: columns.find((m) => m.toLowerCase() === same.toLowerCase()) ?? "" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  const { column, listColumn } = join;
  const set = (p: Partial<Join>) => onChange({ ...join, ...p });
  const toggle = (c: string) => set({ bring: join.bring.includes(c) ? join.bring.filter((x) => x !== c) : [...join.bring, c] });
  const sentence = !column || !listColumn
    ? t("Without a match, every row gets the whole list worked out once, such as its total.")
    : t("Matched by {mine} = {theirs}. When none match, {none}.", { mine: column, theirs: listColumn, none: join.none === "drop" ? t("the row is left out") : t("the columns stay empty") });
  return (
    <div className="soft">
      <Stack gap="sm">
        <Group justify="space-between" wrap="nowrap" align="flex-start">
          <TextInput {...below} className="flex-1" label={t("Name")} description={t("What this list is called in the steps, such as Receivables.")} maxLength={60}
            value={join.list} onChange={(e) => onChange({ ...join, list: e.currentTarget.value, src: { ...join.src, name: e.currentTarget.value } })}
            error={clash ? t("Another list has this name.") : undefined} />
          <Tooltip label={t("Remove this")}><ActionIcon variant="subtle" color="gray" mt={26} aria-label={t("Remove this")} onClick={onRemove}><IconTrash size={16} /></ActionIcon></Tooltip>
        </Group>
        <ListPart info={info} value={join.src} onChange={(src) => onChange({ ...join, src })} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={self}
          hint={t("A .csv or .xlsx file with a header row.")} />
        {theirs.length > 0 && (
          <>
            <div className="two">
              <Select label={t("Match this list's")} data={columns} value={column || null} onChange={(v) => set({ column: v ?? "" })} searchable clearable leftSection={<IconColumns size={14} />} placeholder={t("Pick a column")} />
              <Select label={t("That list's")} data={theirs} value={listColumn || null} onChange={(v) => set({ listColumn: v ?? "" })} searchable clearable leftSection={<IconColumns size={14} />} placeholder={t("Pick a column")} />
            </div>
            <div>
              <Text size="sm" fw={500} mb={4}>{t("Columns to bring in")}</Text>
              <Group gap={6}>
                {theirs.filter((c) => c !== listColumn).map((c) => {
                  const on = join.bring.includes(c);
                  return (
                    <Badge key={c} variant={on ? "filled" : "light"} color={on ? "teal" : "gray"} className="max-w-full cursor-pointer normal-case" component="button" type="button"
                      leftSection={on ? <IconCircleCheck size={12} /> : <IconPlus size={12} />} onClick={() => toggle(c)}>{c}</Badge>
                  );
                })}
              </Group>
              {join.bring.some((b) => columns.includes(b)) && (
                <Text size="xs" c="dimmed" mt={4}>{t("A column your list already has comes in with _2 after its name.")}</Text>
              )}
            </div>
            <div className="two">
              <Select label={t("When several rows match")} data={severals()} value={join.several} onChange={(v) => set({ several: v ?? "first" })} allowDeselect={false} />
              <Select label={t("When none match")} data={[{ value: "empty", label: t("Leave them empty") }, { value: "drop", label: t("Leave the row out") }]} value={join.none} onChange={(v) => set({ none: v ?? "empty" })} allowDeselect={false} disabled={!column} />
            </div>
            <Text size="xs" c="dimmed">{sentence}</Text>
          </>
        )}
      </Stack>
    </div>
  );
}

// joinColumns are the columns joins add, named as the server names
// them: a name taken already gets _2, _3 and so on.
export function joinColumns(joins: Join[], taken: string[]): Column[] {
  const known = [...taken];
  const out: Column[] = [];
  for (const j of joins) {
    if (!j.list.trim()) continue;
    for (const b of j.bring) {
      let name = b;
      for (let i = 2; known.includes(name); i++) name = `${b}_${i}`;
      known.push(name);
      out.push({ name, kind: j.several === "first" ? "" : "number", values: [], from: "join" });
    }
  }
  return out;
}
