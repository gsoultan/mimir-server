import { ActionIcon, Alert, Autocomplete, Button, Card, Group, SegmentedControl, Select, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconAlertTriangle, IconArrowDown, IconArrowRight, IconArrowUp, IconBolt, IconChevronDown, IconChevronUp, IconCircleCheck, IconColumns, IconFilter, IconListNumbers, IconMath, IconPlus, IconSparkles, IconTrash, IconX } from "@tabler/icons-react";
import { Fragment, type ReactNode } from "react";

import type { SolutionStepCheck, TrySolutionResponse } from "../../api/gen/mimir/v1/solution_pb";
import { t } from "../../i18n";
import { Toggle } from "./Toggle";
import { columnData, KindIcon, splitValues } from "./ConditionRow";
import { ConditionGroup } from "./ConditionGroup";
import { MathInput } from "./MathInput";
import { checkWords, emptyCond, valuePair, mathWordsProblem, newBranch, newDecision, newKeep, newKey, newMath, ref, stepName, stepProblem, type Branch, type Column, type DecisionStep, type KeepStep, type MathStep, type Step } from "./model";

// CombineSteps is the builder's "put the answers together" step: math,
// decisions and keeping only some rows, each a column (or a filter) the
// next steps, the result, downloads and the API see. Suggestions fill in
// the common ones, so most people only pick from lists.
export function CombineSteps({ steps, onChange, columns, tried, showProblems }: {
  steps: Step[]; onChange: (s: Step[]) => void;
  // columns are what the first step can read: the list's, other lists'
  // and the answers'.
  columns: Column[];
  tried?: TrySolutionResponse; showProblems?: boolean;
}) {
  const colsAt = (i: number) => stepColumns(columns, steps.slice(0, i));
  // The steps a try sent: those that can be saved. A check belongs to
  // the step at the same place among them.
  const sent = steps.map((s, i) => { const cols = colsAt(i); return !stepProblem(s, cols, cols.map((c) => c.name)); });
  const tryChecks = (tried?.checks ?? []).filter((c) => c.kind !== "question");
  const fresh = tryChecks.length === sent.filter(Boolean).length;
  const checks = steps.map((_, i) => sent[i] ? tryChecks[sent.slice(0, i).filter(Boolean).length] : undefined);
  const first = (name: string) => {
    const at = tried?.columns.indexOf(name) ?? -1;
    return at >= 0 ? tried?.rows[0]?.values[at] : undefined;
  };
  const set = (i: number, s: Step) => onChange(steps.map((x, j) => j === i ? s : x));
  const move = (i: number, by: number) => {
    const a = steps[i], b = steps[i + by];
    if (!a || !b) return;
    onChange(steps.map((x, j) => j === i ? b : j === i + by ? a : x));
  };
  const add = (s: Step) => onChange([...steps, s]);
  const all = stepColumns(columns, steps);
  const ideas = suggestions(all, steps);
  const pair = valuePair(all);
  const already = pair.already;

  return (
    <Stack gap="sm">
      {ideas.length > 0 && (
        <Card padding="sm" radius="md" bg="var(--mantine-color-teal-light)">
          <Group gap={6} mb={8}><IconSparkles size={16} /><Text size="sm" fw={600}>{t("Suggested from your columns")}</Text></Group>
          <Group gap="xs">
            {ideas.map((s) => (
              <Button key={s.label} size="xs" variant="white" leftSection={s.icon} onClick={() => add(s.make())} maw="100%"
                styles={{ root: { height: "auto", minHeight: 30, paddingBlock: 6 }, label: { whiteSpace: "normal", textAlign: "left" } }}>{s.label}</Button>
            ))}
          </Group>
          {already && pair.chance && pair.amount && (
            <Text size="xs" mt={8}>{t("\"{name}\" is already the expected value: {chance} × {amount}. Rank or plan by it directly.", { name: already.name, chance: pair.chance.name, amount: pair.amount.name })}</Text>
          )}
        </Card>
      )}
      {steps.map((s, i) => {
        const cols = colsAt(i);
        const names = cols.map((c) => c.name);
        // The math box says itself when math reads words; once is enough.
        const said = s.kind === "math" ? mathWordsProblem(s.math, cols) : "";
        const problem = showProblems ? stepProblem(s, cols, names) : "";
        const check = fresh ? checkWords(s, checks[i]) : undefined;
        const foot = <StepFoot problem={problem === said ? "" : problem} check={check} />;
        const head = (
          <StepHead step={s} index={i} count={steps.length} cols={cols} onChange={(x) => set(i, x)}
            onMove={(by) => move(i, by)} onRemove={() => onChange(steps.filter((_, j) => j !== i))} />
        );
        if (s.kind === "math") return <MathCard key={s.key} step={s} cols={cols} head={head} foot={foot} first={fresh ? first(s.name.trim()) : undefined} onChange={(x) => set(i, x)} />;
        if (s.kind === "keep") return <KeepCard key={s.key} step={s} cols={cols} head={head} foot={foot} showProblems={showProblems} onChange={(x) => set(i, x)} />;
        return <DecisionCard key={s.key} step={s} cols={cols} head={head} foot={foot} showProblems={showProblems} check={fresh ? checks[i] : undefined} onChange={(x) => set(i, x)} />;
      })}
      <Group gap="xs">
        <Button variant="default" leftSection={<IconMath size={16} />} onClick={() => add(newMath())}>{t("Add math")}</Button>
        <Button variant="default" leftSection={<IconBolt size={16} />} onClick={() => add(newDecision())}>{t("Add a decision")}</Button>
        <Button variant="default" leftSection={<IconFilter size={16} />} onClick={() => add(newKeep())}>{t("Keep only some rows")}</Button>
      </Group>
    </Stack>
  );
}

