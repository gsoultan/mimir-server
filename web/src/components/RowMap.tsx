import { Group, Text } from "@mantine/core";
import { useState } from "react";

import type { RunReport as Report } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";

// sideWords says what moves a row one way on a map: "more spend, plan
// pro, less age".
export function sideWords(names: string[]) {
  return names.map((raw) => {
    const less = raw.startsWith("-");
    const name = (less ? raw.slice(1) : raw).replace("#", "=");
    const [col, value] = name.split("=", 2);
    if (value !== undefined) return less ? t("not {column} {value}", { column: col!, value }) : t("{column} {value}", { column: col!, value });
    return less ? t("less {column}", { column: col! }) : t("more {column}", { column: col! });
  }).join(", ");
}

// RowMap draws a map of rows: each dot a row, rows alike near each
// other, coloured by a column of a few values when the map has one.
export function RowMap({ r }: { r: Report }) {
  const [hover, setHover] = useState<number>();
  const w = 400, h = 320, p = 28;
  const xs = r.spots.map((s) => s.x), ys = r.spots.map((s) => s.y);
  const span = (vs: number[]) => {
    let lo = Math.min(...vs), hi = Math.max(...vs);
    if (hi === lo) { lo -= 1; hi += 1; }
    const pad = (hi - lo) * 0.05;
    return [lo - pad, hi + pad] as const;
  };
  const [x0, x1] = span(xs), [y0, y1] = span(ys);
  const x = (v: number) => p + ((v - x0) / (x1 - x0)) * (w - 2 * p);
  const y = (v: number) => p + (1 - (v - y0) / (y1 - y0)) * (h - 2 * p);
  const tags = [...new Set(r.spots.map((s) => s.tag).filter(Boolean))].sort();
  const colour = (tag: string) => tag ? `var(--run-${(tags.indexOf(tag) % 6) + 1})` : "var(--run-1)";
  const s = hover === undefined ? undefined : r.spots[hover];
  return (
    <div className="mx-auto w-full max-w-xl">
      <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={t("Your rows on a map")}>
        <rect x={p} y={p} width={w - 2 * p} height={h - 2 * p} fill="none" stroke="var(--mantine-color-default-border)" />
        {x0 < 0 && x1 > 0 && <line x1={x(0)} x2={x(0)} y1={p} y2={h - p} stroke="var(--mantine-color-default-border)" strokeDasharray="3 4" />}
        {y0 < 0 && y1 > 0 && <line x1={p} x2={w - p} y1={y(0)} y2={y(0)} stroke="var(--mantine-color-default-border)" strokeDasharray="3 4" />}
        {r.spots.map((q, i) => (
          <circle key={i} cx={x(q.x)} cy={y(q.y)} r={hover === i ? 5 : 3} fill={colour(q.tag)} fillOpacity={hover === i ? 1 : 0.65}
            onPointerEnter={() => setHover(i)} onPointerLeave={() => setHover(undefined)} />
        ))}
        <text x={w - p} y={h - 8} fontSize="11" textAnchor="end" fill="var(--mantine-color-dimmed)">{t("right →")}</text>
        <text x={p} y={16} fontSize="11" fill="var(--mantine-color-dimmed)">{t("↑ up")}</text>
      </svg>
      {tags.length > 0 && (
        <Group gap="md" justify="center" mt={4}>
          <Text size="xs" c="dimmed">{r.tag}:</Text>
          {tags.map((tag) => (
            <Group key={tag} gap={4} wrap="nowrap">
              <span className="inline-block h-2.5 w-2.5 rounded-full" style={{ background: colour(tag) }} aria-hidden="true" />
              <Text size="xs">{tag}</Text>
            </Group>
          ))}
        </Group>
      )}
      <Text size="xs" c="dimmed" ta="center" mt={4}>
        {s ? (s.tag ? t("This row is {column} {value}.", { column: r.tag, value: s.tag }) : t("One row.")) : t("Each dot is one row. Rows near each other are alike.")}
      </Text>
      <Text size="sm" mt="sm"><b>{t("Further right:")}</b> {sideWords(r.across)}.</Text>
      <Text size="sm"><b>{t("Further up:")}</b> {sideWords(r.up)}.</Text>
    </div>
  );
}
