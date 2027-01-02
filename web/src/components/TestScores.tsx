import { Alert, Badge, Card, Drawer, Group, Paper, Progress, SimpleGrid, Stack, Table, Text, Title, UnstyledButton } from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconBulb, IconCircleCheck, IconHelpCircle, IconLock, IconPointFilled, IconCheck, IconUser, IconUserExclamation } from "@tabler/icons-react";
import { useState, type ReactNode } from "react";

import type { RunReport } from "../api/gen/mimir/v1/training_pb";
import { type Grade, gradeColor, gradeWord, overall, positive, usual } from "../lib/grade";
import { number } from "../lib/report";
import { pct, type Score, type ScoreId, scores, tiles } from "../lib/testscores";
import { verdict } from "../lib/verdict";
import { t } from "../i18n";

// GradePill is a grade in one word, with a dot, on one line.
export function GradePill({ grade, size = "sm" }: { grade: Grade; size?: "sm" | "md" | "lg" }) {
  return (
    <Badge color={gradeColor(grade)} variant={grade === 4 ? "filled" : "light"} size={size} radius="xl" className="whitespace-nowrap" styles={{ root: { flexShrink: 0, minWidth: "max-content" }, label: { overflow: "visible" } }}
      leftSection={<span aria-hidden="true" className="inline-block size-1.5 rounded-full bg-current" />}>
      {gradeWord(grade)}
    </Badge>
  );
}

// VerdictCard answers "Is this model good enough?" for any kind of model
// with scores: one word on a five-step scale, what that means in plain
// words, how sure that is, and what to do next.
export function VerdictCard({ report: r }: { report: RunReport }) {
  const o = overall(r);
  if (!o) return null;
  const v = verdict(r);
  const g = o.grade;
  const color = gradeColor(g);
  const head = g >= 3
    ? t("Yes, it's good enough to use.")
    : g === 2
      ? t("Maybe. It's better than guessing, but check its answers.")
      : g === 1
        ? t("Not yet. It's only a little better than guessing.")
        : t("No. It does no better than guessing.");
  const lines = plainLines(r);
  const next: [string, string][] = [];
  if (g >= 3) next.push([t("Use it"), r.kind === "number" ? t("Good for a first answer. Check unusual cases by hand: the biggest misses are under Look closer.") : t("Its answers are worth acting on. Look closer shows where it still goes wrong.")]);
  if (v?.next) next.push([g >= 3 ? t("To do even better") : t("What would help most"), v.next]);
  if (o.few) next.push([t("Add more examples"), t("Only {n} were kept aside to check it. More rows make the verdict surer.", { n: r.examples.toLocaleString() })]);
  if (next.length === 0 && g < 3) next.push([t("Add more examples"), t("More rows, or columns that say more about the answer, usually help most.")]);
  return (
    <Card withBorder padding="lg" style={{ borderColor: `var(--mantine-color-${color}-6)`, borderWidth: 2 }}>
      <Text size="xs" fw={700} tt="uppercase" c="dimmed">{t("Is this model good enough?")}</Text>
      <Group gap="sm" mt={8} wrap="wrap" align="center">
        <Badge size="xl" radius="md" color={color} variant="filled" className="whitespace-nowrap" leftSection={g >= 3 ? <IconCircleCheck size={18} /> : g === 2 ? <IconAlertCircle size={18} /> : <IconAlertTriangle size={18} />}>
          {gradeWord(g)}
        </Badge>
        <Title order={3} fz="lg" className="min-w-0" style={{ flex: "1 1 200px" }}>{v && g < 3 && v.level !== "good" ? v.title : head}</Title>
      </Group>
      <Gauge grade={g} />
      <SimpleGrid cols={{ base: 1, md: 2 }} spacing="xl" mt="md">
        <div>
          <Text size="xs" fw={700} tt="uppercase" c="dimmed" mb={6}>{t("In plain words")}</Text>
          <Stack gap={6}>
            {lines.map((l, i) => (
              <Group key={i} gap={8} wrap="nowrap" align="flex-start">
                {g >= 3 ? <IconCheck size={16} className="mt-0.5 shrink-0 text-[var(--mantine-color-teal-6)]" /> : <IconPointFilled size={16} className="mt-0.5 shrink-0 text-[var(--mantine-color-dimmed)]" />}
                <Text size="sm">{l}</Text>
              </Group>
            ))}
          </Stack>
          <Group gap={6} mt="sm" wrap="nowrap" align="flex-start">
            <IconLock size={14} className="mt-0.5 shrink-0 text-[var(--mantine-color-dimmed)]" />
            <Text size="xs" c="dimmed">{checked(r, o.few)}</Text>
          </Group>
          {o.gap !== undefined && (
            <Alert mt="sm" color="orange" variant="light" icon={<IconAlertTriangle size={18} />} title={t("It may have learned its examples by heart")}>
              <Text size="sm">{t("It scores {gap} points better on the rows it learned from than on new ones. A small gap is normal; this one means it may do worse in use than it looks. Fewer settings, or more rows, usually help.", { gap: Math.round(o.gap * 100) })}</Text>
            </Alert>
          )}
        </div>
        <div>
          <Text size="xs" fw={700} tt="uppercase" c="dimmed" mb={6}>{t("What to do next")}</Text>
          <Stack gap={8}>
            {next.map(([a, b]) => (
              <Paper key={a} withBorder p="sm" radius="md">
                <Text size="sm" fw={700}>{a}</Text>
                <Text size="sm" c="dimmed">{b}</Text>
              </Paper>
            ))}
          </Stack>
        </div>
      </SimpleGrid>
      <Text size="xs" c="dimmed" mt="md">{t("The verdict compares it with doing nothing: always giving the usual answer, or the average. All the numbers are below.")}</Text>
    </Card>
  );
}