// stepColumns is cols with the columns steps add after them.
export function stepColumns(cols: Column[], steps: Step[]): Column[] {
  const out = [...cols];
  for (const s of steps) {
    const name = stepName(s);
    if (!name || s.kind === "keep" || s.replace || out.some((c) => c.name === name)) continue;
    if (s.kind === "math") out.push({ name, kind: "number", values: [], from: "step" });
    else {
      const labels = s.branches.filter((b) => b.say === "text").map((b) => b.label.trim()).filter(Boolean);
      const words = s.branches.every((b) => b.say === "text") && s.otherSay === "text";
      out.push({ name, kind: words ? "words" : "number", values: words ? [...new Set([...labels, s.otherwise.trim()].filter(Boolean))] : [], from: "step" });
    }
  }
  return out;
}

const stepIcon = (s: Step) => s.kind === "math" ? <IconMath size={18} /> : s.kind === "keep" ? <IconFilter size={18} /> : <IconBolt size={18} />;

// StepHead is a step's name, whether it adds a column or changes one,
// and moving and removing it.
function StepHead({ step, index, count, cols, onChange, onMove, onRemove }: {
  step: Step; index: number; count: number; cols: Column[]; onChange: (s: Step) => void; onMove: (by: number) => void; onRemove: () => void;
}) {
  const tools = (
    <Group gap={2} wrap="nowrap" className="ml-auto">
      <Tooltip label={t("Move up")}><ActionIcon variant="subtle" color="gray" disabled={index === 0} aria-label={t("Move up")} onClick={() => onMove(-1)}><IconChevronUp size={16} /></ActionIcon></Tooltip>
      <Tooltip label={t("Move down")}><ActionIcon variant="subtle" color="gray" disabled={index === count - 1} aria-label={t("Move down")} onClick={() => onMove(1)}><IconChevronDown size={16} /></ActionIcon></Tooltip>
      <Tooltip label={t("Remove this")}><ActionIcon variant="subtle" color="gray" aria-label={t("Remove this")} onClick={onRemove}><IconTrash size={16} /></ActionIcon></Tooltip>
    </Group>
  );
  if (step.kind === "keep") {
    return (
      <Group gap="xs" wrap="wrap">
        {stepIcon(step)}
        <Toggle size="xs" value={step.match === "none" ? "out" : "in"} onChange={(v) => onChange({ ...step, match: v === "out" ? "none" : step.match === "none" ? "all" : step.match })}
          data={[{ value: "in", label: t("Keep only rows where") }, { value: "out", label: t("Leave out rows where") }]} />
        {tools}
      </Group>
    );
  }
  // A step can change a number or words column made before it, such as
  // pushing Value down for customers in debt.
  const changeable = cols.filter((c) => c.from !== "list" || c.kind === "number").map((c) => c.name);
  return (
    <Group gap="xs" wrap="wrap" align="flex-end">
      <div className="pb-2">{stepIcon(step)}</div>
      <Toggle size="xs" mb={6} value={step.replace ? "change" : "new"} onChange={(v) => onChange({ ...step, replace: v === "change", name: "" })} data={[
        { value: "new", label: step.kind === "math" ? t("New number") : t("New decision") },
        { value: "change", label: t("Change a column") },
      ]} />
      {step.replace ? (
        <Select size="sm" className="min-w-[180px] flex-1" label={t("Column to change")} placeholder={t("Pick a column")} searchable data={changeable} value={step.name || null}
          onChange={(v) => onChange({ ...step, name: v ?? "" })} leftSection={<IconColumns size={14} />} />
      ) : (
        <TextInput size="sm" className="min-w-[180px] flex-1" label={step.kind === "math" ? t("Name the number") : t("Name the decision")} maxLength={80}
          placeholder={step.kind === "math" ? t("Value") : t("Action")} value={step.name} onChange={(e) => onChange({ ...step, name: e.currentTarget.value })} />
      )}
      {step.kind === "decision" && (
        <Toggle size="xs" mb={6} value={step.layout} onChange={(v) => onChange(switchLayout(step, v as DecisionStep["layout"]))} data={[
          { value: "if", label: t("If and otherwise") },
          { value: "pick", label: t("Pick by one column") },
        ]} />
      )}
      {tools}
    </Group>
  );
}

