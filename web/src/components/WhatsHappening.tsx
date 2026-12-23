import { Badge, Button, Card, Group, Paper, Progress, SimpleGrid, Stack, Table, Text, Title, UnstyledButton } from "@mantine/core";
import { useReducedMotion } from "@mantine/hooks";
import { IconCheck, IconPlayerPlay, IconRefresh } from "@tabler/icons-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";

import type { RunReport, RunStory, StoryNode, StoryTree } from "../api/gen/mimir/v1/training_pb";
import { kind } from "../lib/algorithms";
import { number } from "../lib/report";
import { scores, tiles } from "../lib/testscores";
import { GradePill } from "./TestScores";
import { t } from "../i18n";

// The six steps of teaching a table model, as the training page tells
// them.
const steps = () => [
  { title: t("Reading your data"), hint: t("The rows of your file") },
  { title: t("Checking it"), hint: t("What kind each column is") },
  { title: t("Setting rows aside"), hint: t("So the score is honest") },
  { title: t("Learning"), hint: t("How this kind of model learns") },
  { title: t("Scoring it on rows it never saw"), hint: t("How often it's right") },
  { title: t("Ready to use"), hint: t("What happened") },
];

// usePhase steps through n phases, one every ms, from the start each time
// key changes; with reduced motion it shows the last at once.
function usePhase(n: number, ms: number, key: unknown) {
  const reduce = useReducedMotion();
  const [p, setP] = useState(reduce ? n - 1 : 0);
  useEffect(() => {
    if (reduce) {
      setP(n - 1);
      return;
    }
    setP(0);
    let i = 0;
    const id = setInterval(() => {
      i++;
      setP(Math.min(i, n - 1));
      if (i >= n - 1) clearInterval(id);
    }, ms);
    return () => clearInterval(id);
  }, [n, ms, key, reduce]);
  return p;
}

const share = (x: number) => `${Math.round(x * 100)}%`;
const show = (v: number) => number(v, Math.abs(v) >= 100 ? 0 : 2);
// shown is a number the server sent as text, rounded for reading.
const readable = (x: string) => (x === "" || Number.isNaN(Number(x)) ? x : show(Number(x)));

// WhatsHappening shows, on a table run's page, the steps of teaching it
// with a moving picture of each, drawn from the run's own rows and model.
// While it runs, the steps follow the run; once done, any step replays.
export function WhatsHappening({ story, report, running, progress, family, number: num, onTry, onModel }: {
  story?: RunStory;
  report?: RunReport;
  running: boolean;
  // progress is how far the learning has gone, 0 to 100, while running.
  progress: number;
  family?: string;
  number: boolean;
  onTry?: () => void;
  onModel?: () => void;
}) {
  const done = !running && !!story;
  const now = running ? 3 : done ? 5 : 0;
  const [picked, setPicked] = useState<number | undefined>(undefined);
  const [replay, setReplay] = useState(0);
  const step = picked ?? now;
  const list = steps();
  const fam = story?.family || family || "";
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group justify="space-between" mb="sm" wrap="wrap" gap="xs">
        <Title order={3} fz="lg">{t("What's happening")}</Title>
        {done && <Button size="compact-sm" variant="subtle" leftSection={<IconRefresh size={14} />} onClick={() => { setPicked(0); setReplay((r) => r + 1); }}>{t("Play from the start")}</Button>}
      </Group>
      <div className="grid gap-4 md:grid-cols-[230px_1fr]">
        <Stack gap={4} component="ol" className="m-0 list-none p-0" aria-label={t("Steps")}>
          {list.map((s, i) => {
            const state = i < now || done ? "done" : i === now ? "now" : "todo";
            const can = done || i <= now;
            return (
              <li key={i}>
                <UnstyledButton disabled={!can} onClick={() => { setPicked(i); setReplay((r) => r + 1); }} aria-current={i === step ? "step" : undefined}
                  className={`flex w-full items-start gap-3 rounded-md px-2 py-1.5 text-left ${i === step ? "bg-[var(--mantine-color-teal-light)]" : can ? "hover:bg-[var(--mantine-color-default-hover)]" : ""}`}>
                  <span className={`mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-full text-xs font-semibold ${state === "done" ? "bg-[var(--mantine-color-teal-filled)] text-white" : state === "now" ? "border-2 border-[var(--mantine-color-teal-filled)]" : "border border-[var(--mantine-color-default-border)] text-[var(--mantine-color-dimmed)]"}`}>
                    {state === "done" ? <IconCheck size={14} /> : i + 1}
                  </span>
                  <span>
                    <Text size="sm" fw={600} c={state === "todo" ? "dimmed" : undefined}>{s.title}</Text>
                    <Text size="xs" c="dimmed">{s.hint}</Text>
                  </span>
                </UnstyledButton>
              </li>
            );
          })}
        </Stack>
        <Paper withBorder radius="md" p="md" className="min-w-0" aria-live="polite">
          <Text fw={600} mb="xs">{list[step]!.title}</Text>
          {!story ? <Waiting step={step} running={running} progress={progress} family={fam} num={num} />
            : step === 0 ? <Reading s={story} k={replay} />
            : step === 1 ? <Checking s={story} k={replay} />
            : step === 2 ? <Aside s={story} k={replay} />
            : step === 3 ? <Learning s={story} report={report} k={replay} />
            : step === 4 ? <Scoring s={story} report={report} k={replay} />
            : <Ready s={story} report={report} onTry={onTry} onModel={onModel} />}
        </Paper>
      </div>
    </Card>
  );
}

