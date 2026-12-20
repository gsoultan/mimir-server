import { ActionIcon, Badge, CloseButton, Group, Popover, Select, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconColumns, IconMath, IconSparkles } from "@tabler/icons-react";
import { useRef, useState, type ReactNode } from "react";

import { t } from "../../i18n";
import { mathFuncs, mathWordsProblem, ref, type Column } from "./model";

// shownColumns is how many columns get a button; the rest are in the
// "More columns" picker.
const shownColumns = 8;

// MathInput is math built by clicking: columns, signs and functions go
// in where the cursor is, and a function wraps what is picked. Typing
// works too, for those who like it.
export function MathInput({ value, onChange, columns, label, placeholder, size = "sm", first }: {
  value: string; onChange: (v: string) => void; columns: Column[]; label?: string; placeholder?: string; size?: "xs" | "sm";
  // first is the first row's answer in the last try, to show it works.
  first?: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  // sel is the last cursor or picked text, kept while buttons are used.
  const sel = useRef<[number, number] | null>(null);
  const [open, setOpen] = useState(false);
  const keep = () => {
    const el = input.current;
    if (el && document.activeElement === el) sel.current = [el.selectionStart ?? value.length, el.selectionEnd ?? value.length];
  };
  const place = (next: string, pos: number) => {
    onChange(next);
    sel.current = [pos, pos];
    requestAnimationFrame(() => { input.current?.focus(); input.current?.setSelectionRange(pos, pos); });
  };
  // add puts text where the cursor is, in place of any picked text,
  // with spaces around it.
  const add = (piece: string) => {
    const [from, to] = sel.current ?? [value.length, value.length];
    const before = value.slice(0, from).trimEnd(), after = value.slice(to).trimStart();
    const opens = before.endsWith("(") || before === "";
    const head = (opens ? before : before + " ") + piece;
    place(head + (after ? (after.startsWith(")") || after.startsWith(",") ? "" : " ") + after : ""), head.length);
  };
  // call puts a function in: around the picked text, or empty with the
  // cursor inside, ready for a column.
  const call = (fn: string) => {
    const [from, to] = sel.current ?? [value.length, value.length];
    const name = fn.replace(/\(\)?$/, "");
    if (fn.endsWith("()")) return add(fn);
    if (to > from) {
      const next = value.slice(0, from) + `${name}(${value.slice(from, to).trim()})` + value.slice(to);
      return place(next, from + name.length + 2 + value.slice(from, to).trim().length);
    }
    const before = value.slice(0, from).trimEnd(), after = value.slice(from).trimStart();
    const opens = before.endsWith("(") || before === "";
    const head = (opens ? before : before + " ") + name + "(";
    place(head + ")" + (after ? " " + after : ""), head.length);
  };
  // Words, such as an answer's reasons, can't be in math. Answers
  // come first: they are what people most often work with.
  const numbers = columns.filter((c) => c.kind !== "words");
  const order = { answer: 0, step: 1, join: 2, list: 3 } as const;
  const sorted = [...numbers].sort((a, b) => order[a.from] - order[b.from]);
  // A picker for one or two more is more work than their buttons.
  const cut = sorted.length > shownColumns + 2 ? shownColumns : sorted.length;
  const shown = sorted.slice(0, cut), more = sorted.slice(cut);
  const words = mathWordsProblem(value, columns);
  // Ideas fill in the whole math for the usual asks.
  const ideas = numbers.filter((c) => c.kind === "chance").slice(0, 2)
    .map((c) => ({ label: t("{name} as a percent", { name: c.name }), math: `round(${ref(c.name)} * 100, 1)` }));
  const signs: [string, string, string][] = [["+", "+", t("plus")], ["−", "-", t("minus")], ["×", "*", t("times")], ["÷", "/", t("divided by")], ["(", "(", ""], [")", ")", ""], [",", ",", ""]];
  const common = ["round(", "max(", "min(", "mean(", "total(", "rank("];
  const funcs = mathFuncs();
  const chip = (key: string, text: string, color: string, onClick: () => void, tip?: string) => {
    const b = <Badge key={key} variant="light" color={color} className="cursor-pointer normal-case" component="button" type="button" onMouseDown={(e) => { keep(); e.preventDefault(); }} onClick={onClick}>{text}</Badge>;
    return tip ? <Tooltip key={key} label={tip} multiline w={240}>{b}</Tooltip> : b;
  };
  const row = (title: string, children: ReactNode) => (
    <Group gap={4} wrap="wrap" align="center">
      <Text size="xs" c="dimmed" w={70} className="shrink-0">{title}</Text>
      {children}
    </Group>
  );
  return (
    <Stack gap={6}>
      <TextInput ref={input} size={size} label={label} placeholder={placeholder ?? t("Click the columns and signs below, or type")} value={value}
        onChange={(e) => onChange(e.currentTarget.value)} onSelect={keep} onKeyUp={keep} onClick={keep}
        leftSection={<IconMath size={14} />} styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
        rightSection={value ? <CloseButton size="sm" aria-label={t("Clear the math")} onClick={() => place("", 0)} /> : null} />
      {ideas.length > 0 && !value.trim() && row(t("Ideas"), ideas.map((i) => (
        <Badge key={i.label} variant="light" color="teal" leftSection={<IconSparkles size={12} />} className="cursor-pointer normal-case" component="button" type="button"
          onMouseDown={(e) => e.preventDefault()} onClick={() => place(i.math, i.math.length)}>{i.label}</Badge>
      )))}
      {row(t("Columns"), <>
        {shown.map((c) => chip(c.name, c.name, c.from === "answer" ? "teal" : c.from === "step" ? "blue" : "gray", () => add(ref(c.name))))}
        {more.length > 0 && (
          <Select size="xs" w={190} searchable data={more.map((c) => c.name)} value={null} placeholder={t("{n} more columns…", { n: more.length })}
            leftSection={<IconColumns size={12} />} onDropdownOpen={keep} onChange={(v) => v && add(ref(v))} comboboxProps={{ withinPortal: true }} />
        )}
      </>)}
      {row(t("Signs"), signs.map(([show, put, tip]) => (
        <Tooltip key={show} label={tip} disabled={!tip}>
          <ActionIcon variant="outline" color="gray" size="sm" aria-label={tip || show} onMouseDown={(e) => { keep(); e.preventDefault(); }} onClick={() => add(put)}>{show}</ActionIcon>
        </Tooltip>
      )))}
      {row(t("Functions"), <>
        {funcs.filter((f) => common.includes(f.fn)).map((f) => chip(f.fn, f.label, "grape", () => call(f.fn), f.hint))}
        <Popover opened={open} onChange={setOpen} position="bottom-start" withinPortal>
          <Popover.Target>
            <Badge variant="outline" color="grape" className="cursor-pointer normal-case" component="button" type="button" onMouseDown={(e) => { keep(); e.preventDefault(); }} onClick={() => setOpen((o) => !o)}>{t("More…")}</Badge>
          </Popover.Target>
          <Popover.Dropdown maw={340}>
            <Group gap={4}>
              {funcs.filter((f) => !common.includes(f.fn)).map((f) => chip(f.fn, f.label, "grape", () => { call(f.fn); setOpen(false); }, f.hint))}
            </Group>
          </Popover.Dropdown>
        </Popover>
      </>)}
      <Text size="xs" c="dimmed">{t("Pick part of the math first and a function goes around it.")}</Text>
      {words && <Text size="xs" c="orange">{words}</Text>}
      {!words && first !== undefined && <Text size="xs" c="dimmed">{first === "" ? t("The first row tried came out empty.") : t("The first row tried came out as {value}.", { value: first })}</Text>}
    </Stack>
  );
}
