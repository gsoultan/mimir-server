import { ActionIcon, Alert, Button, Chip, Group, Paper, SegmentedControl, Select, SimpleGrid, Slider, Stack, Text, Title, Tooltip } from "@mantine/core";
import { IconAlertTriangle, IconDownload, IconInfoCircle } from "@tabler/icons-react";
import { useDisclosure, useMediaQuery } from "@mantine/hooks";
import { type ReactNode, useMemo, useRef, useState } from "react";

import type { AnswerCurve, RunReport as Report } from "../api/gen/mimir/v1/training_pb";
import { locale, t } from "../i18n";
import { number, short } from "../lib/report";
import { type Answering, ConfirmCutoff } from "./Cutoff";
import { atCut, bestCut, catches, closeness, cutCurve, exampleBin, focus, type Guess, honestVerdict, honesty, lean, pairWins, ranges, rightWhenSaid, sureness, within, worstRange } from "../lib/pictures";

// hasPictures says whether a report has anything to look closer at: a
// label model with at least two labels, or a number model with guesses.
export function hasPictures(r: Report) {
  if (r.kind === "class" || r.kind === "ranked") return r.classes.length >= 2;
  return r.kind === "number" && r.points.length >= 2;
}

const pct = (v: number, digits = 0) => `${(v * 100).toLocaleString(locale, { maximumFractionDigits: digits })}%`;
const n = (v: number | bigint) => Number(v).toLocaleString(locale);

// LookCloser is the pictures of a finished run's report: for a label
// model, what it mixes up, how honest its chances are, how well it tells
// the labels apart, what other cut-offs would do and how the answers are
// spread; for a number model, where and how far it misses. With
// answering, a yes/no model's cut-off picture also shows the cut-off it
// answers by and, for someone who may, saves a new one.
export function LookCloser({ report: r, answering }: { report: Report; answering?: Answering }) {
  return (
    <Stack gap="md">
      {r.onTraining && (
        <Alert color="orange" variant="light" icon={<IconAlertTriangle />}>
          {t("These pictures come from the examples it learned from, since none were kept aside, so they look better than it will do on new ones.")}
        </Alert>
      )}
      {!r.onTraining && r.examples > 0n && r.examples < 30n && (
        <Alert color="orange" variant="light" icon={<IconAlertTriangle />}>
          {t("Only {n1} examples were scored, so these pictures could look quite different with more.", { n1: n(r.examples) })}
        </Alert>
      )}
      {r.kind === "number" ? <NumberPictures r={r} /> : <LabelPictures r={r} answering={r.kind === "class" ? answering : undefined} />}
    </Stack>
  );
}

// ---------------------------------------------------------------------
// A small chart kit: a picture card with a sentence, and axes in data
// units drawn in SVG with the app's colors, so dark mode follows.