function Gauge({ grade }: { grade: Grade }) {
  return (
    <div className="mt-3 grid gap-1" style={{ gridTemplateColumns: "repeat(auto-fit, minmax(84px, 1fr))" }} role="img" aria-label={t("Verdict: {word}", { word: gradeWord(grade) })}>
      {([0, 1, 2, 3, 4] as Grade[]).map((g) => (
        <div key={g} className="flex items-center justify-center rounded px-1 py-1 text-center text-[10px] font-semibold leading-tight sm:text-[11px]"
          style={g === grade
            ? { background: `var(--mantine-color-${gradeColor(g)}-6)`, color: "white" }
            : { background: "var(--mantine-color-default-hover)", color: "var(--mantine-color-dimmed)" }}>
          {gradeWord(g)}
        </div>
      ))}
    </div>
  );
}

function checked(r: RunReport, few: boolean): string {
  if (r.onTraining) return t("Checked on the {n} examples it learned from, since none were kept aside. Scores on new examples will likely be lower.", { n: r.examples.toLocaleString() });
  const n = r.examples.toLocaleString();
  const range = r.kind === "number" && r.maeHigh > 0
    ? t(" On new examples it will likely be off by {low} to {high}.", { low: number(r.maeLow), high: number(r.maeHigh) })
    : (r.kind === "class" || r.kind === "ranked") && r.accuracyHigh > 0
      ? t(" On new examples it will likely get {low} to {high} right.", { low: pct(r.accuracyLow, 0), high: pct(r.accuracyHigh, 0) })
      : "";
  return few
    ? t("Checked on {n} examples it never saw. That's few, so the real score could be quite different.{range}", { n, range })
    : t("Checked on {n} examples it never saw.{range}", { n, range });
}

// plainLines are the run's main scores said as plainly as possible.
function plainLines(r: RunReport): string[] {
  const out: string[] = [];
  switch (r.kind) {
    case "number":
      out.push(r.baseMae > 0
        ? t("It's usually off by {mae}. Just guessing the average is off by {base}.", { mae: number(r.mae), base: number(r.baseMae) })
        : t("It's usually off by {mae}.", { mae: number(r.mae) }));
      out.push(t("{n} in 100 answers land within 10% of the real number.", { n: Math.round(r.within10 * 100) }));
      if (r.r2 > 0) out.push(t("It removes {pct}% of the miss you'd get by guessing the average.", { pct: Math.round(r.r2 * 100) }));
      else out.push(t("It misses more than guessing the average would."));
      break;
    case "class":
    case "ranked": {
      const p = positive(r);
      const u = usual(r);
      if (p >= 0) {
        const c = r.classes[p]!;
        out.push(t("When the real answer is \"{label}\", it gets it right {n} times out of 10.", { label: c.label, n: Math.round(c.recall * 10) }));
        out.push(t("When it answers \"{label}\", it is right {n} times out of 10.", { label: c.label, n: Math.round(c.precision * 10) }));
        if (r.auc > 0) out.push(t("It ranks a \"{label}\" above another {n} times in 100, where a coin toss gets 50.", { label: c.label, n: Math.round(r.auc * 100) }));
      } else {
        out.push(t("It gets {n} of 100 right.", { n: Math.round(r.accuracy * 100) }));
        if (u.label) out.push(t("Always saying \"{label}\" would get {n} of 100 right.", { label: u.label, n: Math.round(u.share * 100) }));
        if (r.kind === "ranked" && r.hitAt.length > 0) out.push(t("The right one is in its first {k} suggestions {n} times in 100.", { k: r.k, n: Math.round((r.hitAt.at(-1) ?? 0) * 100) }));
      }
      break;
    }
    default: {
      const v = verdict(r);
      if (v?.body) out.push(v.body);
      else if (v?.title) out.push(v.title);
    }
  }
  return out;
}

