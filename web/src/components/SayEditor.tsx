import { ActionIcon, Button, Group, Menu, NumberInput, Select, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconPlus, IconSparkles, IconX } from "@tabler/icons-react";
import { useRef } from "react";

import { t } from "../i18n";

// SayLine is one line of wording for a recommendation from similar ones:
// when what is op value, say text, with the values put in.
export type SayLine = { what: string; op: string; value: number; text: string };

// SayValues are what a line can put in its sentence.
export type SayValues = { item: string; have: number; of: number; usual: string; km: string };

// sayFor is the wording of one recommendation, as the server works it
// out: the first line that holds, with its values put in; "" when none.
export function sayFor(lines: SayLine[], v: SayValues): string {
  const share = v.of > 0 ? (v.have * 100) / v.of : 0;
  for (const l of lines) {
    if (!l.text.trim()) continue;
    if (l.what === "share" || l.what === "have" || l.what === "usual") {
      if (l.what === "usual" && v.usual === "") continue;
      const x = l.what === "share" ? share : l.what === "have" ? v.have : Number(v.usual);
      if ((l.op === "at_least" && x < l.value) || (l.op === "under" && x >= l.value)) continue;
    }
    return l.text
      .replaceAll("{item}", v.item).replaceAll("{have}", String(v.have)).replaceAll("{of}", String(v.of))
      .replaceAll("{share}", `${Math.round(share)}%`).replaceAll("{usual}", v.usual).replaceAll("{km}", v.km);
  }
  return "";
}

// Ready-made lines, in the language people want their cards in. They are
// the person's own words once picked, so they stay as written here.
const suggestions: { lang: string; withUsual: SayLine[]; plain: SayLine[] }[] = [
  {
    lang: "English",
    withUsual: [
      { what: "share", op: "at_least", value: 80, text: "Most stores like yours nearby buy {item}: {have} of {of}, usually {usual} an order." },
      { what: "share", op: "at_least", value: 50, text: "{have} of {of} stores like yours nearby buy {item}, usually {usual} an order." },
      { what: "always", op: "", value: 0, text: "Some stores like yours nearby buy {item} ({have} of {of})." },
    ],
    plain: [
      { what: "share", op: "at_least", value: 80, text: "Most stores like yours nearby buy {item}: {have} of {of}." },
      { what: "share", op: "at_least", value: 50, text: "{have} of {of} stores like yours nearby buy {item}." },
      { what: "always", op: "", value: 0, text: "Some stores like yours nearby buy {item} ({have} of {of})." },
    ],
  },
  {
    lang: "Bahasa Indonesia",
    withUsual: [
      { what: "share", op: "at_least", value: 80, text: "Hampir semua toko serupa di sekitar Anda membeli {item}: {have} dari {of}, biasanya {usual} per pesanan." },
      { what: "share", op: "at_least", value: 50, text: "{have} dari {of} toko serupa di sekitar Anda membeli {item}, biasanya {usual} per pesanan." },
      { what: "always", op: "", value: 0, text: "Beberapa toko serupa di sekitar Anda membeli {item} ({have} dari {of})." },
    ],
    plain: [
      { what: "share", op: "at_least", value: 80, text: "Hampir semua toko serupa di sekitar Anda membeli {item}: {have} dari {of}." },
      { what: "share", op: "at_least", value: 50, text: "{have} dari {of} toko serupa di sekitar Anda membeli {item}." },
      { what: "always", op: "", value: 0, text: "Beberapa toko serupa di sekitar Anda membeli {item} ({have} dari {of})." },
    ],
  },
];

type Props = { lines: SayLine[]; onChange: (l: SayLine[]) => void; withUsual: boolean; km: string };

