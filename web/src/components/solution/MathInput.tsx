import { Badge, Group, Popover, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconMath } from "@tabler/icons-react";
import { useRef, useState } from "react";

import { t } from "../../i18n";
import { mathFuncs, mathWordsProblem, ref, type Column } from "./model";

// MathInput is math built by clicking: columns, signs and functions go
// in where the cursor is. Typing works too, for those who like it.
export function MathInput({ value, onChange, columns, label, placeholder, size = "sm", first }: {
  value: string; onChange: (v: string) => void; columns: Column[]; label?: string; placeholder?: string; size?: "xs" | "sm";
  // first is the first row's answer in the last try, to show it works.
  first?: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [focused, setFocused] = useState(false);
  const [open, setOpen] = useState(false);
  // add puts text where the cursor is, with spaces around it.
  const add = (piece: string) => {
    const el = input.current;
    const at = el && focused ? el.selectionStart ?? value.length : value.length;
    const before = value.slice(0, at).trimEnd(), after = value.slice(at).trimStart();
    const opens = before.endsWith("(") || before === "";
    const next = (opens ? before : before + " ") + piece + (after ? " " + after : "");
    onChange(next);
    requestAnimationFrame(() => {
      el?.focus();
      const pos = (opens ? before : before + " ").length + piece.length;
      el?.setSelectionRange(pos, pos);
    });
  };
  // An answer's words, such as its reasons, can't be in math.
  const numbers = columns.filter((c) => !(c.from === "answer" && c.kind === "words"));
  const words = mathWordsProblem(value, columns);
  const signs: [string, string][] = [["+", "+"], ["−", "-"], ["×", "*"], ["÷", "/"], ["(", "("], [")", ")"], [",", ","]];
  return (
    <Stack gap={6}>
      <TextInput ref={input} size={size} label={label} placeholder={placeholder ?? t("Click the columns and signs below, or type")} value={value}
        onChange={(e) => onChange(e.currentTarget.value)} onFocus={() => setFocused(true)} onBlur={() => setTimeout(() => setFocused(false), 200)}
        leftSection={<IconMath size={14} />} styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }} />
      <Group gap={4}>
        {signs.map(([show, put]) => (
          <Badge key={show} variant="outline" color="gray" miw={30} className="cursor-pointer" component="button" type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => add(put)}>{show}</Badge>
        ))}
        {numbers.slice(0, 14).map((c) => (
          <Badge key={c.name} variant="light" color="gray" className="cursor-pointer normal-case" component="button" type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => add(ref(c.name))}>{c.name}</Badge>
        ))}
        {numbers.length > 14 && <Text size="xs" c="dimmed">{t("and {n} more: type to find them", { n: numbers.length - 14 })}</Text>}
        <Popover opened={open} onChange={setOpen} position="bottom-start" withinPortal>
          <Popover.Target>
            <Badge variant="light" color="grape" className="cursor-pointer normal-case" component="button" type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => setOpen((o) => !o)}>{t("More…")}</Badge>
          </Popover.Target>
          <Popover.Dropdown maw={340}>
            <Group gap={4}>
              {mathFuncs().map((f) => (
                <Tooltip key={f.fn} label={f.hint} multiline w={240}>
                  <Badge variant="light" color="grape" className="cursor-pointer normal-case" component="button" type="button" onMouseDown={(e) => e.preventDefault()}
                    onClick={() => { add(f.fn); setOpen(false); }}>{f.label}</Badge>
                </Tooltip>
              ))}
            </Group>
          </Popover.Dropdown>
        </Popover>
      </Group>
      {words && <Text size="xs" c="orange">{words}</Text>}
      {!words && first !== undefined && <Text size="xs" c="dimmed">{first === "" ? t("The first row tried came out empty.") : t("The first row tried came out as {value}.", { value: first })}</Text>}
    </Stack>
  );
}