// ScoresCard shows a run's test scores: the three that matter most big,
// what it said against what happened for a yes/no model, and every score
// with its grade and a "?" that explains it.
export function ScoresCard({ report: r }: { report: RunReport }) {
  const list = scores(r);
  const [open, setOpen] = useState<Score>();
  if (list.length === 0) return null;
  const top = tiles(list);
  const hasLearned = list.some((s) => s.learned);
  const hasBase = list.some((s) => s.base);
  const baseName = r.kind === "number" ? t("Guessing the average") : r.kind === "text" ? t("Before this run") : r.kind === "boxes" ? "" : t("Doing nothing");
  return (
    <Stack gap="md">
      <SimpleGrid cols={{ base: 1, sm: top.length }} spacing="sm">
        {top.map((s) => <Tile key={s.id} s={s} r={r} onOpen={() => setOpen(s)} />)}
      </SimpleGrid>
      {positive(r) >= 0 && r.confusion.length === 2 && <YesNoTable r={r} />}
      <Table.ScrollContainer minWidth={340}>
        <Table verticalSpacing="xs" fz="sm" highlightOnHover>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>{t("Score")}</Table.Th>
              <Table.Th>{r.onTraining ? t("On rows it learned from") : t("On test rows")}</Table.Th>
              <Table.Th>{t("Verdict")}</Table.Th>
              {hasLearned && <Table.Th visibleFrom="sm">{t("On learning rows")}</Table.Th>}
              {hasBase && baseName && <Table.Th visibleFrom="sm">{baseName}</Table.Th>}
              <Table.Th visibleFrom="md">{t("What it means")}</Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {list.map((s) => (
              <Table.Tr key={s.id}>
                <Table.Td>
                  <UnstyledButton onClick={() => setOpen(s)} className="text-left">
                    <Group gap={4} wrap="nowrap">
                      <Text size="sm" fw={600}>{s.plain}</Text>
                      <IconHelpCircle size={15} className="shrink-0 text-[var(--mantine-color-dimmed)]" aria-label={t("What this score means")} />
                    </Group>
                    <Text size="xs" c="dimmed" ff="monospace">{s.tech}</Text>
                  </UnstyledButton>
                </Table.Td>
                <Table.Td className="whitespace-nowrap font-semibold">{s.value}</Table.Td>
                <Table.Td className="whitespace-nowrap">
                  {s.grade !== undefined ? <GradePill grade={s.grade} /> : <Text size="xs" c="dimmed">{t("for comparing")}</Text>}
                  {s.warn && <Text size="xs" c="orange" mt={2}>{t("read the warning")}</Text>}
                </Table.Td>
                {hasLearned && <Table.Td visibleFrom="sm" c="dimmed" className="whitespace-nowrap">{s.learned ?? "–"}</Table.Td>}
                {hasBase && baseName && <Table.Td visibleFrom="sm" c="dimmed" className="whitespace-nowrap">{s.base ?? "–"}</Table.Td>}
                <Table.Td visibleFrom="md"><Text size="xs" c="dimmed">{s.warn ?? s.means}</Text></Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
      {r.taught && !r.onTraining && !overall(r)?.gap && <Taught r={r} />}
      <ScoreDrawer r={r} s={open} onClose={() => setOpen(undefined)} />
    </Stack>
  );
}

function Taught({ r }: { r: RunReport }) {
  const tl = r.taught!;
  const [test, learned, name] = r.kind === "number" ? [r.r2, tl.r2, "R²"] : [r.accuracy, tl.accuracy, t("right answers")];
  const fmt = (x: number) => (r.kind === "number" ? number(x, 2) : pct(x, 0));
  const gap = learned - test;
  return (
    <Alert color={gap > 0.1 ? "orange" : "blue"} variant="light" icon={gap > 0.1 ? <IconAlertTriangle size={18} /> : <IconBulb size={18} />}>
      <Text size="sm">
        {gap > 0.1
          ? t("It scores much better on the rows it learned from ({name} {learned}) than on test rows ({test}). It may have learned its examples by heart rather than the patterns in them.", { name, learned: fmt(learned), test: fmt(test) })
          : t("Rows it learned from score about the same as test rows ({name} {learned} against {test}), so it learned patterns rather than its examples by heart.", { name, learned: fmt(learned), test: fmt(test) })}
      </Text>
    </Alert>
  );
}

function Tile({ s, r, onOpen }: { s: Score; r: RunReport; onOpen: () => void }) {
  const bars = tileBars(s, r);
  return (
    <Paper withBorder p="md" radius="md">
      <Group justify="space-between" wrap="nowrap" gap={4}>
        <Text size="xs" c="dimmed" ff="monospace">{s.tech}</Text>
        {s.grade !== undefined && <GradePill grade={s.grade} />}
      </Group>
      <Text fz={26} fw={700} lh={1.2} mt={4}>{s.value}</Text>
      <UnstyledButton onClick={onOpen}>
        <Group gap={4} wrap="nowrap"><Text size="sm">{s.plain}</Text><IconHelpCircle size={15} className="shrink-0 text-[var(--mantine-color-dimmed)]" /></Group>
      </UnstyledButton>
      {bars && (
        <Stack gap={4} mt="sm">
          {bars.map(([name, v, dim]) => (
            <Group key={name} gap={8} wrap="nowrap">
              <Text size="xs" c="dimmed" w={110} className="shrink-0 truncate">{name}</Text>
              <Progress value={Math.max(0, Math.min(100, v * 100))} color={dim ? "gray" : "teal"} className="flex-1" size="sm" />
            </Group>
          ))}
        </Stack>
      )}
    </Paper>
  );
}

// tileBars are a tile's two bars, this model and doing nothing, on one
// scale; none when there is nothing to compare with.
function tileBars(s: Score, r: RunReport): [string, number, boolean][] | undefined {
  const me = t("this model");
  switch (s.id) {
    case "mae":
      return r.baseMae > 0 ? [[me, r.mae / Math.max(r.mae, r.baseMae), false], [t("guess the average"), r.baseMae / Math.max(r.mae, r.baseMae), true]] : undefined;
    case "r2":
      return [[me, r.r2, false], [t("guess the average"), 0, true]];
    case "within10":
      return r.baseMae > 0 ? [[me, r.within10, false], [t("guess the average"), r.baseWithin10, true]] : undefined;
    case "accuracy": {
      const u = usual(r);
      return u.label ? [[me, r.accuracy, false], [t("always \"{label}\"", { label: u.label }), u.share, true]] : undefined;
    }
    case "recall":
      return [[me, r.classes[positive(r)]!.recall, false], [t("always \"{label}\"", { label: usual(r).label }), 0, true]];
    case "balanced":
      return [[me, r.balancedAccuracy, false], [t("always one answer"), 1 / Math.max(r.classes.length, 1), true]];
    case "auc":
      return [[me, r.auc, false], [t("a coin toss"), 0.5, true]];
    case "hitAt":
      return [[me, r.hitAt.at(-1) ?? 0, false]];
  }
  return undefined;
}

// counts are a two-label model's answers against what really happened,
// for the label people want to catch.
function counts(r: RunReport) {
  const p = positive(r), n = 1 - p;
  const c = r.confusion;
  const at = (i: number, j: number) => Number(c[i]?.counts[j] ?? 0n);
  return { pos: r.classes[p]!.label, neg: r.classes[n]!.label, tp: at(p, p), fn: at(p, n), fp: at(n, p), tn: at(n, n) };
}

type Cell = "tp" | "fp" | "fn" | "tn";

function YesNoTable({ r, lit }: { r: RunReport; lit?: Cell[] }) {
  const k = counts(r);
  const cell = (id: Cell, n: number, word: string, tone: string) => (
    <div className="rounded-md px-2 py-2 text-center"
      style={{ background: `var(--mantine-color-${tone}-light)`, opacity: lit && !lit.includes(id) ? 0.45 : 1, outline: lit?.includes(id) ? `2px solid var(--mantine-color-${tone}-6)` : undefined }}>
      <div className="text-lg font-bold">{n.toLocaleString()}</div>
      <div className="text-xs">{word}</div>
    </div>
  );
  return (
    <Paper withBorder p="md" radius="md">
      <Text size="sm" fw={600} mb="xs">{t("What it said, against what really happened")}</Text>
      <div className="grid max-w-md grid-cols-[auto_1fr_1fr] items-center gap-1.5 text-xs">
        <div />
        <div className="text-center text-[var(--mantine-color-dimmed)]">{t("really \"{label}\"", { label: k.pos })}</div>
        <div className="text-center text-[var(--mantine-color-dimmed)]">{t("really \"{label}\"", { label: k.neg })}</div>
        <div className="pr-2 text-right text-[var(--mantine-color-dimmed)]">{t("said \"{label}\"", { label: k.pos })}</div>
        {cell("tp", k.tp, t("caught"), "teal")}
        {cell("fp", k.fp, t("false alarm"), "orange")}
        <div className="pr-2 text-right text-[var(--mantine-color-dimmed)]">{t("said \"{label}\"", { label: k.neg })}</div>
        {cell("fn", k.fn, t("missed"), "red")}
        {cell("tn", k.tn, t("right"), "teal")}
      </div>
      <Text size="xs" c="dimmed" mt="xs">{t("Out of the {n} examples kept aside. Moving the line it says \"{label}\" at trades catches for false alarms: try it under Look closer.", { n: r.examples.toLocaleString(), label: k.pos })}</Text>
    </Paper>
  );
}

// ScoreDrawer explains one score in six parts, always in the same order:
// the question it answers, the verdict, how it is worked out on the run's
// own examples, a picture, an everyday comparison, and the one way people
// misread it. The technical name comes last, in small text.
function ScoreDrawer({ r, s, onClose }: { r: RunReport; s?: Score; onClose: () => void }) {
  const e = s ? explain(s.id, r) : undefined;
  return (
    <Drawer opened={!!s} onClose={onClose} position="right" size="lg" title={<Text size="xs" fw={700} tt="uppercase" c="dimmed">{t("What this score means")}</Text>}>
      {s && e && (
        <Stack gap="md">
          <div>
            <Text size="xs" c="dimmed">{s.tech} · {s.plain}</Text>
            <Title order={3} fz="xl" mt={4}>{e.question}</Title>
          </div>
          <Group gap="sm" wrap="wrap">
            {s.grade !== undefined ? <GradePill grade={s.grade} size="lg" /> : <Badge variant="default" size="lg">{t("for comparing")}</Badge>}
            <Text fz={26} fw={700}>{s.value}</Text>
            {s.base && <Text size="sm" c="dimmed">{t("against {base} for doing nothing", { base: s.base })}</Text>}
          </Group>
          {e.picture && <Part title={t("The picture")}>{e.picture}</Part>}
          {e.worked && <Part title={t("Worked out on your examples")}>{e.worked}</Part>}
          {e.read && <Part title={t("How to read it")}><Text size="sm">{e.read}</Text></Part>}
          {e.like && <Alert color="blue" variant="light" icon={<IconBulb size={18} />}><Text size="sm"><b>{t("Like this:")}</b> {e.like}</Text></Alert>}
          <Alert color="orange" variant="light" icon={<IconAlertTriangle size={18} />}><Text size="sm"><b>{t("Watch out:")}</b> {e.watch}</Text></Alert>
          <Text size="xs" c="dimmed"><b>{t("For data scientists:")}</b> {e.tech}</Text>
        </Stack>
      )}
    </Drawer>
  );
}

function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div>
      <Text size="xs" fw={700} tt="uppercase" c="dimmed" mb={6}>{title}</Text>
      {children}
    </div>
  );
}

type Explained = { question: string; worked?: ReactNode; picture?: ReactNode; read?: string; like?: string; watch: string; tech: string };

// sample is three of the run's own test answers, for working a score out.
function sample(r: RunReport) {
  const pts = r.points.filter((p) => p.real !== 0);
  return (pts.length >= 3 ? pts : r.points).slice(0, 3);
}

function PointsTable({ r, head, cell }: { r: RunReport; head: string; cell: (real: number, guess: number) => string }) {
  return (
    <Table fz="sm" verticalSpacing={4} withTableBorder>
      <Table.Thead><Table.Tr><Table.Th>{t("Real")}</Table.Th><Table.Th>{t("Its guess")}</Table.Th><Table.Th>{head}</Table.Th></Table.Tr></Table.Thead>
      <Table.Tbody>
        {sample(r).map((p, i) => (
          <Table.Tr key={i}><Table.Td>{number(p.real)}</Table.Td><Table.Td>{number(p.guess)}</Table.Td><Table.Td>{cell(p.real, p.guess)}</Table.Td></Table.Tr>
        ))}
      </Table.Tbody>
    </Table>
  );
}

function TwoBars({ me, base, label }: { me: number; base: number; label: string }) {
  const share = base > 0 ? Math.max(0, Math.min(1, me / base)) : 0;
  return (
    <Stack gap={6}>
      <Group gap={8} wrap="nowrap"><Text size="xs" w={130} className="shrink-0">{t("Guess the average")}</Text><div className="h-5 flex-1 rounded bg-[var(--mantine-color-gray-5)]" /></Group>
      <Group gap={8} wrap="nowrap">
        <Text size="xs" w={130} className="shrink-0">{t("This model")}</Text>
        <div className="relative h-5 flex-1 rounded border border-dashed border-[var(--mantine-color-teal-6)]">
          <div className="absolute inset-y-0 left-0 rounded bg-[var(--mantine-color-teal-6)]" style={{ width: `${share * 100}%` }} />
          <span className="absolute inset-0 flex items-center justify-center text-xs font-bold">{label}</span>
        </div>
      </Group>
    </Stack>
  );
}

function People({ hit, of = 10 }: { hit: number; of?: number }) {
  return (
    <Group gap={4} wrap="wrap">
      {Array.from({ length: of }, (_, i) => i < hit
        ? <IconUserExclamation key={i} size={26} className="text-[var(--mantine-color-orange-6)]" />
        : <IconUser key={i} size={26} className="text-[var(--mantine-color-dimmed)]" />)}
    </Group>
  );
}

function explain(id: ScoreId, r: RunReport): Explained {
  const n = r.examples.toLocaleString();
  const yes = positive(r) >= 0 && r.confusion.length === 2 ? counts(r) : undefined;
  switch (id) {
    case "mae":
      return {
        question: t("On a typical example, how far is its guess from the real number?"),
        worked: r.points.length > 0 && <Stack gap={6}><PointsTable r={r} head={t("Off by")} cell={(a, b) => number(Math.abs(a - b))} /><Text size="sm">{t("Do this for all {n} examples, ignoring whether it guessed too high or too low, and take the average: {mae}.", { n, mae: number(r.mae) })}</Text></Stack>,
        like: t("A friend who guesses prices at an auction and is usually about this far out, sometimes over and sometimes under."),
        watch: t("\"Usually\" is an average. Some answers are much further off (see RMSE). It also doesn't say whether it guesses too high or too low more often."),
        tech: t("mean absolute error, the average of |real − guess|."),
      };
    case "rmse":
    case "mse":
      return {
        question: id === "rmse" ? t("Like MAE, but how much do a few big misses hurt?") : t("The number the model is trained to bring down."),
        worked: r.points.length > 0 && <Stack gap={6}><PointsTable r={r} head={t("Miss, squared")} cell={(a, b) => number((a - b) ** 2)} /><Text size="sm">{t("Square each miss, average them over all {n} examples ({mse}), then take the square root: {rmse}.", { n, mse: number(r.rmse ** 2), rmse: number(r.rmse) })}</Text></Stack>,
        like: id === "rmse" ? t("A delivery service where being 2 hours late is far worse than being 10 minutes late twice.") : undefined,
        watch: id === "rmse"
          ? t("RMSE is always at least as big as MAE. When it's much bigger, say twice as big, a few answers are badly off. Look at the biggest misses under Look closer.")
          : t("Its unit is squared, so it can't be compared with the answers themselves. Use RMSE for that. A lower MSE always means a lower RMSE."),
        tech: id === "rmse" ? t("root mean squared error, √(average of (real − guess)²).") : t("mean squared error, the average of (real − guess)²."),
      };
    case "r2": {
      const base = r.baseRmse ** 2, me = r.rmse ** 2;
      return {
        question: t("How much better is it than just guessing the average every time?"),
        picture: base > 0 && <TwoBars me={me} base={base} label={r.r2 > 0 ? t("{pct}% of the miss is gone", { pct: Math.round(r.r2 * 100) }) : t("no better than the average")} />,
        worked: base > 0 && <Text size="sm">{t("Over all {n} examples, guessing the average misses {base} on average (squared), this model {me}. {me2} ÷ {base2} = {left} of the miss is left, so it explains 1 − {left2} = {r2}.", { n, base: number(base), me: number(me), me2: number(me), base2: number(base), left: number(me / base, 2), left2: number(me / base, 2), r2: number(r.r2, 2) })}</Text>,
        read: t("1 is perfect. 0 is no better than guessing the average. Below 0 is worse than guessing the average."),
        like: t("A weather forecaster compared with someone who says \"the usual for December\" every day. R² is how much of that person's error the forecaster gets rid of."),
        watch: t("R² isn't the share of right answers. It can be high while many answers are still more than 10% off: see Close answers."),
        tech: t("coefficient of determination, 1 − SS_res / SS_tot, on the examples kept aside."),
      };
    }
    case "mape":
      return {
        question: t("On a typical example, how far off is it, as a share of the real number?"),
        worked: r.points.length > 0 && <Stack gap={6}><PointsTable r={r} head={t("Off by, as a share")} cell={(a, b) => (a !== 0 ? pct(Math.abs(a - b) / Math.abs(a)) : "–")} /><Text size="sm">{t("The average over all {n} examples is {mape}.", { n, mape: pct(r.mape) })}</Text></Stack>,
        watch: t("Small real numbers weigh heavily: 1 off on a real 5 is 20%. It is left out when some real answers are 0, because you can't divide by 0."),
        tech: t("mean absolute percentage error."),
      };
    case "within10":
      return {
        question: t("For how many examples is it within 10% of the real number?"),
        worked: r.points.length > 0 && <Stack gap={6}><PointsTable r={r} head={t("Within 10%?")} cell={(a, b) => (Math.abs(a - b) <= 0.1 * Math.abs(a) ? t("yes") : t("no"))} /><Text size="sm">{t("Of all {n} examples, {pct} are within 10%.", { n, pct: pct(r.within10, 0) })}</Text></Stack>,
        like: t("The share of darts that land on the board."),
        watch: t("An answer 11% off counts the same as one 80% off."),
        tech: t("share of |real − guess| ≤ 0.1·|real|."),
      };
    case "accuracy": {
      const u = usual(r);
      return {
        question: r.kind === "text" ? t("How often is its first guess at the next word piece right?") : t("Of all {n} examples, how many did it get right?", { n }),
        worked: yes ? <Stack gap={6}><YesNoTable r={r} lit={["tp", "tn"]} /><Text size="sm">{t("({tp} caught + {tn} right) ÷ {n} = {acc}.", { tp: yes.tp.toLocaleString(), tn: yes.tn.toLocaleString(), n, acc: pct(r.accuracy) })}</Text></Stack> : undefined,
        watch: u.label && u.share >= 0.5
          ? t("This is the most misread score. {pct} of the examples are \"{label}\", so always saying \"{label2}\" already gets {pct2} right while finding nothing else. Compare it with that, or read balanced accuracy.", { pct: pct(u.share, 0), label: u.label, label2: u.label, pct2: pct(u.share, 0) })
          : t("When one answer is much more common than the others, a model can score high by always giving it. Read it with balanced accuracy."),
        tech: t("accuracy, (TP + TN) ÷ all."),
      };
    }
    case "balanced":
      return {
        question: t("Right answers, but fair when one answer is rare."),
        worked: <Text size="sm">{t("It finds {list}. The average of these is {pct}.", { list: r.classes.slice(0, 6).map((c) => t("{pct} of \"{label}\"", { pct: pct(c.recall, 0), label: c.label })).join(", "), pct: pct(r.balancedAccuracy) })}</Text>,
        read: t("Always giving one answer gets 1 ÷ the number of answers: {base} here.", { base: pct(1 / Math.max(r.classes.length, 1), 0) }),
        watch: t("This is the one to compare across models when answers are uneven."),
        tech: t("balanced accuracy, the average recall over the labels."),
      };
    case "recall":
      return {
        question: yes ? t("When the real answer is \"{label}\", how often does it get it right?", { label: yes.pos }) : t("How many of the real ones does it find?"),
        picture: yes && <Stack gap={4}><People hit={Math.round((yes.tp / Math.max(yes.tp + yes.fn, 1)) * 10)} /><Text size="xs" c="dimmed">{t("When the real answer is \"{label}\", it gets {n} of 10 right (orange).", { label: yes.pos, n: Math.round((yes.tp / Math.max(yes.tp + yes.fn, 1)) * 10) })}</Text></Stack>,
        worked: yes && <Stack gap={6}><YesNoTable r={r} lit={["tp", "fn"]} /><Text size="sm">{t("{all} were really \"{label}\". It caught {tp} and missed {fn}. {tp2} ÷ {all2} = {pct}.", { all: (yes.tp + yes.fn).toLocaleString(), label: yes.pos, tp: yes.tp.toLocaleString(), fn: yes.fn.toLocaleString(), tp2: yes.tp.toLocaleString(), all2: (yes.tp + yes.fn).toLocaleString(), pct: pct(yes.tp / Math.max(yes.tp + yes.fn, 1), 0) })}</Text></Stack>,
        like: t("A smoke alarm that goes off for this many of every 10 real fires."),
        watch: yes ? t("Saying \"{label}\" for everything would find 10 of 10, with a false alarm for every other example. Always read it with precision.", { label: yes.pos }) : t("Always read it with precision."),
        tech: t("recall (sensitivity, true positive rate), TP ÷ (TP + FN), at a 50% line."),
      };
    case "precision":
      return {
        question: yes ? t("When it says \"{label}\", how often is it right?", { label: yes.pos }) : t("When it gives an answer, how often is it right?"),
        picture: yes && <Stack gap={4}><People hit={Math.round((yes.tp / Math.max(yes.tp + yes.fp, 1)) * 10)} /><Text size="xs" c="dimmed">{t("When it answers \"{label}\", {n} of 10 are right (orange).", { label: yes.pos, n: Math.round((yes.tp / Math.max(yes.tp + yes.fp, 1)) * 10) })}</Text></Stack>,
        worked: yes && <Stack gap={6}><YesNoTable r={r} lit={["tp", "fp"]} /><Text size="sm">{t("{tp} caught ÷ ({tp2} caught + {fp} false alarms) = {pct}.", { tp: yes.tp.toLocaleString(), tp2: yes.tp.toLocaleString(), fp: yes.fp.toLocaleString(), pct: pct(yes.tp / Math.max(yes.tp + yes.fp, 1), 0) })}</Text></Stack>,
        like: t("Of the times the smoke alarm goes off, how many are real fires and not toast."),
        watch: t("Precision and recall pull against each other. More warnings catch more but bring more false alarms. Look closer lets you move the line and see both change."),
        tech: t("precision, TP ÷ (TP + FP)."),
      };
    case "f1":
    case "macroF1":
      return {
        question: t("One number that is high only when finding them and being right about them are both high."),
        worked: yes && id === "f1" ? (() => {
          const c = r.classes[positive(r)]!;
          return <Text size="sm">{t("2 × {p} × {r} ÷ ({p2} + {r2}) = {f1}. If either is low, F1 is low.", { p: number(c.precision, 2), r: number(c.recall, 2), p2: number(c.precision, 2), r2: number(c.recall, 2), f1: number(c.f1, 2) })}</Text>;
        })() : <Text size="sm">{t("F1 for each answer, averaged: {f1}.", { f1: number(r.macroF1, 2) })}</Text>,
        watch: id === "f1" ? t("It ignores the examples it rightly said \"no\" to, so it's only about the rarer answer.") : t("A rare answer counts as much as a common one, so one badly found answer pulls it down."),
        tech: id === "f1" ? t("harmonic mean of precision and recall.") : t("macro-averaged F1 over the labels."),
      };
    case "auc":
      return {
        question: yes ? t("Pick one example that is really \"{pos}\" and one that is really \"{neg}\". How often does it give the first the higher chance?", { pos: yes.pos, neg: yes.neg }) : t("Pick one example with an answer and one without. How often does it give the right one the higher chance?"),
        worked: yes && <Text size="sm">{t("It compares every \"{pos}\" with every \"{neg}\" ({a} × {b} pairs), and the \"{pos2}\" scores higher in {pct} of them.", { pos: yes.pos, neg: yes.neg, a: (yes.tp + yes.fn).toLocaleString(), b: (yes.fp + yes.tn).toLocaleString(), pos2: yes.pos, pct: pct(r.auc, 0) })}</Text>,
        read: t("0.5 is a coin toss, 0.7 is fair, 0.8 is good, 0.9 or more is very good, and 1 is perfect."),
        like: t("A teacher ranking students. AUC is how often a student who passed is ranked above one who failed."),
        watch: t("It judges the order, not the chances themselves. A model can rank well but say 30% when the truth is 60%."),
        tech: t("area under the ROC curve."),
      };
    case "logLoss":
      return {
        question: t("When it says \"70% likely\", do about 70 in 100 of those really turn out that way? It's punished hard for being sure and wrong."),
        worked: <Text size="sm">{t("Each example gets a penalty: small when it gave the real answer a high chance, big when it gave it a low one. Giving the real answer 81% costs 0.21; giving it 10% costs 2.30. The average over {n} examples is {ll}.", { n, ll: number(r.logLoss, 2) })}</Text>,
        read: r.baseLogLoss > 0 ? t("Lower is better, and 0 is perfect. Always giving each answer its usual share scores {base}.", { base: number(r.baseLogLoss, 2) }) : t("Lower is better, and 0 is perfect. There is no upper limit."),
        like: t("A weather forecaster who says \"90% rain\" on a dry day loses more trust than one who said \"60%\"."),
        watch: t("Compare it only with the doing-nothing number next to it, or with another model on the same examples."),
        tech: t("cross-entropy, the average of −log(chance given to what really happened)."),
      };
    case "hitAt":
      return {
        question: t("How often is the right answer among its first {k} suggestions?", { k: r.k }),
        worked: <Text size="sm">{r.hitAt.map((h, i) => t("first {k}: {pct}", { k: i + 1, pct: pct(h, 0) })).join(" · ")}</Text>,
        watch: t("It doesn't care where in the list the right one is. Read MRR for that."),
        tech: t("hit rate at k (recall@k)."),
      };
    case "mrr":
      return {
        question: t("How near the top of its suggestions is the right answer?"),
        worked: <Text size="sm">{t("First place counts 1, second 1/2, third 1/3, and so on. The average over {n} examples is {mrr}.", { n, mrr: number(r.mrr, 2) })}</Text>,
        watch: t("A right answer far down the list adds almost nothing."),
        tech: t("mean reciprocal rank."),
      };
    case "ap50":
    case "ap75":
      return {
        question: t("How well does it find things in photos, and how sure is it when it does?"),
        worked: <Text size="sm">{r.classes.slice(0, 8).map((c) => `${c.label} ${number(c.ap, 2)}`).join(" · ")}</Text>,
        read: t("1 is perfect. A box counts when it covers {share} of the real one.", { share: id === "ap50" ? t("half") : t("three quarters") }),
        watch: t("It averages over the things it finds, so one thing it rarely finds pulls it down. The table on the run page shows each."),
        tech: id === "ap50" ? t("average precision at IoU 0.5, averaged over the labels.") : t("average precision at IoU 0.75, averaged over the labels."),
      };
    case "perplexity":
      return {
        question: t("About how many word pieces is it hesitating between, at each step of the answers?"),
        worked: <Text size="sm">{r.beforeLoss > 0 ? t("{now} now, {before} before this run.", { now: number(Math.exp(r.logLoss), 2), before: number(Math.exp(r.beforeLoss), 2) }) : t("{now}.", { now: number(Math.exp(r.logLoss), 2) })}</Text>,
        watch: t("Only compare it on the same examples: some writing is simply harder to guess."),
        tech: t("perplexity, exp(cross-entropy per token)."),
      };
  }
}

// hasScores says a run has test scores to show in a table.
export const hasScores = (r: RunReport) => scores(r).length > 0;
