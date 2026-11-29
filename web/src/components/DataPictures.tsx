import { Badge, Group, SimpleGrid, Stack, Text } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";

import type { DataCheck, DataPictures as Pics } from "../api/gen/mimir/v1/template_pb";
import { locale, t } from "../i18n";
import { closestPair, mapSays, middle, oneIn, pairSays, spreadSays } from "../lib/datapictures";
import { number, short } from "../lib/report";
import { axes, Bar, Frame, Key, Picture } from "./LookCloser";

const n = (v: number | bigint) => Number(v).toLocaleString(locale);
const pct = (v: number) => `${Math.round(v * 100).toLocaleString(locale)}%`;
const r1 = (v: number) => (Math.abs(v) < 0.05 ? 0 : v).toLocaleString(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const colors = ["var(--run-1)", "var(--run-4)", "var(--run-2)", "var(--run-3)", "var(--run-5)", "var(--run-6)"];
const other = "var(--mantine-color-gray-5)";

// DataPictures draws an uploaded table before any model learns from it:
// which columns say most about the answer, which go together, the rows on
// a map coloured by answer, and how the answers are spread.
export function DataPictures({ check }: { check: DataCheck }) {
  const p = check.pictures;
  if (!p) return null;
  return (
    <Stack gap="md">
      {p.rows < check.rows && <Text size="sm" c="dimmed">{t("Drawn from {n1} of the {n2} rows, picked at random.", { n1: n(p.rows), n2: n(check.rows) })}</Text>}
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        <Signals p={p} check={check} />
        <Together p={p} />
        <RowMap p={p} />
        <Spread check={check} p={p} />
      </SimpleGrid>
    </Stack>
  );
}

// Signals ranks the columns by how much each says about the answer on its
// own.
function Signals({ p, check }: { p: Pics; check: DataCheck }) {
  const s = p.signals;
  const answer = check.answerColumn;
  const left = p.leftOut.length > 0 && <Text size="xs" c="dimmed">{t("Not measured: {columns}. Text, photo and ID columns aren't scored here; text is read word by word when a model learns.", { columns: p.leftOut.join(", ") })}</Text>;
  if (s.length === 0) {
    return (
      <Picture title={t("Columns that say most about the answer")}>
        <Text size="sm" c="dimmed">{check.answers.length >= 20 && !check.numberAnswer
          ? t("{answer} holds too many different values to measure columns against. Check it's the answer column, and not a name or an ID.", { answer })
          : t("There are no number, yes-or-no or category columns to measure.")}</Text>
        {left}
      </Picture>
    );
  }
  const top = s[0]!, low = s[s.length - 1]!;
  const most = Math.max(top.score, 0.01);
  const shown = s.slice(0, 15);
  // A column that gives the answer away says everything, but is no help
  // with a new row; the sentence is about the best of the others.
  const away = s.find((c) => c.givesAway);
  const lead = s.find((c) => !c.givesAway);
  const dir = lead?.withAnswer;
  const say = top.score < 0.02
    ? t("No column says much about {answer} on its own. A model can still find what they say together, but expect it to be hard.", { answer })
    : (
      <>
        {away && t("{column} gives the answer away: each of its values goes with one answer. Take it out if it's only known once the answer is.", { column: away.column })}{" "}
        {lead && lead.score >= 0.02 && (away ? t("Of the others, {column} says the most.", { column: lead.column }) : t("{column} says the most about {answer}.", { column: lead.column, answer }))}{" "}
        {lead && lead.score >= 0.02 && dir !== undefined && Math.abs(dir) >= 0.3 && (p.risingAnswer
          ? (dir > 0 ? t("The higher {column}, the more often it's {label}.", { column: lead.column, label: p.risingAnswer }) : t("The higher {column}, the less often it's {label}.", { column: lead.column, label: p.risingAnswer }))
          : (dir > 0 ? t("The higher {column}, the higher {answer} tends to be.", { column: lead.column, answer }) : t("The higher {column}, the lower {answer} tends to be.", { column: lead.column, answer })))}{" "}
        {s.length > 1 && low.score < 0.02 && t("{column} says almost nothing on its own.", { column: low.column })}
      </>
    );
  return (
    <Picture title={t("Columns that say most about the answer")} say={say}>
      <Stack gap={8}>
        {shown.map((c) => (
          <Group key={c.column} gap="sm" wrap="nowrap">
            <Text size="sm" fw={600} truncate className="w-[38%] shrink-0" title={c.column}>{c.column}</Text>
            <div className="min-w-0 flex-1"><Bar share={c.score / most} color={c.score >= most / 2 ? "var(--mantine-color-teal-7)" : "var(--mantine-color-gray-5)"} /></div>
            <Text size="sm" className="w-8 shrink-0 text-right tabular-nums">{Math.round(c.score * 100)}</Text>
            {c.givesAway && <Badge size="xs" color="orange" variant="light" className="shrink-0">{t("gives the answer away")}</Badge>}
          </Group>
        ))}
      </Stack>
      {s.length > shown.length && <Text size="xs" c="dimmed">{t("The {n1} that say most of {n2} columns.", { n1: shown.length, n2: n(s.length) })}</Text>}
      <Text size="xs" c="dimmed">{t("Each number is how much of the guesswork about the answer the column takes away on its own, out of 100. It's measured before any model learns; after teaching, the model's page shows which columns it leaned on, which can differ, since columns can say more together.")}</Text>
      {left}
    </Picture>
  );
}

// Together shows how closely each pair of number and yes-or-no columns
// rises and falls together.
function Together({ p }: { p: Pics }) {
  const narrow = useMediaQuery("(max-width: 36em)");
  const names = p.together;
  if (names.length < 2) {
    return (
      <Picture title={t("Columns that go together")}>
        <Text size="sm" c="dimmed">{t("This needs at least two number or yes-or-no columns that change from row to row.")}</Text>
      </Picture>
    );
  }
  const pair = closestPair(names, p.matrix)!;
  const kind = pairSays(pair.r);
  const say = kind === "same"
    ? (pair.r > 0
      ? t("{a} and {b} rise and fall together almost always ({r}). Keeping both adds little, so it may be simpler to leave one out.", { a: pair.a, b: pair.b, r: r1(pair.r) })
      : t("When {a} rises, {b} falls, almost always ({r}). Keeping both adds little, so it may be simpler to leave one out.", { a: pair.a, b: pair.b, r: r1(pair.r) }))
    : kind === "related"
      ? t("The closest pair is {a} and {b} ({r}): related, but each still adds something of its own.", { a: pair.a, b: pair.b, r: r1(pair.r) })
      : t("No two columns move together much, so each one brings something of its own.");
  const k = names.length;
  const label = (s: string) => (s.length > 14 ? `${s.slice(0, 13)}…` : s);
  const cell = narrow ? 26 : 36, left = 104, top = 6, bottom = 88;
  const w = left + k * cell + 56, h = top + k * cell + bottom;
  return (
    <Picture title={t("Columns that go together")} say={say}>
      <svg viewBox={`0 0 ${w} ${h}`} className="w-full" style={{ maxWidth: w * 1.4 }} role="img" aria-label={t("Columns that go together")}>
        {names.map((row, i) => (
          <g key={row}>
            <text x={left - 6} y={top + i * cell + cell / 2 + 4} fontSize="11" textAnchor="end" fill="var(--mantine-color-dimmed)"><title>{row}</title>{label(row)}</text>
            {names.map((col, j) => {
              const r = p.matrix[i * k + j] ?? 0;
              const x = left + j * cell, y = top + i * cell;
              if (i === j) return <rect key={col} x={x + 1} y={y + 1} width={cell - 2} height={cell - 2} rx={4} fill="var(--mantine-color-default-hover)" />;
              return (
                <g key={col}>
                  <rect x={x + 1} y={y + 1} width={cell - 2} height={cell - 2} rx={4} fill={r >= 0 ? "var(--run-1)" : "var(--run-4)"} fillOpacity={0.08 + 0.8 * Math.abs(r)}>
                    <title>{t("{a} and {b}: {r}", { a: row, b: col, r: r1(r) })}</title>
                  </rect>
                  {!narrow && <text x={x + cell / 2} y={y + cell / 2 + 4} fontSize="10" textAnchor="middle" fill={Math.abs(r) > 0.55 ? "#fff" : "var(--mantine-color-text)"} pointerEvents="none">{r1(r)}</text>}
                </g>
              );
            })}
          </g>
        ))}
        {names.map((col, j) => (
          <text key={col} fontSize="11" fill="var(--mantine-color-dimmed)" transform={`translate(${left + j * cell + cell / 2 - 3},${top + k * cell + 8}) rotate(40)`}><title>{col}</title>{label(col)}</text>
        ))}
      </svg>
      <Key items={[["var(--run-1)", t("Rise together")], ["var(--run-4)", t("One rises, the other falls")]]} />
      {narrow && <Text size="xs" c="dimmed">{t("Tap a square to see its number.")}</Text>}
    </Picture>
  );
}

// RowMap puts a sample of rows on the two sides that keep most of how
// they differ, coloured by answer.
function RowMap({ p }: { p: Pics }) {
  const pts = p.points;
  if (pts.length === 0) {
    return (
      <Picture title={t("The rows on a map, by answer")}>
        <Text size="sm" c="dimmed">{t("This needs at least two number, yes-or-no or category columns that change from row to row.")}</Text>
      </Picture>
    );
  }
  const labels = p.mapAnswers;
  const byValue = labels.length === 0 && pts.some((q) => q.value !== 0);
  const values = pts.map((q) => q.value);
  const vlo = Math.min(...values), vhi = Math.max(...values);
  // A number answer's colour runs from its lowest to its highest, by
  // place in order so a few huge values don't wash out the rest.
  const order = byValue ? [...values].sort((a, b) => a - b) : [];
  const place = (v: number) => {
    let lo = 0, hi = order.length;
    while (lo < hi) { const m = (lo + hi) >> 1; if (order[m]! < v) lo = m + 1; else hi = m; }
    return order.length > 1 ? lo / (order.length - 1) : 0;
  };
  const color = (q: Pics["points"][number]) =>
    byValue ? `color-mix(in oklab, var(--run-4) ${Math.round(place(q.value) * 100)}%, var(--run-1))` : labels.length === 0 ? "var(--run-1)" : q.answer < 0 ? other : colors[q.answer] ?? other;
  const xs = pts.map((q) => q.x), ys = pts.map((q) => q.y);
  const pad = (lo: number, hi: number): [number, number] => { const d = (hi - lo) * 0.04 || 1; return [lo - d, hi + d]; };
  const a = axes({ x: pad(Math.min(...xs), Math.max(...xs)), y: pad(Math.min(...ys), Math.max(...ys)), pl: 10, pr: 10, h: 280 });
  const how = labels.length >= 2 || byValue ? mapSays(p.mapNeighbours, p.mapChance, byValue) : undefined;
  const say = (
    <>
      {how === "together" && (byValue ? t("Rows near each other on the map have close answers, so a model has something clear to go on.") : t("Rows with the same answer mostly sit together, so a model has something clear to go on."))}
      {how === "lean" && (byValue ? t("Rows near each other on the map tend to have close answers, with plenty of exceptions.") : t("Rows with the same answer lean towards their own part of the map, but mix a fair amount. Where the colours mix, a model will find it hard."))}
      {how === "mixed" && t("The answers are mixed all over the map. A model sees more than these two sides, so it may still tell them apart, but nothing stands out here.")}{" "}
      {t("These two sides keep {pct} of how the rows differ.", { pct: pct(p.mapKept) })}
    </>
  );
  return (
    <Picture title={t("The rows on a map, by answer")} say={say}>
      <Frame a={a} label={t("The rows on a map, by answer")}>
        {pts.map((q, i) => <circle key={i} cx={a.X(q.x)} cy={a.Y(q.y)} r={3} fill={color(q)} fillOpacity={0.75} />)}
      </Frame>
      {byValue
        ? (
          <Group gap="xs" wrap="nowrap">
            <Text size="xs" c="dimmed">{short(vlo)}</Text>
            <span aria-hidden="true" className="h-2 w-32 rounded-full" style={{ background: "linear-gradient(to right, var(--run-1), var(--run-4))" }} />
            <Text size="xs" c="dimmed">{short(vhi)}</Text>
          </Group>
        )
        : labels.length > 0 && <Key items={[...labels.map((l, i): [string, string] => [colors[i] ?? other, l]), ...(pts.some((q) => q.answer < 0) ? [[other, t("Other answers")] as [string, string]] : [])]} />}
      <Text size="xs" c="dimmed">{t("Each dot is a row, placed so that rows with similar values sit close together. The two sides mix all the columns, so they have no units.")}</Text>
    </Picture>
  );
}

// Spread shows how many rows have each answer, or how a number answer's
// values are spread.
function Spread({ check, p }: { check: DataCheck; p: Pics }) {
  const title = t("How the answers are spread");
  if (p.answerBins.length > 0) {
    const bins = p.answerBins;
    const most = Math.max(...bins.map((b) => Number(b.count)), 1);
    const mid = middle(bins);
    const lo = bins[0]!.from, hi = bins[bins.length - 1]!.to;
    const a = axes({ x: [lo, hi], y: [0, most], xt: [lo, (lo + hi) / 2, hi], fx: short, yt: [0, most], fy: (v) => short(v), h: 220 });
    const say = mid && (
      <>
        {mid[0] === mid[1] ? t("Almost every row has the same answer, {a}.", { a: short(mid[0]) }) : t("8 in 10 rows have an answer between {a} and {b}.", { a: short(mid[0]), b: short(mid[1]) })}{" "}
        {p.answerClipped && t("A few rows beyond the ends are counted in the first and last bars, so they don't squash the rest.")}
      </>
    );
    return (
      <Picture title={title} say={say}>
        <Frame a={a} label={title}>
          {bins.map((b, i) => {
            const x0 = a.X(b.from), x1 = a.X(b.to);
            return (
              <rect key={i} x={x0 + 1} width={Math.max(x1 - x0 - 2, 1)} y={a.Y(Number(b.count))} height={a.Y(0) - a.Y(Number(b.count))} rx={2} fill="var(--run-1)">
                <title>{t("{a} to {b}: {count}", { a: number(b.from), b: number(b.to), count: n(b.count) })}</title>
              </rect>
            );
          })}
        </Frame>
      </Picture>
    );
  }
  const list = check.answers;
  const total = Number(check.rows);
  if (list.length === 0 || total === 0) return null;
  const counts = list.map((x) => Number(x.count));
  const color = (v: string) => colors[p.mapAnswers.indexOf(v)] ?? (p.mapAnswers.length > 0 ? other : "var(--run-1)");
  const s = spreadSays(counts, total);
  const rarest = list[s.rarest]!.value;
  const say = list.length < 2 ? undefined
    : s.kind === "even" ? t("The answers are about evenly spread, which is the easiest kind to learn.")
      : s.kind === "uneven" ? t("1 in {n1} rows say {label}, the rarest answer. That's uneven but workable.", { n1: oneIn(s.share), label: rarest })
        : t("Only 1 in {n1} rows say {label}. A model can learn to rarely say it and still score well overall, so look at how it does on {label} in particular.", { n1: oneIn(s.share), label: rarest });
  return (
    <Picture title={title} say={say}>
      <Stack gap={8}>
        {list.map((x) => (
          <Group key={x.value} gap="sm" wrap="nowrap">
            <Text size="sm" fw={600} truncate className="w-[30%] shrink-0" title={x.value}>{x.value}</Text>
            <div className="min-w-0 flex-1"><Bar share={Number(x.count) / total} color={color(x.value)} /></div>
            <Text size="sm" className="shrink-0 text-right tabular-nums">{t("{count} · {pct}", { count: n(x.count), pct: pct(Number(x.count) / total) })}</Text>
          </Group>
        ))}
      </Stack>
      {counts.reduce((a, b) => a + b, 0) < total && <Text size="xs" c="dimmed">{t("The {n1} most common answers.", { n1: list.length })}</Text>}
    </Picture>
  );
}
