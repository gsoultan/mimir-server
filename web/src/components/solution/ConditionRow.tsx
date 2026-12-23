import { ActionIcon, Autocomplete, Badge, Group, NumberInput, Select, Slider, TagsInput, Text, TextInput, Tooltip } from "@mantine/core";
import { IconCalendar, IconColumns, IconHash, IconLetterCase, IconPercentage, IconToggleLeft, IconX } from "@tabler/icons-react";
import { useEffect } from "react";

import { t } from "../../i18n";
import { condProblem, defaultOp, emptyCond, months, opOf, opsFor, weekdays, type Column, type Cond, type Kind } from "./model";

// kindIcon marks what a column holds in the column pickers.
export function KindIcon({ kind, size = 14 }: { kind: Kind; size?: number }) {
  switch (kind) {
    case "number": return <IconHash size={size} />;
    case "chance": return <IconPercentage size={size} />;
    case "date": return <IconCalendar size={size} />;
    case "yesno": return <IconToggleLeft size={size} />;
    case "words": return <IconLetterCase size={size} />;
  }
  return <IconColumns size={size} />;
}

// columnData is columns for a Select, grouped by where they come from.
export function columnData(cols: Column[]) {
  const groups: [Column["from"], string][] = [["list", t("Your list")], ["join", t("From other lists")], ["answer", t("Answers")], ["step", t("Earlier steps")]];
  const seen = new Set<string>();
  return groups.map(([from, group]) => ({ group, items: cols.filter((c) => c.from === from && !seen.has(c.name) && !!seen.add(c.name)).map((c) => ({ value: c.name, label: c.name })) })).filter((g) => g.items.length);
}

// ConditionRow is one condition: a column, a comparison that fits what
// the column holds, and a value picked rather than typed where it can
// be: a list value, a slider for a chance, a date, or another column.
export function ConditionRow({ cond, columns, join, onChange, onRemove, listWide = true, showProblem }: {
  cond: Cond; columns: Column[]; join: string; listWide?: boolean; showProblem?: boolean;
  onChange: (c: Cond) => void; onRemove?: () => void;
}) {
  const col = columns.find((c) => c.name === cond.column);
  const kind: Kind = col?.kind ?? "";
  const ops = opsFor(kind, listWide);
  const op = opOf(cond.op);
  const pickColumn = (name: string | null) => {
    const k = columns.find((c) => c.name === name)?.kind ?? "";
    // Keep the comparison when it still fits; else the usual one.
    const keep = name && opsFor(k, listWide).some((o) => o.value === cond.op);
    onChange(keep ? { ...cond, column: name ?? "" } : { ...emptyCond(name ?? ""), op: name ? defaultOp(k) : "" });
  };
  const problem = showProblem && cond.column ? condProblem(cond, columns) : "";
  const others = columns.filter((c) => c.name !== cond.column && (c.kind === kind || !c.kind || !kind));
  return (
    <div>
      {/* The parts wrap onto more lines when the card is narrow, so no
          name or comparison is ever cut short. */}
      <div className="grid gap-x-2 gap-y-1 @lg:grid-cols-[44px_minmax(0,1fr)]">
        <Text size="sm" fw={600} className="@lg:pt-[7px] @lg:text-right">{join}</Text>
        <div className="flex flex-wrap items-center gap-2">
        <Select size="sm" className="min-w-[150px] flex-[1_1_150px]" placeholder={t("Pick a column")} searchable data={columnData(columns)} value={cond.column || null} onChange={pickColumn}
          leftSection={<KindIcon kind={kind} />} aria-label={t("Column")} nothingFoundMessage={t("Nothing matches.")} comboboxProps={{ width: "max-content" }} />
        <Select size="sm" className="min-w-[150px] flex-[1_1_150px]" placeholder={t("Compare")} disabled={!cond.column} allowDeselect={false} aria-label={t("Compare")} comboboxProps={{ width: "max-content" }}
          data={ops.map((o) => ({ value: o.value, label: o.sign ? `${o.label}  ${o.sign}` : o.label }))} value={cond.op || null}
          onChange={(v) => onChange({ ...cond, op: v ?? "", value: opOf(v ?? "")?.needs === op?.needs ? cond.value : "", value2: "", valueColumn: "" })} />
        <div className="min-w-[170px] flex-[2_1_170px]"><ValuePicker cond={cond} col={col} others={others} onChange={onChange} /></div>
        {onRemove ? (
          <Tooltip label={t("Remove this condition")}>
            <ActionIcon variant="subtle" color="gray" className="shrink-0" aria-label={t("Remove this condition")} onClick={onRemove}><IconX size={14} /></ActionIcon>
          </Tooltip>
        ) : null}
        </div>
      </div>
      {problem && <Text size="xs" c="orange" mt={4} className="@lg:ml-[52px]">{problem}</Text>}
    </div>
  );
}