// switchLayout keeps what it can of a decision when its layout changes.
function switchLayout(s: DecisionStep, layout: DecisionStep["layout"]): DecisionStep {
  if (layout === s.layout) return s;
  if (layout === "pick") {
    const pick = s.branches[0]?.when[0]?.column ?? "";
    return { ...s, layout, pick, branches: s.branches.map((b) => ({ ...b, when: [{ ...emptyCond(pick), op: "one_of", value: b.when[0]?.column === pick ? b.when[0].value : "" }] })) };
  }
  return { ...s, layout, branches: s.branches.map((b) => ({ ...b, match: "all", when: [{ ...emptyCond(s.pick), op: "one_of", value: b.when[0]?.value ?? "" }] })) };
}

function StepFoot({ problem, check }: { problem: string; check?: { text: string; warn: boolean } }) {
  if (problem) return <Group gap={6} wrap="nowrap"><IconAlertTriangle size={14} color="var(--mantine-color-orange-6)" className="shrink-0" /><Text size="xs" c="orange">{problem}</Text></Group>;
  if (!check) return null;
  return (
    <Group gap={6} wrap="nowrap" align="flex-start">
      {check.warn ? <IconAlertTriangle size={14} color="var(--mantine-color-orange-6)" className="mt-0.5 shrink-0" /> : <IconCircleCheck size={14} color="var(--mantine-color-teal-6)" className="mt-0.5 shrink-0" />}
      <Text size="xs" c={check.warn ? "orange" : "dimmed"}>{check.text}</Text>
    </Group>
  );
}

function MathCard({ step, cols, head, foot, first, onChange }: { step: MathStep; cols: Column[]; head: ReactNode; foot: ReactNode; first?: string; onChange: (s: MathStep) => void }) {
  return (
    <Card withBorder padding="md" radius="md">
      <Stack gap="sm">
        {head}
        <MathInput value={step.math} onChange={(math) => onChange({ ...step, math })} columns={cols} label={t("Work it out")} first={first} />
        {foot}
      </Stack>
    </Card>
  );
}

function KeepCard({ step, cols, head, foot, showProblems, onChange }: { step: KeepStep; cols: Column[]; head: ReactNode; foot: ReactNode; showProblems?: boolean; onChange: (s: KeepStep) => void }) {
  const out = step.match === "none";
  return (
    <Card withBorder padding="md" radius="md">
      <Stack gap="sm">
        {head}
        <ConditionGroup conds={step.when} match={out ? "any" : step.match} columns={cols} showProblems={showProblems}
          onChange={(when, match) => onChange({ ...step, when, match: out ? "none" : match })} />
        <Text size="xs" c="dimmed">{out ? t("Those rows are left out of the result, downloads and the API.") : t("The other rows are left out of the result, downloads and the API.")}</Text>
        {foot}
      </Stack>
    </Card>
  );
}