export function Picture({ title, say, wide, children }: { title: string; say?: ReactNode; wide?: boolean; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  return (
    <Paper withBorder radius="md" p="md" ref={box} style={wide ? { gridColumn: "1 / -1" } : undefined}>
      <Stack gap="sm">
        <Group justify="space-between" wrap="nowrap" align="flex-start">
          <Title order={4} fz="md">{title}</Title>
          <Tooltip label={t("Save this picture")}>
            <ActionIcon variant="subtle" color="gray" aria-label={t("Save this picture")} onClick={() => save(box.current, title)}><IconDownload size={18} /></ActionIcon>
          </Tooltip>
        </Group>
        {say && <Text size="sm" className="rounded-md bg-[var(--mantine-color-default-hover)] px-3 py-2">{say}</Text>}
        {children}
      </Stack>
    </Paper>
  );
}

// save downloads the first chart of a picture as an SVG file, with the
// colors it shows in now written in, so it looks the same anywhere.
function save(box: HTMLElement | null, title: string) {
  const svg = box?.querySelector("svg");
  if (!svg) return;
  const style = getComputedStyle(svg);
  const text = svg.outerHTML
    .replace(/var\((--[\w-]+)\)/g, (_, name: string) => style.getPropertyValue(name).trim() || "currentColor")
    .replace("<svg", `<svg xmlns="http://www.w3.org/2000/svg" font-family="system-ui, sans-serif" style="background:${style.getPropertyValue("--mantine-color-body").trim() || "#fff"}"`);
  const url = URL.createObjectURL(new Blob([text], { type: "image/svg+xml" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = `${title.replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, "").toLowerCase() || "picture"}.svg`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

type Axes = { x: [number, number]; y: [number, number]; xt?: number[]; yt?: number[]; fx?: (v: number) => string; fy?: (v: number) => string; xl?: string; yl?: string; w?: number; h?: number; pl?: number; pr?: number };

export function axes(o: Axes) {
  const w = o.w ?? 360, h = o.h ?? 260, pl = o.pl ?? 44, pr = o.pr ?? 14, pt = 18, pb = 38;
  const sx = o.x[1] - o.x[0] || 1, sy = o.y[1] - o.y[0] || 1;
  const X = (v: number) => pl + ((v - o.x[0]) / sx) * (w - pl - pr);
  const Y = (v: number) => pt + (1 - (v - o.y[0]) / sy) * (h - pt - pb);
  const path = (pts: [number, number][]) => pts.map(([a, b]) => `${X(a).toFixed(1)},${Y(b).toFixed(1)}`).join(" ");
  return { X, Y, w, h, pl, pr, pt, pb, path, o };
}

export function Frame({ a, label, children }: { a: ReturnType<typeof axes>; label: string; children: ReactNode }) {
  const { o, X, Y, w, h, pl, pr, pt, pb } = a;
  const fx = o.fx ?? String, fy = o.fy ?? String;
  return (
    <svg viewBox={`0 0 ${w} ${h}`} className="w-full" role="img" aria-label={label}>
      {(o.yt ?? []).map((v, i) => (
        <g key={`y${i}`}>
          <line x1={pl} x2={w - pr} y1={Y(v)} y2={Y(v)} stroke="var(--mantine-color-default-border)" />
          <text x={pl - 6} y={Y(v) + 4} fontSize="11" textAnchor="end" fill="var(--mantine-color-dimmed)">{fy(v)}</text>
        </g>
      ))}
      {(o.xt ?? []).map((v, i) => <text key={`x${i}`} x={X(v)} y={h - pb + 16} fontSize="11" textAnchor="middle" fill="var(--mantine-color-dimmed)">{fx(v)}</text>)}
      {o.xl && <text x={(pl + w - pr) / 2} y={h - 4} fontSize="11" fontWeight="600" textAnchor="middle" fill="var(--mantine-color-dimmed)">{o.xl}</text>}
      {o.yl && <text x={pl} y={pt - 6} fontSize="11" fontWeight="600" fill="var(--mantine-color-dimmed)">{o.yl}</text>}
      {children}
    </svg>
  );
}

export function Key({ items }: { items: [string, string, boolean?][] }) {
  return (
    <Group gap="md">
      {items.map(([color, label, line]) => (
        <Group key={label} gap={6} wrap="nowrap">
          <span aria-hidden="true" style={{ width: 10, height: line ? 2 : 10, borderRadius: line ? 0 : 3, background: color, display: "inline-block" }} />
          <Text size="xs" c="dimmed">{label}</Text>
        </Group>
      ))}
    </Group>
  );
}

const shares = [0, 0.25, 0.5, 0.75, 1];

// ---------------------------------------------------------------------
// Label models

type View = "all" | "mix" | "sure" | "apart" | "cut" | "spread";

function LabelPictures({ r, answering }: { r: Report; answering?: Answering }) {
  const labels = r.classes.map((c) => c.label);
  const support = r.classes.map((c) => c.support);
  // A model answering by a cut-off starts on the label it is for.
  const saved = answering?.cutoff && labels.length === 2 ? labels.indexOf(answering.cutoff.label) : -1;
  const [about, setAbout] = useState(() => (saved >= 0 ? saved : focus(support)));
  const [view, setView] = useState<View>("all");
  const curve: AnswerCurve | undefined = r.curves[about];
  const two = labels.length === 2;
  const views: [View, string][] = [["all", t("All pictures")], ["mix", t("Mix-ups")]];
  if (r.curves.length > 0) views.push(["sure", t("Sureness")], ["apart", t("Telling apart")]);
  if (r.curves.length > 0 && two) views.push(["cut", t("Cut-off")]);
  views.push(["spread", t("Spread")]);
  const show = (v: View) => view === "all" || view === v;
  return (
    <>
      <Group justify="space-between" gap="sm">
        <Chip.Group value={view} onChange={(v) => setView(v as View)}>
          <Group gap={6}>{views.map(([v, label]) => <Chip key={v} value={v} size="sm" variant="filled">{label}</Chip>)}</Group>
        </Chip.Group>
        {r.curves.length > 0 && (
          <Select size="xs" w={220} label={t("Pictures about the answer")} allowDeselect={false} value={String(about)} onChange={(v) => v !== null && setAbout(Number(v))}
            data={labels.map((l, i) => ({ value: String(i), label: l }))} searchable={labels.length > 8} />
        )}
      </Group>
      {r.curves.length === 0 && r.classes.length <= 30 && (
        <Alert variant="light" color="blue" icon={<IconInfoCircle />}>
          {t("This run was scored before the server kept what these pictures need. Teach it again to see how sure it is, how well it tells the answers apart and what other cut-offs would do.")}
        </Alert>
      )}
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        {show("mix") && <MixUps r={r} labels={labels} about={about} />}
        {show("sure") && curve && <Sureness c={curve} />}
        {show("apart") && curve && <Apart c={curve} two={two} />}
        {show("cut") && curve && two && <CutOff key={about} c={curve} other={labels[1 - about] ?? ""} answering={answering} />}
        {show("spread") && <Spread r={r} labels={labels} />}
      </SimpleGrid>
    </>
  );
}

function MixUps({ r, labels, about }: { r: Report; labels: string[]; about: number }) {
  if (r.confusion.length === 0) {
    return (
      <Picture title={t("Where it gets mixed up")}>
        <Text size="sm" c="dimmed">{t("With {n1} answers there are too many to draw what it mixes up. The table under Scores rates each answer on its own.", { n1: n(labels.length) })}</Text>
      </Picture>
    );
  }
  const rows = r.confusion.map((row, i) => {
    const counts = row.counts.map(Number);
    const total = counts.reduce((a, b) => a + b, 0);
    let wrong = -1;
    counts.forEach((c, j) => { if (j !== i && c > 0 && (wrong < 0 || c > (counts[wrong] ?? 0))) wrong = j; });
    return { i, total, right: counts[i] ?? 0, wrong, wrongCount: wrong >= 0 ? (counts[wrong] ?? 0) : 0 };
  });
  let say: ReactNode;
  if (labels.length === 2) {
    const real = rows[about]!, other = rows[1 - about]!;
    const vars = { pct: pct(r.accuracy, 1), n1: n(real.total - real.right), n2: n(real.total), label: labels[about], n3: n(other.total - other.right) };
    say = other.total - other.right === 0
      ? t("It's right {pct} of the time. It misses {n1} of the {n2} that were really {label}, and never says {label} when it wasn't.", vars)
      : t("It's right {pct} of the time. It misses {n1} of the {n2} that were really {label}, and says {label} wrongly {n3} times.", vars);
  } else {
    const worst = rows.reduce((a, b) => (b.wrongCount > a.wrongCount ? b : a));
    say = worst.wrongCount > 0
      ? t("It's right {pct} of the time. Its most common mix-up is saying {guess} when it was really {real}: {n1} times.", { pct: pct(r.accuracy, 1), guess: labels[worst.wrong], real: labels[worst.i], n1: n(worst.wrongCount) })
      : t("It's right every time on these examples.");
  }
  return (
    <Picture title={t("Where it gets mixed up")} say={say} wide>
      <Text size="xs" c="dimmed" fw={600}>{t("What it said, for each real answer")}</Text>
      <Stack gap={8}>
        {rows.map((row) => (
          <div key={row.i}>
            <Group justify="space-between" gap="xs" wrap="nowrap">
              <Text size="sm" fw={600} truncate>{labels[row.i]}</Text>
              <Text size="xs" c="dimmed" className="shrink-0">
                {row.total === 0 ? t("none scored") : row.wrongCount > 0
                  ? t("{pct} right · {pct2} said {guess}", { pct: pct(row.right / row.total), pct2: pct(row.wrongCount / row.total), guess: labels[row.wrong] })
                  : t("{pct} right", { pct: pct(row.right / row.total) })}
              </Text>
            </Group>
            <div className="mt-1 flex h-3 overflow-hidden rounded bg-[var(--mantine-color-default-hover)]" role="img"
              aria-label={t("{label}: {pct} right", { label: labels[row.i], pct: row.total ? pct(row.right / row.total) : "0%" })}>
              {row.total > 0 && <span style={{ width: `${(row.right / row.total) * 100}%`, background: "var(--run-1)" }} />}
              {row.total > 0 && <span style={{ width: `${(row.wrongCount / row.total) * 100}%`, background: "var(--run-2)" }} />}
              {row.total > 0 && <span style={{ width: `${((row.total - row.right - row.wrongCount) / row.total) * 100}%`, background: "var(--mantine-color-gray-5)" }} />}
            </div>
          </div>
        ))}
      </Stack>
      <Key items={labels.length === 2 ? [["var(--run-1)", t("Right")], ["var(--run-2)", t("Said the other answer")]] : [["var(--run-1)", t("Right")], ["var(--run-2)", t("Its most common wrong answer")], ["var(--mantine-color-gray-5)", t("Any other wrong answer")]]} />
    </Picture>
  );
}

function Sureness({ c }: { c: AnswerCurve }) {
  const bins = sureness(c);
  const h = honesty(bins);
  const ex = exampleBin(bins);
  const a = axes({ x: [0, 1], y: [0, 1], xt: shares, yt: shares, fx: (v) => pct(v), fy: (v) => pct(v), xl: t("Chance of {label} it gave", { label: c.label }), yl: t("Really {label}", { label: c.label }) });
  const verdict = h && honestVerdict(h);
  const say = !h ? t("Nothing was scored, so there's nothing to show.") : (
    <>
      {ex && t("When it gives {label} a {from} to {to} chance, {real} of those really were {label}.", { label: c.label, from: pct(ex.from), to: pct(ex.to), real: pct(ex.real) })}{ex && " "}
      {verdict === "honest" && ex && Math.abs(ex.real - ex.said) > 0.1 ? t("Overall its chances are close to what really happened, though not in every range.")
        : verdict === "honest" ? t("Its chances are honest: they match what really happened.")
        : verdict === "modest" ? t("It's right more often than it says, so its chances are on the cautious side.")
          : t("It's right less often than it says, so take its chances with a pinch of salt.")}
    </>
  );
  return (
    <Picture title={t("Can you trust how sure it is?")} say={say}>
      <Frame a={a} label={t("Its chances against what really happened")}>
        <line x1={a.X(0)} y1={a.Y(0)} x2={a.X(1)} y2={a.Y(1)} stroke="var(--mantine-color-dimmed)" strokeDasharray="5 4" />
        {bins.map((b) => b.count > 0 && (
          <rect key={b.from} x={a.X(b.from) + 2} width={a.X(0.1) - a.X(0) - 4} y={a.Y(b.real)} height={Math.max(a.Y(0) - a.Y(b.real), 1)} rx="3" fill="var(--run-1)" fillOpacity={b.count < 25 ? 0.35 : 0.85}>
            <title>{t("{from} to {to}: {n1} examples, {real} really {label}", { from: pct(b.from), to: pct(b.to), n1: n(b.count), real: pct(b.real), label: c.label })}</title>
          </rect>
        ))}
      </Frame>
      <Text size="xs" c="dimmed">{t("Bars on the dashed line would be exactly honest. Paler bars have fewer than 25 examples, so they jump around more.")}</Text>
    </Picture>
  );
}

function Apart({ c, two }: { c: AnswerCurve; two: boolean }) {
  const [view, setView] = useState<"catch" | "right">("catch");
  const wins = pairWins(c);
  const roc = catches(c), pr = rightWhenSaid(c);
  if (wins === undefined || !roc || !pr) {
    return (
      <Picture title={t("How well it tells them apart")}>
        <Text size="sm" c="dimmed">{t("Every example scored was {label}, or none was, so there's nothing to tell apart. Score it on examples with both.", { label: c.label })}</Text>
      </Picture>
    );
  }
  const today = atCut(c, 50), real = today.caught + today.missed, other = today.falseAlarms + today.rightlyLeft;
  const a = view === "catch"
    ? axes({ x: [0, 1], y: [0, 1], xt: shares, yt: shares, fx: (v) => pct(v), fy: (v) => pct(v), xl: t("Others it wrongly says {label} for", { label: c.label }), yl: t("{label} it catches", { label: c.label }) })
    : axes({ x: [0, 1], y: [0, 1], xt: shares, yt: shares, fx: (v) => pct(v), fy: (v) => pct(v), xl: t("{label} it catches", { label: c.label }), yl: t("Right when it says {label}", { label: c.label }) });
  const pts = view === "catch" ? roc : pr;
  const dot: [number, number] | undefined = !two ? undefined : view === "catch"
    ? [today.falseAlarms / other, today.caught / real]
    : today.caught + today.falseAlarms > 0 ? [today.caught / real, today.caught / (today.caught + today.falseAlarms)] : undefined;
  const base = real / (real + other);
  return (
    <Picture title={t("How well it tells them apart")} say={t("Shown one example that was {label} and one that wasn't, it gives the {label} one the higher chance {n1} times in 100. Guessing would be 50.", { label: c.label, n1: Math.round(wins * 100) })}>
      <div className="max-w-full overflow-x-auto">
        <SegmentedControl size="xs" value={view} onChange={(v) => setView(v as "catch" | "right")}
          data={[{ value: "catch", label: t("Catches and false alarms") }, { value: "right", label: t("When it says {label}, is it right?", { label: c.label }) }]} />
      </div>
      <Frame a={a} label={view === "catch" ? t("Catches against false alarms") : t("Right when it says it, against catches")}>
        {view === "catch" && <polygon points={a.path([...pts, [1, 0], [0, 0]])} fill="var(--run-1)" fillOpacity="0.12" />}
        {view === "catch"
          ? <line x1={a.X(0)} y1={a.Y(0)} x2={a.X(1)} y2={a.Y(1)} stroke="var(--mantine-color-dimmed)" strokeDasharray="5 4" />
          : <line x1={a.X(0)} y1={a.Y(base)} x2={a.X(1)} y2={a.Y(base)} stroke="var(--mantine-color-dimmed)" strokeDasharray="5 4" />}
        <polyline points={a.path(pts)} fill="none" stroke="var(--run-1)" strokeWidth="2.25" strokeLinejoin="round" />
        {dot && (
          <g>
            <circle cx={a.X(dot[0])} cy={a.Y(dot[1])} r="5" fill="var(--run-2)" stroke="var(--mantine-color-body)" strokeWidth="2" />
            <text x={Math.min(a.X(dot[0]) + 9, a.w - 90)} y={a.Y(dot[1]) + (dot[1] > 0.85 ? 16 : -8)} fontSize="11" fontWeight="600" fill="var(--mantine-color-dimmed)">{t("at 50%, as it answers")}</text>
          </g>
        )}
      </Frame>
      <Key items={[["var(--run-1)", t("This model")], ["var(--mantine-color-dimmed)", t("Guessing"), true]]} />
    </Picture>
  );
}

function CutOff({ c, other, answering }: { c: AnswerCurve; other: string; answering?: Answering }) {
  // The cut-off it answers by: the one saved for this label, 50% when it
  // says the likelier, none when it is saved for the other label.
  const saved = answering?.cutoff;
  const now = !saved ? 50 : saved.label === c.label ? saved.percent : undefined;
  const [cut, setCut] = useState(now ?? 50);
  const [asking, ask] = useDisclosure();
  const phone = useMediaQuery("(max-width: 47.99em)");
  const curve = useMemo(() => cutCurve(c), [c]);
  const best = useMemo(() => bestCut(c), [c]);
  const at = atCut(c, cut), said = at.caught + at.falseAlarms, real = at.caught + at.missed;
  const a = axes({ w: phone ? 360 : 720, h: phone ? 280 : 240, x: [0, 100], y: [0, 1], xt: phone ? [0, 25, 50, 75, 100] : [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100], yt: shares, fx: (v) => `${v}%`, fy: (v) => pct(v), xl: t("How sure it must be to say {label}", { label: c.label }) });
  const prec = curve.filter((p) => p.precision !== undefined && p.cut < 100).map((p) => [p.cut, p.precision!] as [number, number]);
  const rec = curve.filter((p) => p.cut < 100).map((p) => [p.cut, p.recall] as [number, number]);
  const f1 = curve.filter((p) => p.f1 > 0 && p.cut < 100).map((p) => [p.cut, p.f1] as [number, number]);
  const say = (
    <>
      {said === 0
        ? t("At {cut}% it never says {label}, so it misses all {n1} that were {label}.", { cut, label: c.label, n1: n(real) })
        : t("At {cut}% it finds {n1} of the {n2} that were {label}, and {n3} of the {n4} times it says {label} it's wrong.", { cut, n1: n(at.caught), n2: n(real), label: c.label, n3: n(at.falseAlarms), n4: n(said) })}{" "}
      {t("Higher finds fewer but is wrong less often; lower finds more but cries wolf more.")}
    </>
  );
  return (
    <Picture title={t("How sure it must be to say {label}", { label: c.label })} say={say} wide>
      <Frame a={a} label={t("Finds and right answers at each cut-off")}>
        {saved && now !== undefined && now !== cut && (
          <g>
            <line x1={a.X(now)} x2={a.X(now)} y1={a.pt} y2={a.Y(0)} stroke="var(--mantine-color-dimmed)" strokeWidth="1.25" strokeDasharray="3 3" />
            <text x={Math.min(a.X(now) + 6, a.w - 110)} y={a.pt + 12} fontSize="11" fill="var(--mantine-color-dimmed)">{t("answers at {cut}%", { cut: now })}</text>
          </g>
        )}
        <rect x={a.X(cut) - 0.75} y={a.pt} width="1.5" height={a.Y(0) - a.pt} fill="var(--mantine-color-teal-7)" />
        <polyline points={a.path(prec)} fill="none" stroke="var(--run-1)" strokeWidth="2.25" />
        <polyline points={a.path(rec)} fill="none" stroke="var(--run-2)" strokeWidth="2.25" />
        <polyline points={a.path(f1)} fill="none" stroke="var(--run-3)" strokeWidth="2" strokeDasharray="6 4" />
        {best && (
          <g>
            <circle cx={a.X(best.cut)} cy={a.Y(best.f1)} r="4.5" fill="var(--run-3)" />
            <text x={Math.min(a.X(best.cut) + 8, a.w - 130)} y={a.Y(best.f1) - 8} fontSize="11" fontWeight="600" fill="var(--mantine-color-dimmed)">{t("best balance, {cut}%", { cut: best.cut })}</text>
          </g>
        )}
      </Frame>
      <Slider value={cut} onChange={setCut} min={1} max={99} label={(v) => `${v}%`} color="teal" mx={4} aria-label={t("How sure it must be to say {label}", { label: c.label })}
        marks={cutMarks(now, best?.cut)} mb="md" />
      <Key items={[["var(--run-2)", t("{label} it finds", { label: c.label })], ["var(--run-1)", t("Right when it says {label}", { label: c.label })], ["var(--run-3)", t("Balance of the two (F1)")]]} />
      <SimpleGrid cols={{ base: 2, sm: 4 }} spacing="xs">
        <Count label={t("Said {label}, and it was", { label: c.label })} value={at.caught} />
        <Count label={t("Said {label}, but it was {other}", { label: c.label, other })} value={at.falseAlarms} />
        <Count label={t("Missed: it was {label}", { label: c.label })} value={at.missed} />
        <Count label={t("Rightly said {other}", { other })} value={at.rightlyLeft} />
      </SimpleGrid>
      <Group justify="space-between" gap="xs">
        <Text size="xs" c="dimmed">
          {!saved
            ? t("The model answers at 50%. This shows what other cut-offs would do on the examples it was scored on.")
            : now !== undefined
            ? t("The model says {label} from {cut}%. This shows what other cut-offs would do on the examples it was scored on.", { label: c.label, cut: now })
            : t("The model answers by a cut-off on {label}. Pick {label} above to see it.", { label: saved.label })}
          {answering?.can === "other" && <>{" "}{t("This run made an earlier version, not the one answering now, so a cut-off can't be chosen from it.")}</>}
        </Text>
        <Group gap="xs">
          {best && best.cut !== cut && <Button size="xs" variant="default" onClick={() => setCut(Math.min(99, Math.max(1, best.cut)))}>{t("Show the best balance")}</Button>}
          {cut !== (now ?? 50) && <Button size="xs" variant="default" onClick={() => setCut(now ?? 50)}>{now !== undefined && now !== 50 ? t("Back to {cut}%", { cut: now }) : t("Back to 50%")}</Button>}
          {answering?.can === "save" && saved && <Button size="xs" variant="default" loading={answering.saving} onClick={() => answering.save("", 0)}>{t("Back to the likelier answer")}</Button>}
          {answering?.can === "save" && cut !== (now ?? 50) && <Button size="xs" color="teal" onClick={ask.open}>{t("Answer with {cut}%", { cut })}</Button>}
        </Group>
      </Group>
      {answering?.error && <Alert color="red" variant="light">{answering.error}</Alert>}
      {answering?.can === "save" && (
        <ConfirmCutoff opened={asking} onClose={ask.close} saving={answering.saving} label={c.label} other={other} cut={cut}
          found={n(at.caught)} real={n(real)} wrong={n(at.falseAlarms)} said={said}
          onConfirm={() => { answering.save(c.label, cut); ask.close(); }} />
      )}
    </Picture>
  );
}

// cutMarks marks the cut-off it answers by, 50% and the best balance on
// the slider, naming each only where its name has room beside the others.
function cutMarks(now: number | undefined, best: number | undefined) {
  const want: [number | undefined, string][] = [[now !== 50 ? now : undefined, t("now")], [50, "50%"], [best, t("best")]];
  const out: { value: number; label?: string }[] = [];
  for (const [value, label] of want) {
    if (value === undefined || value < 1 || value > 99 || out.some((m) => m.value === value)) continue;
    out.push({ value, label: out.some((m) => m.label && Math.abs(m.value - value) < 7) ? undefined : label });
  }
  return out;
}

function Count({ label, value }: { label: string; value: number }) {
  return (
    <div className="rounded-md bg-[var(--mantine-color-default-hover)] px-3 py-2">
      <Text size="xs" c="dimmed">{label}</Text>
      <Text fw={700} fz="lg">{n(value)}</Text>
    </div>
  );
}

function Spread({ r, labels }: { r: Report; labels: string[] }) {
  const scored = r.classes.map((c) => Number(c.support));
  const learned = r.learned.length === labels.length ? r.learned.map(Number) : undefined;
  const sTotal = scored.reduce((a, b) => a + b, 0), lTotal = learned?.reduce((a, b) => a + b, 0) ?? 0;
  if (sTotal === 0) return null;
  const shown = labels.map((label, i) => ({ label, s: (scored[i] ?? 0) / sTotal, l: learned && lTotal ? (learned[i] ?? 0) / lTotal : undefined, sn: scored[i] ?? 0, ln: learned?.[i] }))
    .sort((a, b) => b.s - a.s);
  const many = shown.length > 12;
  const list = many ? shown.slice(0, 12) : shown;
  const rarest = shown.reduce((a, b) => (b.s < a.s ? b : a));
  const drift = shown.find((x) => x.l !== undefined && Math.abs(x.l - x.s) > 0.1);
  const say = (
    <>
      {rarest.s === 0 ? t("None of the examples scored were {label}, so its score says nothing about that answer.", { label: rarest.label })
        : rarest.s < 0.05 ? t("{label} is rare: only {pct} of the examples scored. Its score for that answer rests on few examples.", { label: rarest.label, pct: pct(rarest.s, 1) })
          : t("The rarest answer, {label}, is {pct} of the examples scored.", { label: rarest.label, pct: pct(rarest.s, 1) })}{" "}
      {drift ? t("{label} is {pct} of what it learned from but {pct2} of what it was scored on, so its score may not match new questions.", { label: drift.label, pct: pct(drift.l!), pct2: pct(drift.s) })
        : learned ? t("It was scored on about the same mix it learned from.") : ""}
    </>
  );
  return (
    <Picture title={t("How the answers are spread")} say={say}>
      <Stack gap={10}>
        {list.map((x) => (
          <div key={x.label}>
            <Group justify="space-between" gap="xs" wrap="nowrap">
              <Text size="sm" fw={600} truncate>{x.label}</Text>
              <Text size="xs" c="dimmed" className="shrink-0">{x.ln !== undefined ? t("{n1} learned from · {n2} scored", { n1: n(x.ln), n2: n(x.sn) }) : t("{n2} scored", { n2: n(x.sn) })}</Text>
            </Group>
            <Stack gap={3} mt={4}>
              {x.l !== undefined && <Bar share={x.l} color="var(--run-1)" />}
              <Bar share={x.s} color="var(--run-4)" />
            </Stack>
          </div>
        ))}
      </Stack>
      {many && <Text size="xs" c="dimmed">{t("The {n1} most common of {n2} answers.", { n1: 12, n2: n(shown.length) })}</Text>}
      <Key items={learned ? [["var(--run-1)", t("Examples it learned from")], ["var(--run-4)", t("Examples it was scored on")]] : [["var(--run-4)", t("Examples it was scored on")]]} />
    </Picture>
  );
}

export function Bar({ share, color }: { share: number; color: string }) {
  return (
    <div className="h-2.5 overflow-hidden rounded-full bg-[var(--mantine-color-default-hover)]">
      <span className="block h-full rounded-full" style={{ width: `${Math.max(share * 100, share > 0 ? 1 : 0)}%`, background: color }} />
    </div>
  );
}

// ---------------------------------------------------------------------
// Number models

function NumberPictures({ r }: { r: Report }) {
  const pts: Guess[] = r.points.map((p) => ({ real: p.real, guess: p.guess }));
  const sample = BigInt(pts.length) < r.examples;
  return (
    <>
      {sample && <Text size="sm" c="dimmed">{t("Drawn from {n1} of its {n2} guesses, picked at random.", { n1: n(pts.length), n2: n(r.examples) })}</Text>}
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="md">
        <Misses pts={pts} mae={r.mae} />
        <Close pts={pts} />
        <ByRange pts={pts} />
      </SimpleGrid>
    </>
  );
}

function Misses({ pts, mae }: { pts: Guess[]; mae: number }) {
  const off = pts.map((p) => p.guess - p.real);
  const rs = ranges(pts);
  const worst = worstRange(rs);
  const avg = lean(pts);
  const big = Math.max(...off.map(Math.abs), 1e-9);
  const gs = pts.map((p) => p.guess);
  let lo = Math.min(...gs), hi = Math.max(...gs);
  if (hi === lo) { lo -= 1; hi += 1; }
  const a = axes({ x: [lo, hi], y: [-big * 1.1, big * 1.1], xt: [0, 0.25, 0.5, 0.75, 1].map((s) => lo + s * (hi - lo)), yt: [-big, -big / 2, 0, big / 2, big], fx: short, fy: (v) => (v > 0 ? "+" : "") + short(v), xl: t("Its guess"), yl: t("Above 0 it guessed too high"), pr: 64 });
  // A side histogram of the misses, in 15 bars.
  const bars = 15, width = (2.2 * big) / bars;
  const hist = Array.from({ length: bars }, (_, b) => off.filter((d) => d >= -1.1 * big + b * width && (b === bars - 1 ? d <= 1.1 * big : d < -1.1 * big + (b + 1) * width)).length);
  const most = Math.max(...hist, 1);
  const way = worst && Math.abs(worst.lean) > worst.miss / 2 ? (worst.lean > 0 ? "high" : "low") : "";
  const vars = worst && { lo: number(worst.lo), hi: number(worst.hi), miss: number(worst.miss), all: number(mae) };
  const say = worst && vars
    ? way === "high" ? t("It misses most when the real answer is from {lo} to {hi}: off by about {miss} there, against {all} overall, mostly guessing too high.", vars)
      : way === "low" ? t("It misses most when the real answer is from {lo} to {hi}: off by about {miss} there, against {all} overall, mostly guessing too low.", vars)
        : t("It misses most when the real answer is from {lo} to {hi}: off by about {miss} there, against {all} overall.", vars)
    : Math.abs(avg) > mae / 4
      ? (avg > 0 ? t("On average it guesses about {n} too high.", { n: number(avg) }) : t("On average it guesses about {n} too low.", { n: number(-avg) }))
      : t("Its misses are even: about as often too high as too low, and about as big everywhere.");
  return (
    <Picture title={t("Where it misses")} say={say}>
      <Frame a={a} label={t("Misses against its guesses")}>
        <line x1={a.pl} x2={a.w - a.pr} y1={a.Y(0)} y2={a.Y(0)} stroke="var(--mantine-color-dimmed)" strokeDasharray="5 4" />
        {pts.map((p, i) => (
          <circle key={i} cx={a.X(p.guess)} cy={a.Y(p.guess - p.real)} r="3.5" fill={worst && p.real >= worst.lo && p.real <= worst.hi ? "var(--run-2)" : "var(--run-1)"} fillOpacity="0.6">
            <title>{t("Real {real}, guessed {guess}", { real: number(p.real), guess: number(p.guess) })}</title>
          </circle>
        ))}
        {hist.map((c, b) => {
          const top = a.Y(-1.1 * big + (b + 1) * width), bottom = a.Y(-1.1 * big + b * width);
          return <rect key={b} x={a.w - a.pr + 6} y={top} height={Math.max(bottom - top - 1, 1)} width={(c / most) * (a.pr - 10)} fill="var(--run-1)" fillOpacity="0.45" rx="1.5" />;
        })}
      </Frame>
      <Key items={worst ? [["var(--run-1)", t("One guess")], ["var(--run-2)", t("Where it misses most")]] : [["var(--run-1)", t("One guess")]]} />
    </Picture>
  );
}

function Close({ pts }: { pts: Guess[] }) {
  const c = closeness(pts);
  const far = c.at(-1)?.[0] ?? 1;
  const top = far > 0 ? far : 1;
  const a = axes({ x: [0, top], y: [0, 1], xt: [0, 0.25, 0.5, 0.75, 1].map((s) => s * top), yt: shares, fx: short, fy: (v) => pct(v), xl: t("Off by at most"), yl: t("Share of guesses") });
  const marks = [0.5, 0.8, 0.95].map((s) => [within(pts, s), s] as [number, number]);
  const line: [number, number][] = [[0, 0], ...c];
  return (
    <Picture title={t("How close it gets")} say={far === 0 ? t("Every guess was exactly right.") : t("Half its guesses are within {a}, 8 in 10 within {b}, and 19 in 20 within {c}.", { a: number(marks[0]![0]), b: number(marks[1]![0]), c: number(marks[2]![0]) })}>
      <Frame a={a} label={t("Share of guesses within each distance")}>
        <polygon points={a.path([...line, [c.at(-1)?.[0] ?? 0, 0]])} fill="var(--run-1)" fillOpacity="0.1" />
        <polyline points={a.path(line)} fill="none" stroke="var(--run-1)" strokeWidth="2.25" strokeLinejoin="round" />
        {far > 0 && marks.map(([v, s]) => (
          <g key={s}>
            <circle cx={a.X(v)} cy={a.Y(s)} r="4.5" fill="var(--run-1)" stroke="var(--mantine-color-body)" strokeWidth="2" />
            <text x={Math.min(a.X(v) + 8, a.w - 120)} y={a.Y(s) + 14} fontSize="11" fontWeight="600" fill="var(--mantine-color-dimmed)">{t("{pct} within {n}", { pct: pct(s), n: short(v) })}</text>
          </g>
        ))}
      </Frame>
    </Picture>
  );
}

function ByRange({ pts }: { pts: Guess[] }) {
  const rs = ranges(pts);
  if (rs.length < 2) return null;
  const worst = worstRange(rs);
  const most = Math.max(...rs.map((r) => r.miss), 1e-9);
  return (
    <Picture title={t("Misses by real answer")} say={worst ? t("It does worst when the real answer is from {lo} to {hi}. More examples like those would help most.", { lo: number(worst.lo), hi: number(worst.hi) }) : t("It misses by about as much across the whole range of answers.")}>
      <Stack gap={10}>
        {rs.map((r) => (
          <Group key={r.lo} gap="sm" wrap="nowrap">
            <Text size="sm" fw={600} w={130} className="shrink-0">{t("{lo} to {hi}", { lo: short(r.lo), hi: short(r.hi) })}</Text>
            <div className="flex-1"><Bar share={r.miss / most} color={r === worst ? "var(--run-2)" : "var(--run-1)"} /></div>
            <Text size="xs" c="dimmed" w={170} ta="right" className="shrink-0">{t("off by {n} · {n1} guesses", { n: number(r.miss), n1: n(r.count) })}</Text>
          </Group>
        ))}
      </Stack>
      <Text size="xs" c="dimmed">{t("Each row holds about the same number of guesses.")}</Text>
    </Picture>
  );
}
