import { Text, UnstyledButton } from "@mantine/core";
import type { Icon } from "@tabler/icons-react";

// hint is a few words under the label, such as "CSV or Excel".
export type Choice = { value: string; label: string; icon?: Icon; hint?: string };

// Choices picks one of a few options as a soft track with the picked one
// raised. The options wrap onto more lines when there isn't room, so no
// label is ever cut off.
export function Choices({ value, onChange, data, label, min = 150 }: {
  value: string; onChange: (v: string) => void; data: Choice[]; label: string;
  // min is the narrowest an option gets before the row wraps, in pixels.
  min?: number;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="choices grid gap-1 p-1" style={{ gridTemplateColumns: `repeat(auto-fill, minmax(min(${min}px, 100%), 1fr))` }}>
      {data.map((c) => {
        const on = c.value === value;
        return (
          <UnstyledButton key={c.value} role="radio" aria-checked={on} data-on={on || undefined} onClick={() => onChange(c.value)} className="choice">
            {c.icon && <c.icon size={18} className="shrink-0" />}
            <span className="min-w-0">
              <Text size="sm" fw={on ? 650 : 550} lh={1.3} component="span" className="block">{c.label}</Text>
              {c.hint && <Text size="xs" c="dimmed" lh={1.3} component="span" className="block">{c.hint}</Text>}
            </span>
          </UnstyledButton>
        );
      })}
    </div>
  );
}