// Answer is what a branch, or otherwise, gives: words to say, or math.
function Answer({ say, value, cols, onChange, placeholder, keepNote }: {
  say: "text" | "math"; value: string; cols: Column[]; placeholder: string; keepNote?: string;
  onChange: (say: "text" | "math", value: string) => void;
}) {
  return (
    <Stack gap={4}>
      <Group gap="xs" wrap="wrap" align="flex-start">
        <div className="min-w-[160px] flex-1">
          {say === "math"
            ? <MathInput size="sm" value={value} onChange={(v) => onChange(say, v)} columns={cols} />
            : <TextInput size="sm" value={value} onChange={(e) => onChange(say, e.currentTarget.value)} placeholder={placeholder} aria-label={t("Answer")} />}
        </div>
        <SegmentedControl size="xs" value={say} onChange={(v) => onChange(v as "text" | "math", value)} data={[{ value: "text", label: t("Say") }, { value: "math", label: t("Work out") }]} />
      </Group>
      {keepNote && !value.trim() && <Text size="xs" c="dimmed">{keepNote}</Text>}
    </Stack>
  );
}

function DecisionCard({ step, cols, head, foot, showProblems, check, onChange }: {
  step: DecisionStep; cols: Column[]; head: ReactNode; foot: ReactNode; showProblems?: boolean; check?: SolutionStepCheck; onChange: (s: DecisionStep) => void;
}) {
  const setBranch = (i: number, b: Branch) => onChange({ ...step, branches: step.branches.map((x, j) => j === i ? b : x) });
  const removeBranch = (i: number) => onChange({ ...step, branches: step.branches.filter((_, j) => j !== i) });
  const keepNote = step.replace ? t("Left empty, {name} stays as it was.", { name: step.name || t("the column") }) : undefined;
  const hits = (i: number) => check ? check.rules[i] ?? 0 : undefined;
  const other = (
    <Card padding="sm" radius="md" bg="var(--mantine-color-default-hover)">
      <div className="grid items-start gap-2 sm:grid-cols-[96px_1fr]">
        <Text size="xs" fw={700} tt="uppercase" c="dimmed" pt={8}>{t("Otherwise")}</Text>
        <Answer say={step.otherSay} value={step.otherwise} cols={cols} placeholder={step.replace ? t("Leave as it was") : t("No visit")} keepNote={keepNote}
          onChange={(otherSay, otherwise) => onChange({ ...step, otherSay, otherwise })} />
      </div>
    </Card>
  );
  if (step.layout === "pick") {
    const col = cols.find((c) => c.name === step.pick);
    const used = new Set(step.branches.flatMap((b) => splitValues(b.when[0]?.value ?? "")).map((v) => v.toLowerCase()));
    const left = (col?.values ?? []).filter((v) => !used.has(v.toLowerCase()));
    const branchFor = (value: string): Branch => ({ ...newBranch({ ...emptyCond(step.pick), op: "one_of", value }) });
    return (
      <Card withBorder padding="md" radius="md">
        <Stack gap="sm">
          {head}
          <div className="grid items-end gap-2 sm:grid-cols-[1fr_1fr]">
            <Select size="sm" label={t("Look at")} placeholder={t("Pick a column")} searchable data={columnData(cols.filter((c) => c.kind !== "number" && c.kind !== "chance"))} value={step.pick || null}
              leftSection={<KindIcon kind={col?.kind ?? ""} />}
              onChange={(v) => onChange({ ...step, pick: v ?? "", branches: step.branches.map((b) => ({ ...b, when: [{ ...emptyCond(v ?? ""), op: "one_of", value: b.when[0]?.value ?? "" }] })) })} />
            {col && col.values.length > 0 && <Text size="sm" c="dimmed" pb={8}>{t("Values in your list: {values}", { values: col.values.slice(0, 8).join(", ") + (col.values.length > 8 ? "…" : "") })}</Text>}
          </div>
          <div className="grid items-start gap-x-2 gap-y-3 sm:grid-cols-[minmax(0,0.8fr)_auto_minmax(0,1.2fr)_auto]">
            <Text size="sm" fw={600} visibleFrom="sm">{t("When it is")}</Text>
            <div className="hidden sm:block" />
            <Text size="sm" fw={600} visibleFrom="sm">{t("The answer is")}</Text>
            <div className="hidden sm:block" />
            {step.branches.map((b, i) => (
              <Fragment key={b.key}>
                <div>
                  <Autocomplete size="sm" data={left} value={b.when[0]?.value ?? ""} placeholder={t("Pick or type values")} aria-label={t("When it is")}
                    onChange={(value) => setBranch(i, { ...b, when: [{ ...emptyCond(step.pick), op: "one_of", value }] })} />
                  {hits(i) !== undefined && <Text size="xs" c={hits(i) ? "dimmed" : "orange"} mt={2}>{hits(i) === 1 ? t("1 row in the last try") : t("{n} rows in the last try", { n: hits(i) ?? 0 })}</Text>}
                </div>
                <div className="hidden pt-2 sm:block"><IconArrowRight size={16} /></div>
                <Answer say={b.say} value={b.say === "math" ? b.math : b.label} cols={cols} placeholder={t("1,000,000")} onChange={(say, v) => setBranch(i, say === "math" ? { ...b, say, math: v } : { ...b, say, label: v })} />
                <ActionIcon variant="subtle" color="gray" mt={4} className="justify-self-end" aria-label={t("Remove this")} disabled={step.branches.length === 1} onClick={() => removeBranch(i)}><IconX size={14} /></ActionIcon>
              </Fragment>
            ))}
          </div>
          <Group gap="xs">
            <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} onClick={() => onChange({ ...step, branches: [...step.branches, branchFor("")] })}>{t("Add a value")}</Button>
            {left.length > 0 && (
              <Button variant="subtle" size="compact-sm" leftSection={<IconListNumbers size={14} />}
                onClick={() => onChange({ ...step, branches: [...step.branches.filter((b) => b.when[0]?.value.trim()), ...left.map(branchFor)] })}>
                {left.length === 1 ? t("Add the 1 value left") : t("Add the {n} values left", { n: left.length })}
              </Button>
            )}
          </Group>
          {other}
          <Text size="xs" c="dimmed">{t("Separate several values with commas. Upper and lower case don't matter.")}</Text>
          {foot}
        </Stack>
      </Card>
    );
  }
  return (
    <Card withBorder padding="md" radius="md">
      <Stack gap="sm">
        {head}
        {step.branches.map((b, i) => (
          <Card key={b.key} padding="sm" radius="md" bg="var(--mantine-color-default-hover)">
            <Stack gap={8}>
              <Group justify="space-between">
                <Group gap="xs">
                  <Text size="xs" fw={700} tt="uppercase" c="dimmed">{i === 0 ? t("First check") : t("Else, if")}</Text>
                  {hits(i) !== undefined && <Text size="xs" c={hits(i) ? "dimmed" : "orange"}>{hits(i) === 1 ? t("1 row in the last try") : t("{n} rows in the last try", { n: hits(i) ?? 0 })}</Text>}
                </Group>
                {step.branches.length > 1 && <ActionIcon size="sm" variant="subtle" color="gray" aria-label={t("Remove this check")} onClick={() => removeBranch(i)}><IconX size={14} /></ActionIcon>}
              </Group>
              <ConditionGroup conds={b.when} match={b.match} columns={cols} showProblems={showProblems} onChange={(when, match) => setBranch(i, { ...b, when, match })} />
              <div className="grid items-start gap-2 sm:grid-cols-[52px_1fr]">
                <Text size="sm" fw={600} className="sm:text-right" pt={6}>{t("then")}</Text>
                <Answer say={b.say} value={b.say === "math" ? b.math : b.label} cols={cols} placeholder={t("Visit this week")}
                  onChange={(say, v) => setBranch(i, say === "math" ? { ...b, say, math: v } : { ...b, say, label: v })} />
              </div>
            </Stack>
          </Card>
        ))}
        <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} className="self-start" onClick={() => onChange({ ...step, branches: [...step.branches, newBranch()] })}>{t("Add another check")}</Button>
        {other}
        <Text size="xs" c="dimmed">{t("Checks run from the top. The first that holds gives the answer.")}</Text>
        {foot}
      </Stack>
    </Card>
  );
}