// Waiting is a step's picture before the run has kept its story: while it
// learns, what its kind does and how far it has gone.
function Waiting({ step, running, progress, family, num }: { step: number; running: boolean; progress: number; family: string; num: boolean }) {
  const k = kind(family, num);
  if (!running) return <Text size="sm" c="dimmed">{t("This run was taught before mimir kept its steps. Teach it again to see them.")}</Text>;
  return (
    <Stack gap="sm">
      {step === 3 && k ? <Text size="sm">{k.idea}</Text> : <Text size="sm" c="dimmed">{t("This step is done. Its picture shows once the model is ready.")}</Text>}
      {step === 3 && <Progress value={progress} animated size="lg" radius="xl" aria-label={t("Progress")} />}
      {step === 3 && k && <Text size="sm" c="dimmed">{t("Like this:")} {k.like}</Text>}
    </Stack>
  );
}

// Reading: the first rows slide in and the count runs up.
function Reading({ s, k }: { s: RunStory; k: number }) {
  const p = usePhase(s.examples.length + 2, 350, k);
  const total = Number(s.rows) + Number(s.kept);
  const answer = s.answer || t("Answer");
  return (
    <Stack gap="sm">
      <Text size="sm">{t("It reads every row of your file: {n} in all. The last column is the answer it learns to give.", { n: Math.round(total * Math.min(1, p / (s.examples.length + 1))).toLocaleString() })}</Text>
      <Table.ScrollContainer minWidth={320}>
        <Table fz="xs" withTableBorder verticalSpacing={4}>
          <Table.Thead>
            <Table.Tr>
              {s.columns.map((c) => <Table.Th key={c.name}>{c.name}</Table.Th>)}
              <Table.Th className="bg-[var(--mantine-color-teal-light)]">{answer}</Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {s.examples.map((e, i) => (
              <Table.Tr key={i} style={{ opacity: i < p ? 1 : 0, transform: i < p ? "none" : "translateY(-6px)", transition: "opacity .3s, transform .3s" }}>
                {e.cells.map((c, j) => <Table.Td key={j}>{c || "–"}</Table.Td>)}
                <Table.Td fw={600} className="bg-[var(--mantine-color-teal-light)]">{e.answer}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Stack>
  );
}

const kindWord = (k: string) => ({ number: t("number"), category: t("category"), yesno: t("yes or no"), text: t("text"), date: t("date"), key: t("code") } as Record<string, string>)[k] ?? k;

// Checking: each column gets its kind, then the answers' balance fills in.
function Checking({ s, k }: { s: RunStory; k: number }) {
  const p = usePhase(s.columns.length + 2, 250, k);
  const shown = p > s.columns.length;
  return (
    <Stack gap="sm">
      <Text size="sm">{t("It works out what kind each column is, because it reads numbers and categories differently.")}</Text>
      <Group gap={6}>
        {s.columns.map((c, i) => (
          <Badge key={c.name} variant="light" color={c.kind === "number" ? "blue" : "grape"} radius="sm" style={{ opacity: i < p ? 1 : 0.15, transition: "opacity .3s" }} className="normal-case">
            {c.name}: {kindWord(c.kind)}
          </Badge>
        ))}
      </Group>
      <div style={{ opacity: shown ? 1 : 0, transition: "opacity .4s" }}>
        {s.labels.length > 0 ? (
          <>
            <Text size="sm" fw={600} mb={4}>{t("How common each answer is")}</Text>
            <div className="flex h-4 overflow-hidden rounded-full" role="img" aria-label={s.labels.map((l, i) => `${l} ${share(s.shares[i] ?? 0)}`).join(", ")}>
              {s.labels.map((l, i) => <span key={l} style={{ width: shown ? share(s.shares[i] ?? 0) : "0%", background: i === s.focus ? "var(--mantine-color-orange-6)" : "var(--mantine-color-teal-5)", transition: "width .6s" }} />)}
            </div>
            <Group gap="md" mt={4}>
              {s.labels.map((l, i) => <Text key={l} size="xs">{t("{label}: {pct}", { label: l, pct: share(s.shares[i] ?? 0) })}</Text>)}
            </Group>
            {Math.min(...s.shares) < 0.2 && <Text size="xs" c="dimmed" mt={4}>{t("One answer is rare, so being right most of the time is easy. The score is judged against always giving the common answer.")}</Text>}
          </>
        ) : <Text size="sm">{t("The answer, {name}, is {mean} on average.", { name: s.answer, mean: show(s.mean) })}</Text>}
      </div>
    </Stack>
  );
}

// Aside: 100 dots, one in five moving to the box kept for scoring.
function Aside({ s, k }: { s: RunStory; k: number }) {
  const p = usePhase(2, 600, k);
  const all = Number(s.rows) + Number(s.kept);
  const kept = all > 0 ? Math.round((Number(s.kept) / all) * 100) : 0;
  return (
    <Stack gap="sm">
      <Text size="sm">
        {kept > 0 ? (s.keptBy ? t("It puts the latest {n} rows by {date} aside, never shows them while learning, and scores the model on them at the end. That's how you know how it does on rows it hasn't seen.", { n: Number(s.kept).toLocaleString(), date: s.keptBy }) : t("It puts {n} rows aside at random, never shows them while learning, and scores the model on them at the end. That's how you know how it does on rows it hasn't seen.", { n: Number(s.kept).toLocaleString() }))
          : t("Nothing was set aside, so the scores are on rows it learned from and will look better than they are.")}
      </Text>
      <SimpleGrid cols={2} spacing="sm">
        {[false, true].map((aside) => (
          <Paper key={String(aside)} withBorder p="xs" radius="md" bg={aside ? "var(--mantine-color-orange-light)" : undefined}>
            <Text size="xs" fw={600} mb={6}>{aside ? t("Kept aside for scoring: {n}", { n: Number(s.kept).toLocaleString() }) : t("To learn from: {n}", { n: Number(s.rows).toLocaleString() })}</Text>
            <div className="grid grid-cols-10 gap-1" aria-hidden="true">
              {Array.from({ length: aside ? kept : 100 }, (_, i) => {
                // One in five of the learning dots leaves for the box.
                const leaves = !aside && i % 5 === 4 && Math.floor(i / 5) < kept;
                const on = aside ? p > 0 : !(leaves && p > 0);
                return <span key={i} className="aspect-square rounded-full" style={{ background: aside || leaves ? "var(--mantine-color-orange-6)" : "var(--mantine-color-teal-5)", opacity: on ? 1 : 0.12, transform: on ? "none" : "scale(.6)", transition: "opacity .5s, transform .5s" }} />;
              })}
            </div>
          </Paper>
        ))}
      </SimpleGrid>
      <Text size="xs" c="dimmed">{t("Each dot is about 1 in 100 of your rows.")}</Text>
    </Stack>
  );
}

// Learning draws how the model's kind learned, from its real trees,
// weights, map or clues.
function Learning({ s, report, k }: { s: RunStory; report?: RunReport; k: number }) {
  const num = s.labels.length === 0;
  const m = report?.method;
  const info = kind(s.family, num);
  return (
    <Stack gap="sm">
      {m && m.trials.length > 0 && <Tried report={report!} num={num} k={k} />}
      {info && <Text size="sm">{m ? t("It kept {name}. This is how it learned:", { name: info.name }) : t("{name}: {idea}", { name: info.name, idea: info.idea })}</Text>}
      {s.family === "boost" && s.drawn.length > 0 ? <Boost s={s} k={k} />
        : s.family === "forest" && s.drawn.length > 0 ? <Forest s={s} k={k} />
        : s.family === "linear" && s.weights.length > 0 ? <Weights s={s} k={k} />
        : (s.family === "knn" || s.family === "svm") && s.map ? <MapPicture s={s} k={k} />
        : s.family === "bayes" && s.clues.length > 0 ? <Clues s={s} k={k} />
        : s.family === "stack" ? <Text size="sm" c="dimmed">{t("Several kinds answer together, each with a share of the say. The model's page shows the mix.")}</Text>
        : null}
    </Stack>
  );
}

// Tried shows each kind an automatic search tried filling its lane, the
// best marked.
function Tried({ report, num, k }: { report: RunReport; num: boolean; k: number }) {
  const m = report.method!;
  const best = new Map<string, number>();
  for (const tr of m.trials) if (!tr.failed) best.set(tr.kind, Math.max(best.get(tr.kind) ?? -Infinity, tr.plain));
  const rows = [...best.entries()].sort((a, b) => b[1] - a[1]);
  const p = usePhase(rows.length + 1, 400, k);
  const kept = new Set(m.parts.length > 0 ? m.parts.map((x) => x.kind) : [m.kind]);
  return (
    <Stack gap={6}>
      <Text size="sm">{t("It tried {n} kinds of model, each scored on rows it hadn't learned from.", { n: rows.length })}</Text>
      {rows.map(([fam, v], i) => (
        <Group key={fam} gap="sm" wrap="nowrap">
          <Text size="xs" w={150} truncate>{kind(fam, num)?.name ?? fam}</Text>
          <Progress className="flex-1" size="md" value={i < p ? Math.max(0, v) * 100 : 0} color={kept.has(fam) && p > rows.length - 1 ? "teal" : "gray"} transitionDuration={400} />
          <Text size="xs" w={40} ta="right" fw={600}>{i < p ? (num ? number(v, 2) : Math.round(v * 100)) : ""}</Text>
        </Group>
      ))}
    </Stack>
  );
}

// question is a tree node in words; yesLeft says "yes" goes left.
function question(n: StoryNode): { text: string; yesLeft: boolean } {
  if (n.in.length > 0) return { text: t("{column} is {values}?", { column: n.column, values: n.in.slice(0, 2).join(", ") + (n.in.length > 2 ? "…" : "") }), yesLeft: true };
  if (n.is === "empty") return { text: t("{column} is empty?", { column: n.column }), yesLeft: false };
  if (n.is) return { text: t("{column} is {value}?", { column: n.column, value: n.is }), yesLeft: false };
  const at = Math.abs(n.at - Math.round(n.at)) === 0.5 ? Math.floor(n.at) : number(n.at, 2);
  return { text: t("{column} {at} or less?", { column: n.column, at: String(at) }), yesLeft: true };
}

const leafText = (s: RunStory, n: StoryNode) => (s.labels.length > 0 ? t("{pct} {label}", { pct: share(n.value), label: s.labels[s.focus] ?? "" }) : t("about {v}", { v: show(n.value) }));

// pathTo is the nodes from the root to node end.
function pathTo(tr: StoryTree, end: number): number[] {
  const parent = new Map<number, number>();
  tr.nodes.forEach((n, i) => { if (n.left >= 0) { parent.set(n.left, i); parent.set(n.right, i); } });
  const out = [end];
  while (parent.has(out[0]!)) out.unshift(parent.get(out[0]!)!);
  return out;
}

// cut shortens text to n characters.
const cut = (x: string, n: number) => (x.length > n ? x.slice(0, n - 1) + "…" : x);

// condition is a tree node's question without its column.
function condition(n: StoryNode): string {
  if (n.in.length > 0) return t("is {values}?", { values: n.in.slice(0, 2).join(", ") + (n.in.length > 2 ? "…" : "") });
  if (n.is === "empty") return t("is empty?");
  if (n.is) return t("is {value}?", { value: n.is });
  const at = Math.abs(n.at - Math.round(n.at)) === 0.5 ? Math.floor(n.at) : number(n.at, 2);
  return t("{at} or less?", { at: String(at) });
}

// TreeSvg draws the top of a tree, the nodes on lit highlighted: each
// question as its column and condition, each end as its answer.
function TreeSvg({ s, tr, lit, small }: { s: RunStory; tr: StoryTree; lit: Set<number>; small?: boolean }) {
  // Ends get a slot each, left to right; a question sits above its ends.
  const pos = new Map<number, { x: number; d: number }>();
  let slot = 0;
  const place = (i: number, d: number): number => {
    const n = tr.nodes[i]!;
    if (n.left < 0) { pos.set(i, { x: slot++, d }); return pos.get(i)!.x; }
    const x = (place(n.left, d + 1) + place(n.right, d + 1)) / 2;
    pos.set(i, { x, d });
    return x;
  };
  place(0, 0);
  const W = small ? 84 : 120, H = small ? 58 : 74, fs = small ? 9 : 11, chars = Math.floor((W - 10) / (fs * 0.56));
  const depth = Math.max(...[...pos.values()].map((p) => p.d));
  const width = slot * W, height = (depth + 1) * H;
  const at = (i: number) => ({ x: pos.get(i)!.x * W + W / 2, y: pos.get(i)!.d * H + 20 });
  const yes = (i: number) => (tr.nodes[i]!.is ? tr.nodes[i]!.right : tr.nodes[i]!.left);
  return (
    <div className="overflow-x-auto" ref={(el) => { if (el && el.scrollLeft === 0) el.scrollLeft = (el.scrollWidth - el.clientWidth) / 2; }}>
    <svg viewBox={`0 0 ${width} ${height}`} className="w-full" style={{ maxHeight: small ? 170 : 320, minWidth: small ? undefined : Math.min(width * 0.75, 600) }} role="img" aria-label={question(tr.nodes[0]!).text}>
      {tr.nodes.map((n, i) => n.left >= 0 && [n.left, n.right].map((c) => {
        const on = lit.has(i) && lit.has(c);
        const a = at(i), b = at(c);
        return (
          <g key={`${i}-${c}`}>
            <line x1={a.x} y1={a.y} x2={b.x} y2={b.y} stroke={on ? "var(--mantine-color-orange-6)" : "var(--mantine-color-default-border)"} strokeWidth={on ? 3 : 1.5} style={{ transition: "stroke .3s" }} />
            {!small && <text x={(a.x + b.x) / 2 + (c === n.left ? -6 : 6)} y={(a.y + b.y) / 2} textAnchor={c === n.left ? "end" : "start"} fontSize={8.5} fill="var(--mantine-color-dimmed)">{c === yes(i) ? t("yes") : t("no")}</text>}
          </g>
        );
      }))}
      {tr.nodes.map((n, i) => {
        const { x, y } = at(i);
        const leaf = n.left < 0;
        const on = lit.has(i);
        const top = leaf ? leafText(s, n) : n.column;
        const bottom = leaf ? t("{n} rows", { n: Number(n.rows).toLocaleString() }) : condition(n);
        const w = W - 8, h = small ? 24 : 30;
        return (
          <g key={i}>
            <title>{leaf ? `${top}, ${bottom}` : `${n.column} ${condition(n)}`}</title>
            <rect x={x - w / 2} y={y - h / 2} width={w} height={h} rx={leaf ? h / 2 : 5} fill={on ? "var(--mantine-color-orange-light)" : leaf ? "var(--mantine-color-teal-light)" : "var(--mantine-color-body)"} stroke={on ? "var(--mantine-color-orange-6)" : "var(--mantine-color-default-border)"} style={{ transition: "fill .3s, stroke .3s" }} />
            <text x={x} y={y - 1} textAnchor="middle" fontSize={fs} fontWeight={600} fill="var(--mantine-color-text)">{cut(top, chars)}</text>
            <text x={x} y={y + fs} textAnchor="middle" fontSize={fs - 1} fill="var(--mantine-color-dimmed)">{cut(bottom, chars)}</text>
          </g>
        );
      })}
    </svg>
    </div>
  );
}

const guessText = (s: RunStory, g: number) => (s.labels.length > 0 ? t("{pct} {label}", { pct: share(g), label: s.labels[s.focus] ?? "" }) : show(g));
const right = (s: RunStory, e: RunStory["examples"][number]) => (s.labels.length > 0 ? (e.guess >= 0.5) === (e.answer === s.labels[s.focus]) : Math.abs(e.guess - Number(e.answer)) <= Math.max(0.1 * Math.abs(Number(e.answer)), 1e-9));

// Boost: tree 1, the examples rolling down it, then tree 2 and the sum.
function Boost({ s, k }: { s: RunStory; k: number }) {
  const n = s.examples.length;
  const p = usePhase(n + 3, 1100, k);
  const t1 = s.drawn[0]!, t2 = s.drawn[1];
  const ex = Math.min(p, n - 1);
  const onTree2 = p > n && t2;
  const tr = onTree2 ? t2 : t1;
  const lit = new Set(p < n + 2 ? pathTo(tr, tr.paths[ex] ?? 0) : []);
  return (
    <Stack gap="sm">
      <Text size="sm" fw={600}>{onTree2 ? t("Tree 2 of {n}: it looks at what tree 1 got wrong", { n: s.trees }) : t("Tree 1 of {n}, with your rows", { n: s.trees })}</Text>
      <TreeSvg s={s} tr={tr} lit={lit} />
      <Table fz="xs" verticalSpacing={2}>
        <Table.Thead>
          <Table.Tr><Table.Th>{s.columns.slice(0, 3).map((c) => c.name).join(" · ")}</Table.Th><Table.Th>{t("Real answer")}</Table.Th><Table.Th>{t("Its answer")}</Table.Th><Table.Th /></Table.Tr>
        </Table.Thead>
        <Table.Tbody>
          {s.examples.map((e, i) => (
            <Table.Tr key={i} bg={i === ex && p < n + 2 ? "var(--mantine-color-orange-light)" : undefined} style={{ opacity: i <= p ? 1 : 0.3 }}>
              <Table.Td>{e.cells.slice(0, 3).join(" · ")}</Table.Td>
              <Table.Td>{e.answer}</Table.Td>
              <Table.Td>{p >= n + 2 ? guessText(s, e.guess) : ""}</Table.Td>
              <Table.Td>{p >= n + 2 && (right(s, e) ? <Badge size="xs" color="teal" variant="light">{t("right")}</Badge> : <Badge size="xs" color="red" variant="light">{t("wrong")}</Badge>)}</Table.Td>
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
      {p >= n + 2 && <Text size="sm">{t("Each tree adds a small correction. Tree 1 + tree 2 + … + tree {n} together give the answers above.", { n: s.trees })}</Text>}
      <Noticed s={s} />
    </Stack>
  );
}

// Noticed says in words what the first tree's top questions found.
function Noticed({ s }: { s: RunStory }) {
  const tr = s.drawn[0];
  if (!tr || tr.nodes[0]!.left < 0) return null;
  const root = tr.nodes[0]!;
  const q = question(root);
  const yes = tr.nodes[q.yesLeft ? root.left : root.right]!, no = tr.nodes[q.yesLeft ? root.right : root.left]!;
  const say = (n: StoryNode) => (s.labels.length > 0 ? share(n.value) : show(n.value));
  return (
    <Paper withBorder p="xs" radius="md">
      <Text size="sm" fw={600}>{t("What it noticed first")}</Text>
      <Text size="sm">{s.labels.length > 0
        ? t("Asked \"{q}\": yes, {yes} are \"{label}\"; no, {no}. Of all rows, {all}.", { q: q.text, yes: say(yes), no: say(no), label: s.labels[s.focus] ?? "", all: say(root) })
        : t("Asked \"{q}\": yes, {answer} is about {yes} on average; no, about {no}.", { q: q.text, answer: s.answer, yes: say(yes), no: say(no) })}</Text>
    </Paper>
  );
}

// Forest: five trees side by side, one row dropping into each, and their
// votes.
function Forest({ s, k }: { s: RunStory; k: number }) {
  const trees = s.drawn;
  const p = usePhase(trees.length + 2, 900, k);
  const e = s.examples[0];
  const shown = Math.min(p, trees.length);
  return (
    <Stack gap="sm">
      {e && <Text size="sm">{t("One of your rows, {row}, drops into every tree. Each tree saw a random part of the rows and columns.", { row: e.cells.slice(0, 3).join(" · ") })}</Text>}
      <SimpleGrid cols={{ base: 1, xs: 2, lg: 3 }} spacing="xs">
        {trees.map((tr, i) => (
          <Paper key={i} withBorder p={4} radius="md" style={{ opacity: i < shown ? 1 : 0.35, transition: "opacity .3s" }}>
            <Text size="xs" c="dimmed" ta="center">{t("Tree {n}", { n: i + 1 })}</Text>
            <TreeSvg s={s} tr={tr} lit={new Set(i < shown ? pathTo(tr, tr.paths[0] ?? 0) : [])} small />
          </Paper>
        ))}
      </SimpleGrid>
      {s.labels.length > 0 ? (
        <Text size="sm" style={{ opacity: p > trees.length ? 1 : 0, transition: "opacity .4s" }}>{t("Each tree asks more questions below these. All {trees} trees vote, and together they give it a {pct} chance of \"{label}\". The real answer was {answer}.", { trees: s.trees, pct: share(e?.guess ?? 0), label: s.labels[s.focus] ?? "", answer: e?.answer ?? "" })}</Text>
      ) : <Text size="sm">{t("The trees' answers are averaged: all {trees} together say {v}.", { trees: s.trees, v: show(e?.guess ?? 0) })}</Text>}
    </Stack>
  );
}

// Weights: each column's pull settles, the biggest first.
function Weights({ s, k }: { s: RunStory; k: number }) {
  const p = usePhase(3, 700, k);
  const top = Math.max(...s.weights.map((w) => Math.abs(w.weight)), 1e-9);
  const num = s.labels.length === 0;
  return (
    <Stack gap={6}>
      <Text size="sm">{num ? t("Each column gets a weight. Bars to the right push {answer} up, to the left down.", { answer: s.answer }) : t("Each column gets a weight. Bars to the right make \"{label}\" more likely, to the left less.", { label: s.labels[s.focus] ?? "" })}</Text>
      {s.weights.map((w, i) => {
        const wob = p === 0 ? 0 : p === 1 ? (i % 2 ? 1.3 : 0.6) : 1;
        const width = (Math.abs(w.weight) / top) * 50 * wob;
        return (
          <div key={i} className="grid grid-cols-[minmax(0,190px)_1fr] items-center gap-2">
            <Text size="xs" truncate>{w.value ? t("{column} is {value}", { column: w.column, value: w.value }) : w.per ? t("{column}, per {per} more", { column: w.column, per: readable(w.per) }) : w.column}</Text>
            <div className="relative h-3 rounded bg-[var(--mantine-color-default-hover)]">
              <span className="absolute top-0 left-1/2 h-3 w-px bg-[var(--mantine-color-dimmed)]" />
              <span className="absolute top-0 h-3 rounded" style={{ left: w.weight >= 0 ? "50%" : `${50 - width}%`, width: `${width}%`, background: w.weight >= 0 ? "var(--mantine-color-orange-6)" : "var(--mantine-color-teal-6)", transition: "all .6s" }} />
            </div>
          </div>
        );
      })}
      <Text size="xs" c="dimmed">{num ? t("It adds up the pulls of a row's values to get its answer.") : t("It adds up the pulls of a row's values, then turns the total into a chance.")}</Text>
    </Stack>
  );
}

// MapPicture places rows on the two columns the model leans on most, and
// a new row among them.
function MapPicture({ s, k }: { s: RunStory; k: number }) {
  const m = s.map!;
  const p = usePhase(3, 900, k);
  const e = s.examples[0];
  const xs = m.points.map((q) => q.x), ys = m.points.map((q) => q.y);
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  const sx = (v: number) => 8 + ((v - x0) / (x1 - x0 || 1)) * 284, sy = (v: number) => 192 - ((v - y0) / (y1 - y0 || 1)) * 184;
  const cx = s.columns.findIndex((c) => c.name === m.x), cy = s.columns.findIndex((c) => c.name === m.y);
  const ex = e ? { x: Number(e.cells[cx]), y: Number(e.cells[cy]) } : undefined;
  const near = useMemo(() => {
    if (!ex) return [];
    const d = (q: { x: number; y: number }) => ((q.x - ex.x) / (x1 - x0 || 1)) ** 2 + ((q.y - ex.y) / (y1 - y0 || 1)) ** 2;
    return [...m.points].sort((a, b) => d(a) - d(b)).slice(1, 8);
  }, [m, ex?.x, ex?.y, x0, x1, y0, y1]);
  const num = s.labels.length === 0;
  const color = (a: number) => (num ? `color-mix(in srgb, var(--mantine-color-orange-6) ${Math.round(((a - Math.min(...m.points.map((q) => q.a))) / (Math.max(...m.points.map((q) => q.a)) - Math.min(...m.points.map((q) => q.a)) || 1)) * 100)}%, var(--mantine-color-teal-5))` : a >= 0.5 ? "var(--mantine-color-orange-6)" : "var(--mantine-color-teal-5)");
  return (
    <Stack gap="sm">
      <Text size="sm">{s.family === "knn" ? t("Every row it learned from is a dot. A new row gets the answer of the 7 most similar.") : t("Every row it learned from is a dot. It finds the border between the answers that leaves the widest gap, and a new row gets the answer of its side.")}</Text>
      <svg viewBox="0 0 300 200" className="w-full max-w-[520px]" role="img" aria-label={t("{x} across, {y} up", { x: m.x, y: m.y })}>
        <rect x={0} y={0} width={300} height={200} fill="none" stroke="var(--mantine-color-default-border)" />
        {m.points.map((q, i) => <circle key={i} cx={sx(q.x)} cy={sy(q.y)} r={3} fill={color(q.a)} opacity={0.75} />)}
        {ex && p >= 1 && s.family === "knn" && near.map((q, i) => <line key={i} x1={sx(ex.x)} y1={sy(ex.y)} x2={sx(q.x)} y2={sy(q.y)} stroke="var(--mantine-color-text)" strokeWidth={1} opacity={0.6} />)}
        {ex && <circle cx={sx(ex.x)} cy={sy(ex.y)} r={p >= 1 ? 6 : 0} fill="none" stroke="var(--mantine-color-text)" strokeWidth={2.5} style={{ transition: "r .4s" }} />}
      </svg>
      <Text size="xs" c="dimmed">{t("{x} across, {y} up. The model uses all your columns; these are the two it leans on most.", { x: m.x, y: m.y })}</Text>
      {e && p >= 2 && <Text size="sm">{t("The circled row, {row}: it says {guess}, and the real answer was {answer}.", { row: e.cells.slice(0, 3).join(" · "), guess: guessText(s, e.guess), answer: e.answer })}</Text>}
    </Stack>
  );
}

// Clues: from how common the answer is, each of a row's values is
// multiplied in, one at a time.
function Clues({ s, k }: { s: RunStory; k: number }) {
  const p = usePhase(s.clues.length + 2, 900, k);
  const base = s.shares[s.focus] ?? 0;
  const e = s.examples[0];
  const label = s.labels[s.focus] ?? "";
  let odds = base / Math.max(1 - base, 1e-9);
  const steps = s.clues.map((c) => { odds *= c.times; return odds / (1 + odds); });
  const shown = Math.min(p, s.clues.length);
  const now = shown === 0 ? base : steps[shown - 1]!;
  return (
    <Stack gap="sm">
      <Text size="sm">{t("It starts from how common \"{label}\" is: {pct} of the rows. Then each of a row's values is a clue that makes it more or less likely.", { label, pct: share(base) })}</Text>
      <Group gap="xs">
        {s.clues.map((c, i) => (
          <Paper key={i} withBorder p={6} radius="md" style={{ opacity: i < shown ? 1 : 0.3, transition: "opacity .3s" }} bg={i < shown ? (c.times >= 1 ? "var(--mantine-color-orange-light)" : "var(--mantine-color-teal-light)") : undefined}>
            <Text size="xs">{c.mean ? (c.above ? t("{column} {value}, above the usual {mean}", { column: c.column, value: readable(c.value), mean: readable(c.mean) }) : t("{column} {value}, below the usual {mean}", { column: c.column, value: readable(c.value), mean: readable(c.mean) })) : t("{column} is {value}", { column: c.column, value: c.value })}</Text>
            <Text size="sm" fw={700}>×{number(c.times, 2)}</Text>
          </Paper>
        ))}
      </Group>
      <div>
        <Text size="xs" mb={2}>{t("Chance of \"{label}\" for {row}", { label, row: e?.cells.slice(0, 3).join(" · ") ?? "" })}</Text>
        <Progress value={now * 100} color="orange" size="lg" transitionDuration={500} />
        <Text size="sm" fw={600} mt={2}>{share(now)}</Text>
      </div>
      {p > s.clues.length && e && <Text size="xs" c="dimmed">{t("The model reads every column, more carefully than these counts: it says {pct}.", { pct: share(e.guess) })}</Text>}
    </Stack>
  );
}

// Scoring: the kept-aside dots turn right or wrong, and the headline
// scores count up.
function Scoring({ s, report, k }: { s: RunStory; report?: RunReport; k: number }) {
  const p = usePhase(11, 180, k);
  const num = s.labels.length === 0;
  const rightShare = report ? (num ? report.within10 : report.accuracy) : 0;
  const list = report ? tiles(scores(report)) : [];
  const n = Math.round(rightShare * 100);
  return (
    <Stack gap="sm">
      <Text size="sm">{num ? t("It answers each row it never saw. Green dots were within 10% of the real number.") : t("It answers each row it never saw. Green dots were right, red ones wrong.")}</Text>
      <div className="grid max-w-[320px] grid-cols-10 gap-1" role="img" aria-label={t("{n} of 100", { n })}>
        {Array.from({ length: 100 }, (_, i) => {
          const done = i < p * 10;
          return <span key={i} className="aspect-square rounded-full" style={{ background: !done ? "var(--mantine-color-default-hover)" : i < n ? "var(--mantine-color-teal-5)" : "var(--mantine-color-red-5)", transition: "background .2s" }} />;
        })}
      </div>
      <SimpleGrid cols={{ base: 1, sm: 3 }} spacing="xs" style={{ opacity: p >= 10 ? 1 : 0, transition: "opacity .4s" }}>
        {list.map((sc) => (
          <Paper key={sc.id} withBorder p="xs" radius="md">
            <Text size="xs" c="dimmed">{sc.plain}</Text>
            <Group gap={6} justify="space-between" wrap="nowrap"><Text fw={700}>{sc.value}</Text>{sc.grade !== undefined && <GradePill grade={sc.grade} />}</Group>
            {sc.base && <Text size="xs" c="dimmed">{t("Doing nothing: {v}", { v: sc.base })}</Text>}
          </Paper>
        ))}
      </SimpleGrid>
    </Stack>
  );
}

// Ready sums up what happened.
function Ready({ s, report, onTry, onModel }: { s: RunStory; report?: RunReport; onTry?: () => void; onModel?: () => void }) {
  const num = s.labels.length === 0;
  const info = kind(s.family, num);
  const head = report ? tiles(scores(report))[0] : undefined;
  const lines: ReactNode[] = [
    t("Read {n} rows with {cols} columns.", { n: (Number(s.rows) + Number(s.kept)).toLocaleString(), cols: s.columns.length }),
    num ? t("The answer, {name}, is {mean} on average.", { name: s.answer, mean: show(s.mean) }) : t("Answers: {list}.", { list: s.labels.map((l, i) => `${l} ${share(s.shares[i] ?? 0)}`).join(", ") }),
    t("Learned from {n} rows and kept {kept} aside.", { n: Number(s.rows).toLocaleString(), kept: Number(s.kept).toLocaleString() }),
    info ? (s.trees > 0 ? t("{name}, with {n} trees.", { name: info.name, n: s.trees.toLocaleString() }) : t("{name}.", { name: info.name })) : "",
    head ? t("On rows it never saw: {plain} {value}.", { plain: head.plain, value: head.value }) : "",
  ].filter(Boolean);
  return (
    <Stack gap="sm">
      <Stack gap={4} component="ol" className="m-0 pl-5">
        {lines.map((l, i) => <Text key={i} size="sm" component="li">{l}</Text>)}
      </Stack>
      <Group gap="xs">
        {onTry && <Button leftSection={<IconPlayerPlay size={16} />} onClick={onTry}>{t("Try it with one row")}</Button>}
        {onModel && <Button variant="default" onClick={onModel}>{t("See the model")}</Button>}
      </Group>
    </Stack>
  );
}