// SayEditor sets how each recommendation reads: lines of "when this, say
// that", picked rather than typed, with the values one click away.
export function SayEditor({ lines, onChange, withUsual, km }: Props) {
  const inputs = useRef<(HTMLInputElement | null)[]>([]);
  const whats = [
    { value: "always", label: t("Always") },
    { value: "share", label: t("Share of them that have it (%)") },
    { value: "have", label: t("How many of them have it") },
    ...(withUsual ? [{ value: "usual", label: t("Usual amount an order") }] : []),
  ];
  const ops = [{ value: "at_least", label: t("is at least") }, { value: "under", label: t("is under") }];
  const values = [
    { tag: "{item}", label: t("Product") },
    { tag: "{have}", label: t("How many have it") },
    { tag: "{of}", label: t("Out of") },
    { tag: "{share}", label: t("Share") },
    ...(withUsual ? [{ tag: "{usual}", label: t("Usual amount") }] : []),
    ...(km ? [{ tag: "{km}", label: t("Km") }] : []),
  ];
  const set = (i: number, p: Partial<SayLine>) => onChange(lines.map((l, j) => (j === i ? { ...l, ...p } : l)));
  // put adds a value where the cursor is, or at the end.
  const put = (i: number, tag: string) => {
    const el = inputs.current[i];
    const text = lines[i]!.text;
    const at = el?.selectionStart ?? text.length;
    const end = el?.selectionEnd ?? at;
    set(i, { text: text.slice(0, at) + tag + text.slice(end) });
    requestAnimationFrame(() => { el?.focus(); el?.setSelectionRange(at + tag.length, at + tag.length); });
  };
  const example: SayValues = { item: t("Cheese"), have: 8, of: 10, usual: withUsual ? "5" : "", km: km || "5" };
  const shown = sayFor(lines, example);
  return (
    <Stack gap="sm">
      {lines.map((l, i) => (
        <div key={i} className="soft">
          <Group justify="space-between" wrap="nowrap" mb={4}>
            <Text size="sm" fw={600}>{i === 0 ? t("When") : t("Else when")}</Text>
            <Tooltip label={t("Remove this line")}>
              <ActionIcon variant="subtle" color="gray" aria-label={t("Remove this line")} onClick={() => onChange(lines.filter((_, j) => j !== i))}><IconX size={15} /></ActionIcon>
            </Tooltip>
          </Group>
          <Group gap="xs" wrap="wrap">
            <Select aria-label={t("When")} data={whats} value={l.what || "always"} className="min-w-[180px] flex-[2]" allowDeselect={false}
              onChange={(x) => set(i, { what: x ?? "always", op: x === "always" ? "" : l.op || "at_least", value: x === "share" && !l.value ? 80 : l.value })} />
            {l.what !== "always" && l.what !== "" && <>
              <Select aria-label={t("Compared how")} data={ops} value={l.op || "at_least"} className="min-w-[110px] flex-1" allowDeselect={false} onChange={(x) => set(i, { op: x ?? "at_least" })} />
              <NumberInput aria-label={t("Value")} value={l.value} min={0} max={l.what === "share" ? 100 : undefined} suffix={l.what === "share" ? "%" : undefined} className="min-w-[80px] flex-1"
                onChange={(v) => set(i, { value: typeof v === "number" ? v : 0 })} />
            </>}
          </Group>
          <TextInput mt="xs" label={t("Say")} value={l.text} ref={(el) => { inputs.current[i] = el; }}
            placeholder={t("Write it in any language, such as: {have} of {of} stores near you buy {item}.")}
            onChange={(e) => set(i, { text: e.currentTarget.value })} />
          <Group gap={6} mt={6}>
            <Text size="xs" c="dimmed">{t("Add a value:")}</Text>
            {values.map((v) => (
              <Button key={v.tag} size="compact-xs" variant="light" radius="xl" onClick={() => put(i, v.tag)}>{v.label}</Button>
            ))}
          </Group>
        </div>
      ))}
      <Group gap="xs">
        <Button size="xs" variant="light" leftSection={<IconPlus size={14} />} onClick={() => onChange([...lines, { what: lines.length ? "always" : "share", op: lines.length ? "" : "at_least", value: lines.length ? 0 : 80, text: "" }])}>
          {lines.length ? t("Add another line") : t("Add a line")}
        </Button>
        <Menu position="bottom-start">
          <Menu.Target>
            <Button size="xs" variant="subtle" leftSection={<IconSparkles size={14} />}>{t("Start from a suggestion")}</Button>
          </Menu.Target>
          <Menu.Dropdown>
            {suggestions.map((s) => (
              <Menu.Item key={s.lang} onClick={() => onChange((withUsual ? s.withUsual : s.plain).map((l) => ({ ...l })))}>{s.lang}</Menu.Item>
            ))}
          </Menu.Dropdown>
        </Menu>
      </Group>
      {lines.length > 0 && (
        <div className="soft">
          <Text size="xs" c="dimmed">{t("For example, when 8 of 10 have cheese:")}</Text>
          <Text size="sm">{shown || t("No line holds, so the card shows the usual wording.")}</Text>
        </div>
      )}
    </Stack>
  );
}