// suggestions are ready-made steps that fit the columns there are: the
// common ones, filled in, so people only pick a condition.
function suggestions(cols: Column[], steps: Step[]): { label: string; icon: ReactNode; make: () => Step }[] {
  const out: { label: string; icon: ReactNode; make: () => Step }[] = [];
  // A question that already answers chance × amount, such as an order
  // forecast, needs no Value: multiplying again would count the chance
  // twice.
  const { chance, amount, already } = valuePair(cols);
  const names = new Set(cols.map((c) => c.name));
  if (chance && amount && !already && !steps.some((s) => s.kind === "math" && s.math.includes(ref(chance.name)) && s.math.includes(ref(amount.name)))) {
    const name = names.has(t("Value")) ? t("Expected value") : t("Value");
    out.push({ label: t("{name} = {a} × {b}", { name, a: chance.name, b: amount.name }), icon: <IconPlus size={14} />, make: () => newMath(name, `${ref(chance.name)} * ${ref(amount.name)}`) });
  }
  // A chance reads more easily as a percent.
  if (chance && !steps.some((s) => s.kind === "math" && s.math.includes(`${ref(chance.name)} * 100`))) {
    out.push({ label: t("{name} as a percent", { name: chance.name }), icon: <IconPlus size={14} />, make: () => newMath(t("{name} %", { name: chance.name }), `round(${ref(chance.name)} * 100, 1)`) });
  }
  // The number most likely ranked by: the last number a step made, else
  // the last number answer.
  const target = [...cols].reverse().find((c) => c.kind === "number" && c.from === "step") ?? [...cols].reverse().find((c) => c.kind === "number" && c.from === "answer");
  if (target) {
    out.push({
      label: t("Push down when…"), icon: <IconArrowDown size={14} />,
      make: () => ({ ...newDecision(target.name), replace: true, branches: [{ ...newBranch(), say: "math", math: "0" }] }),
    });
    out.push({
      label: t("Put first when…"), icon: <IconArrowUp size={14} />,
      make: () => ({ ...newDecision(target.name), replace: true, branches: [{ ...newBranch(), say: "math", math: `${ref(target.name)} + highest(${ref(target.name)})` }] }),
    });
  }
  out.push({ label: t("Leave out when…"), icon: <IconFilter size={14} />, make: () => newKeep("none") });
  // The words column with the fewest values, such as a category: an id
  // has a value for every row.
  const groups = cols.filter((c) => c.from !== "step" && c.kind === "words" && c.values.length >= 2 && c.values.length <= 12)
    .sort((a, b) => a.values.length - b.values.length)[0];
  if (groups) {
    out.push({
      label: t("A different number for each {name}", { name: groups.name }), icon: <IconColumns size={14} />,
      make: (): DecisionStep => ({
        ...newDecision(t("{name} number", { name: groups.name })), layout: "pick", pick: groups.name,
        branches: groups.values.map((v) => ({ ...newBranch({ ...emptyCond(groups.name), op: "one_of", value: v }), key: newKey() })),
      }),
    });
  }
  return out;
}

// StepsWarning is a short note above the steps when they can't be saved
// yet, for the builder's Try and Save buttons.
export function StepsWarning({ steps, columns }: { steps: Step[]; columns: Column[] }) {
  const p = steps.map((s, i) => stepProblem(s, stepColumns(columns, steps.slice(0, i)), stepColumns(columns, steps.slice(0, i)).map((c) => c.name))).find(Boolean);
  if (!p) return null;
  return <Alert color="orange" variant="light" icon={<IconAlertTriangle size={16} />}>{p}</Alert>;
}

// stepsReady tells whether every step can be saved.
export const stepsReady = (steps: Step[], columns: Column[]) =>
  steps.every((s, i) => { const cols = stepColumns(columns, steps.slice(0, i)); return !stepProblem(s, cols, cols.map((c) => c.name)); });

// sendable are the steps that can be saved, for a preview while others
// are still being filled in.
export const sendable = (steps: Step[], columns: Column[]) =>
  steps.filter((s, i) => { const cols = stepColumns(columns, steps.slice(0, i)); return !stepProblem(s, cols, cols.map((c) => c.name)); });
