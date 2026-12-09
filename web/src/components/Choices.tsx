import { Group, Text, UnstyledButton } from "@mantine/core";
import type { Icon } from "@tabler/icons-react";

export type Choice = { value: string; label: string; icon?: Icon };

// Choices picks one of a few options as buttons that wrap onto more lines
// when there isn't room, so no label is ever cut off.
export function Choices({ value, onChange, data, label, min = 150 }: {
  value: string; onChange: (v: string) => void; data: Choice[]; label: string;
  // min is the narrowest a button gets before the row wraps, in pixels.
  min?: number;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="grid gap-2" style={{ gridTemplateColumns: `repeat(auto-fill, minmax(min(${min}px, 100%), 1fr))` }}>
      {data.map((c) => {
        const on = c.value === value;
        return (
          <UnstyledButton key={c.value} role="radio" aria-checked={on} onClick={() => onChange(c.value)}
            className={`rounded-md border px-3 py-2 transition-colors ${on ? "border-[var(--mantine-color-teal-6)] bg-[var(--mantine-color-teal-light)]" : "border-[var(--mantine-color-default-border)] hover:bg-[var(--mantine-color-default-hover)]"}`}>
            <Group gap={8} wrap="nowrap">
              {c.icon && <c.icon size={16} className="shrink-0" color={on ? "var(--mantine-color-teal-7)" : "var(--mantine-color-dimmed)"} />}
              <Text size="sm" fw={on ? 650 : 500} lh={1.3}>{c.label}</Text>
            </Group>
          </UnstyledButton>
        );
      })}
    </div>
  );
}