// ValuePicker is the value side of a condition, shaped by the
// comparison and what the column holds.
function ValuePicker({ cond, col, others, onChange }: { cond: Cond; col?: Column; others: Column[]; onChange: (c: Cond) => void }) {
  const op = opOf(cond.op);
  if (!op || op.needs === "none") return <div />;
  const kind = col?.kind ?? "";
  const set = (value: string) => onChange({ ...cond, value });
  const otherData = others.map((c) => c.name);
  // Comparing with another column instead of a value.
  const canColumn = op.needs === "value" && otherData.length > 0;
  if (cond.valueColumn && canColumn) {
    return (
      <Group gap={4} wrap="nowrap">
        <Select size="sm" className="flex-1" data={otherData} value={cond.valueColumn} searchable allowDeselect={false} aria-label={t("Another column")}
          leftSection={<IconColumns size={14} />} onChange={(v) => onChange({ ...cond, valueColumn: v ?? "" })} />
        <Tooltip label={t("Type a value instead")}>
          <ActionIcon variant="subtle" color="gray" aria-label={t("Type a value instead")} onClick={() => onChange({ ...cond, valueColumn: "" })}><IconX size={14} /></ActionIcon>
        </Tooltip>
      </Group>
    );
  }
  const columnToggle = canColumn && (
    <Tooltip label={t("Compare with another column")}>
      <ActionIcon variant="subtle" color="gray" aria-label={t("Compare with another column")} onClick={() => onChange({ ...cond, value: "", valueColumn: otherData[0] ?? "" })}><IconColumns size={14} /></ActionIcon>
    </Tooltip>
  );
  switch (op.needs) {
    case "values":
      return (
        <TagsInput size="sm" placeholder={cond.value ? undefined : t("Pick or type values")} data={col?.values ?? []} value={splitValues(cond.value)}
          onChange={(vs) => set(vs.join(", "))} clearable acceptValueOnBlur aria-label={t("Values")} />
      );
    case "two":
      return (
        <Group gap={6} wrap="nowrap">
          <TextInput size="sm" className="flex-1" placeholder={kind === "chance" ? "20%" : t("from")} value={cond.value} onChange={(e) => set(e.currentTarget.value)} aria-label={t("From")} />
          <Text size="sm">{t("and")}</Text>
          <TextInput size="sm" className="flex-1" placeholder={kind === "chance" ? "80%" : t("to")} value={cond.value2} onChange={(e) => onChange({ ...cond, value2: e.currentTarget.value })} aria-label={t("To")} />
        </Group>
      );
    case "days":
      return (
        <Group gap={6} wrap="nowrap">
          <NumberInput size="sm" className="flex-1" min={0} max={36500} allowDecimal={false} placeholder="30" value={cond.value === "" ? "" : Number(cond.value)} onChange={(v) => set(v === "" ? "" : String(v))} aria-label={t("Days")} />
          <Text size="sm">{t("days")}</Text>
        </Group>
      );
    case "percent":
      return <PercentSlider value={cond.value} onChange={set} />;
    case "weekday":
      return <Select size="sm" data={weekdays()} value={cond.value || null} onChange={(v) => set(v ?? "")} allowDeselect={false} placeholder={t("Pick a day")} aria-label={t("Day")} />;
    case "month":
      return <Select size="sm" data={months()} value={cond.value || null} onChange={(v) => set(v ?? "")} allowDeselect={false} placeholder={t("Pick a month")} aria-label={t("Month")} />;
    case "group":
      return (
        <Select size="sm" clearable data={others.filter((c) => c.kind === "words" || !c.kind).map((c) => c.name)} value={cond.valueColumn || null}
          placeholder={t("Of the whole list")} onChange={(v) => onChange({ ...cond, valueColumn: v ?? "" })} aria-label={t("Average of")}
          description={undefined} leftSection={<IconColumns size={14} />} />
      );
  }
  // One value.
  if (kind === "chance" && ["over", "at_least", "under", "at_most"].includes(cond.op)) {
    return <Group gap={4} wrap="nowrap"><div className="flex-1"><PercentSlider value={cond.value} onChange={set} /></div>{columnToggle}</Group>;
  }
  if (kind === "date" || cond.op === "before" || cond.op === "after") {
    return (
      <Group gap={4} wrap="nowrap">
        <TextInput size="sm" type="date" className="flex-1" value={/^\d{4}-\d{2}-\d{2}$/.test(cond.value) ? cond.value : ""} onChange={(e) => set(e.currentTarget.value)} aria-label={t("Date")} />
        <Badge variant={cond.value === "today" ? "filled" : "light"} color="gray" className="cursor-pointer normal-case" component="button" type="button" onClick={() => set("today")}>{t("today")}</Badge>
        {columnToggle}
      </Group>
    );
  }
  if (kind === "words" || kind === "yesno" || (col?.values.length ?? 0) > 0) {
    return (
      <Group gap={4} wrap="nowrap">
        <Autocomplete size="sm" className="flex-1" data={col?.values ?? []} value={cond.value} onChange={set} placeholder={t("Pick or type a value")} aria-label={t("Value")} />
        {columnToggle}
      </Group>
    );
  }
  return (
    <Group gap={4} wrap="nowrap">
      <TextInput size="sm" className="flex-1" value={cond.value} onChange={(e) => set(e.currentTarget.value)} aria-label={t("Value")}
        placeholder={col?.max !== undefined ? t("e.g. {n}", { n: niceNumber(col.max / 2) }) : "1,000,000"} />
      {columnToggle}
    </Group>
  );
}

// PercentSlider picks a percent in steps of 5. With no value yet it
// starts at the 50% it shows, so what is shown is what is saved.
function PercentSlider({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const n = /%$/.test(value) ? parseFloat(value) : value === "" ? NaN : parseFloat(value) * (parseFloat(value) <= 1 ? 100 : 1);
  const v = Number.isFinite(n) ? Math.max(0, Math.min(100, n)) : 50;
  useEffect(() => {
    if (value === "") onChange("50%");
  }, [value, onChange]);
  return (
    <Group gap="xs" wrap="nowrap">
      <Slider className="flex-1" min={0} max={100} step={5} value={v} label={(x) => `${x}%`} onChange={(x) => onChange(`${x}%`)} aria-label={t("Percent")} />
      <Badge variant="light" color="gray" w={52}>{Number.isFinite(n) ? `${Math.round(v)}%` : "–"}</Badge>
    </Group>
  );
}

export const splitValues = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean);

// niceNumber rounds a number to two leading digits, to suggest a value.
export function niceNumber(n: number): string {
  if (!Number.isFinite(n) || n === 0) return "0";
  const p = Math.pow(10, Math.floor(Math.log10(Math.abs(n))) - 1);
  return (Math.round(n / p) * p).toLocaleString();
}
