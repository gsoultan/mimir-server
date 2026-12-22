import { ActionIcon, Autocomplete, Button, Group, Input, SegmentedControl, Select, Stack, Text, TextInput, Tooltip } from "@mantine/core";
import { IconAlertTriangle, IconArrowRight, IconBolt, IconChevronDown, IconChevronUp, IconCircleCheck, IconColumns, IconFilter, IconListNumbers, IconMath, IconPlus, IconSparkles, IconTrash, IconX, type Icon } from "@tabler/icons-react";
import { useRef } from "react";

import type { SolutionStepCheck, TrySolutionResponse } from "../../api/gen/mimir/v1/solution_pb";
import { locale, t } from "../../i18n";
import { Toggle } from "./Toggle";
import { columnData, KindIcon, splitValues } from "./ConditionRow";
import { ConditionGroup } from "./ConditionGroup";
import { MathInput } from "./MathInput";
import { Section, Two } from "./Section";
import { checkWords, emptyCond, opOf, valuePair, mathWordsProblem, newBranch, newDecision, newKeep, newKey, newMath, ref, stepName, stepProblem, type Branch, type Column, type DecisionStep, type KeepStep, type Step } from "./model";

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

  // A step just added starts open; those there already say what they do.
  const known = useRef(new Set(steps.map((s) => s.key)));
  return (
    <>
      {(ideas.length > 0 || already || (pair.chance && pair.amount?.expected)) && (
        <div className="px-5 pb-4">
          {ideas.length > 0 && (
            <Group gap={8}>
              <IconSparkles size={16} color="var(--mantine-primary-color-filled)" /><Text size="sm" fw={500}>{t("Try")}</Text>
              {ideas.map((s) => (
                <Button key={s.label} size="compact-sm" radius="xl" variant="light" onClick={() => add(s.make())} maw="100%"
                  styles={{ root: { height: "auto", minHeight: 26, paddingBlock: 3 }, label: { whiteSpace: "normal", textAlign: "left" } }}>{s.label}</Button>
              ))}
            </Group>
          )}
          {!already && pair.chance && pair.amount?.expected && (
            <Text size="xs" c="dimmed" mt={8}>{t("\"{amount}\" already counts those with nothing in the days ahead as 0, so it is already the expected amount. Rank or plan by it directly: multiplying it by \"{chance}\" would count the chance twice.", { amount: pair.amount.name, chance: pair.chance.name })}</Text>
          )}
          {already && pair.chance && pair.amount && (
            <Text size="xs" c="dimmed" mt={8}>{t("\"{name}\" is already the expected value: {chance} × {amount}. Rank or plan by it directly.", { name: already.name, chance: pair.chance.name, amount: pair.amount.name })}</Text>
          )}
        </div>
      )}
      <div className="border-t border-[var(--mimir-line)]">
        {steps.map((s, i) => {
          const cols = colsAt(i);
          const names = cols.map((c) => c.name);
          // The math box says itself when math reads words; once is enough.
          const said = s.kind === "math" ? mathWordsProblem(s.math, cols) : "";
          const problem = showProblems ? stepProblem(s, cols, names) : "";
          const check = fresh ? checkWords(s, checks[i]) : undefined;
          return (
            <Section key={s.key} icon={stepIcon(s)} need={!!problem} start={!known.current.has(s.key)}
              title={s.kind === "keep" ? (s.match === "none" ? t("Leave out rows") : t("Keep only some rows")) : s.name.trim() || (s.kind === "math" ? t("New number") : t("New decision"))}
              says={stepSays(s)} tag={s.kind !== "keep" && s.replace ? t("Changes a column") : s.kind === "math" ? t("Math") : s.kind === "keep" ? t("Filter") : t("Decision")}>
              <Stack gap="md">
                <StepName step={s} cols={cols} onChange={(x) => set(i, x)} />
                {s.kind === "math" ? <MathInput value={s.math} onChange={(math) => set(i, { ...s, math })} columns={cols} label={t("Work it out")} first={fresh ? first(s.name.trim()) : undefined} />
                  : s.kind === "keep" ? <KeepBody step={s} cols={cols} showProblems={showProblems} onChange={(x) => set(i, x)} />
                  : <DecisionBody step={s} cols={cols} showProblems={showProblems} check={fresh ? checks[i] : undefined} onChange={(x) => set(i, x)} />}
                <Group justify="space-between" wrap="nowrap" align="flex-start">
                  <div className="min-w-0 pt-1"><StepFoot problem={problem === said ? "" : problem} check={check} /></div>
                  <Group gap={2} wrap="nowrap" className="shrink-0">
                    <Tooltip label={t("Move up")}><ActionIcon variant="subtle" color="gray" disabled={i === 0} className="disabled:!bg-transparent" aria-label={t("Move up")} onClick={() => move(i, -1)}><IconChevronUp size={16} /></ActionIcon></Tooltip>
                    <Tooltip label={t("Move down")}><ActionIcon variant="subtle" color="gray" disabled={i === steps.length - 1} className="disabled:!bg-transparent" aria-label={t("Move down")} onClick={() => move(i, 1)}><IconChevronDown size={16} /></ActionIcon></Tooltip>
                    <Tooltip label={t("Remove this step")}><ActionIcon variant="subtle" color="gray" aria-label={t("Remove this step")} onClick={() => onChange(steps.filter((_, j) => j !== i))}><IconTrash size={16} /></ActionIcon></Tooltip>
                  </Group>
                </Group>
              </Stack>
            </Section>
          );
        })}
        <div className="sec px-5 py-4">
          <Text size="sm" fw={500} mb={8}>{t("Add a step")}</Text>
          <div className="adds">
            <Button variant="default" size="sm" px={6} leftSection={<IconMath size={16} />} onClick={() => add(newMath())}>{t("Math")}</Button>
            <Button variant="default" size="sm" px={6} leftSection={<IconBolt size={16} />} onClick={() => add(newDecision())}>{t("Decision")}</Button>
            <Button variant="default" size="sm" px={6} leftSection={<IconFilter size={16} />} onClick={() => add(newKeep())}>{t("Keep rows")}</Button>
          </div>
        </div>
      </div>
    </>
  );
}

// stepSays is what a step does, in one line.
function stepSays(s: Step): string {
  if (s.kind === "math") return s.math.trim() ? s.math.replace(/\*/g, "×").replace(/ \/ /g, " ÷ ").replace(/[[\]]/g, "") : t("Not filled in yet");
  if (s.kind === "keep") {
    const cs = s.when.filter((c) => c.column && c.op).map((c) => [c.column, opOf(c.op)?.label ?? "", c.valueColumn || c.value, c.value2 ? t("and {value}", { value: c.value2 }) : ""].filter(Boolean).join(" "));
    return cs.length === 0 ? t("Pick which rows") : cs.length === 1 ? t("Where {condition}", { condition: cs[0]! }) : t("By {n} conditions", { n: cs.length });
  }
  const answers = [...s.branches.map((b) => b.say === "math" ? t("a number") : b.label.trim()), s.otherSay === "math" ? t("a number") : s.otherwise.trim()].filter(Boolean);
  const all = [...new Set(answers)];
  return all.length ? new Intl.ListFormat(locale, { type: "disjunction" }).format(all.slice(0, 5)) : t("Not filled in yet");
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

const stepIcon = (s: Step): Icon => s.kind === "math" ? IconMath : s.kind === "keep" ? IconFilter : IconBolt;

// StepName is a step's name, whether it adds a column or changes one,
// and how a decision is laid out.
function StepName({ step, cols, onChange }: { step: Step; cols: Column[]; onChange: (s: Step) => void }) {
  if (step.kind === "keep") {
    return (
      <Toggle fullWidth value={step.match === "none" ? "out" : "in"} aria-label={t("What to do with the rows")} onChange={(v) => onChange({ ...step, match: v === "out" ? "none" : step.match === "none" ? "all" : step.match })}
        data={[{ value: "in", label: t("Keep only rows where") }, { value: "out", label: t("Leave out rows where") }]} />
    );
  }
  // A step can change a number or words column made before it, such as
  // pushing Value down for customers in debt.
  const changeable = cols.filter((c) => c.from !== "list" || c.kind === "number").map((c) => c.name);
  return (
    <Two>
      <Input.Wrapper label={t("It makes")} labelElement="div" className="min-w-0">
        <Toggle fullWidth value={step.replace ? "change" : "new"} aria-label={t("It makes")} onChange={(v) => onChange({ ...step, replace: v === "change", name: "" })} data={[
          { value: "new", label: t("A new column") },
          { value: "change", label: t("A change") },
        ]} />
      </Input.Wrapper>
      {step.replace ? (
        <Select label={t("Column to change")} placeholder={t("Pick a column")} searchable data={[...new Set(changeable)]} value={step.name || null}
          onChange={(v) => onChange({ ...step, name: v ?? "" })} leftSection={<IconColumns size={14} />} />
      ) : (
        <TextInput label={step.kind === "math" ? t("Name the number") : t("Name the decision")} maxLength={80}
          placeholder={step.kind === "math" ? t("Value") : t("Action")} value={step.name} onChange={(e) => onChange({ ...step, name: e.currentTarget.value })} />
      )}
      {step.kind === "decision" && (
        <div className="full">
          <Toggle fullWidth value={step.layout} aria-label={t("How it decides")} onChange={(v) => onChange(switchLayout(step, v as DecisionStep["layout"]))} data={[
            { value: "if", label: t("If and otherwise") },
            { value: "pick", label: t("Pick by one column") },
          ]} />
        </div>
      )}
    </Two>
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

function KeepBody({ step, cols, showProblems, onChange }: { step: KeepStep; cols: Column[]; showProblems?: boolean; onChange: (s: KeepStep) => void }) {
  const out = step.match === "none";
  return (
    <div className="soft">
      <Stack gap={8}>
        <ConditionGroup conds={step.when} match={out ? "any" : step.match} columns={cols} showProblems={showProblems}
          onChange={(when, match) => onChange({ ...step, when, match: out ? "none" : match })} />
        <Text size="xs" c="dimmed">{out ? t("Those rows are left out of the result, downloads and the API.") : t("The other rows are left out of the result, downloads and the API.")}</Text>
      </Stack>
    </div>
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
        <div className="min-w-[120px] flex-1">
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

function DecisionBody({ step, cols, showProblems, check, onChange }: {
  step: DecisionStep; cols: Column[]; showProblems?: boolean; check?: SolutionStepCheck; onChange: (s: DecisionStep) => void;
}) {
  const setBranch = (i: number, b: Branch) => onChange({ ...step, branches: step.branches.map((x, j) => j === i ? b : x) });
  const removeBranch = (i: number) => onChange({ ...step, branches: step.branches.filter((_, j) => j !== i) });
  const keepNote = step.replace ? t("Left empty, {name} stays as it was.", { name: step.name || t("the column") }) : undefined;
  const hits = (i: number) => {
    const n = check ? check.rules[i] ?? 0 : undefined;
    return n === undefined ? null : <Text size="xs" c={n ? "dimmed" : "orange"}>{n === 1 ? t("1 row in the last try") : t("{n} rows in the last try", { n })}</Text>;
  };
  const other = (
    <div className="soft">
      <Text size="sm" fw={600} mb={6}>{t("Otherwise")}</Text>
      <Answer say={step.otherSay} value={step.otherwise} cols={cols} placeholder={step.replace ? t("Leave as it was") : t("No visit")} keepNote={keepNote}
        onChange={(otherSay, otherwise) => onChange({ ...step, otherSay, otherwise })} />
    </div>
  );
  if (step.layout === "pick") {
    const col = cols.find((c) => c.name === step.pick);
    const used = new Set(step.branches.flatMap((b) => splitValues(b.when[0]?.value ?? "")).map((v) => v.toLowerCase()));
    const left = (col?.values ?? []).filter((v) => !used.has(v.toLowerCase()));
    const branchFor = (value: string): Branch => ({ ...newBranch({ ...emptyCond(step.pick), op: "one_of", value }) });
    return (
      <Stack gap={8}>
        <Select label={t("Look at")} placeholder={t("Pick a column")} searchable data={columnData(cols.filter((c) => c.kind !== "number" && c.kind !== "chance"))} value={step.pick || null}
          leftSection={<KindIcon kind={col?.kind ?? ""} />} inputWrapperOrder={["label", "input", "description"]}
          description={col && col.values.length > 0 ? t("Values in your list: {values}", { values: col.values.slice(0, 8).join(", ") + (col.values.length > 8 ? "…" : "") }) : undefined}
          onChange={(v) => onChange({ ...step, pick: v ?? "", branches: step.branches.map((b) => ({ ...b, when: [{ ...emptyCond(v ?? ""), op: "one_of", value: b.when[0]?.value ?? "" }] })) })} />
        {step.branches.map((b, i) => (
          <div key={b.key} className="soft">
            <div className="line-pair">
              <Autocomplete size="sm" data={left} value={b.when[0]?.value ?? ""} placeholder={t("Pick or type values")} aria-label={t("When it is")}
                onChange={(value) => setBranch(i, { ...b, when: [{ ...emptyCond(step.pick), op: "one_of", value }] })} />
              <IconArrowRight size={16} color="var(--mimir-faint)" />
              <Group gap={4} wrap="nowrap" align="flex-start">
                <div className="min-w-0 flex-1"><Answer say={b.say} value={b.say === "math" ? b.math : b.label} cols={cols} placeholder={t("1,000,000")} onChange={(say, v) => setBranch(i, say === "math" ? { ...b, say, math: v } : { ...b, say, label: v })} /></div>
                <ActionIcon variant="subtle" color="gray" mt={4} className="shrink-0" aria-label={t("Remove this")} disabled={step.branches.length === 1} onClick={() => removeBranch(i)}><IconX size={14} /></ActionIcon>
              </Group>
            </div>
            {hits(i)}
          </div>
        ))}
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
      </Stack>
    );
  }
  return (
    <Stack gap={8}>
      {step.branches.map((b, i) => (
        <div key={b.key} className="soft">
          <Stack gap={8}>
            {(step.branches.length > 1 || hits(i)) && (
              <Group justify="space-between" wrap="nowrap">
                <Group gap="xs"><Text size="xs" fw={600} c="dimmed">{i === 0 ? t("First check") : t("Else, if")}</Text>{hits(i)}</Group>
                {step.branches.length > 1 && <ActionIcon size="sm" variant="subtle" color="gray" aria-label={t("Remove this check")} onClick={() => removeBranch(i)}><IconX size={14} /></ActionIcon>}
              </Group>
            )}
            <ConditionGroup conds={b.when} match={b.match} columns={cols} showProblems={showProblems} onChange={(when, match) => setBranch(i, { ...b, when, match })} />
            <div className="grid items-start gap-x-2 gap-y-1 @lg:grid-cols-[44px_minmax(0,1fr)]">
              <Text size="sm" fw={600} className="@lg:pt-[7px] @lg:text-right">{t("then")}</Text>
              <Answer say={b.say} value={b.say === "math" ? b.math : b.label} cols={cols} placeholder={t("Visit this week")}
                onChange={(say, v) => setBranch(i, say === "math" ? { ...b, say, math: v } : { ...b, say, label: v })} />
            </div>
          </Stack>
        </div>
      ))}
      <Button variant="subtle" size="compact-sm" leftSection={<IconPlus size={14} />} className="self-start" onClick={() => onChange({ ...step, branches: [...step.branches, newBranch()] })}>{t("Add another check")}</Button>
      {other}
      <Text size="xs" c="dimmed">{t("Checks run from the top. The first that holds gives the answer.")}</Text>
    </Stack>
  );
}

// suggestions are ready-made steps that fit the columns there are: the
// common ones, filled in, so people only pick a condition.
function suggestions(cols: Column[], steps: Step[]): { label: string; make: () => Step }[] {
  const out: { label: string; make: () => Step }[] = [];
  // A question that already answers chance × amount, such as an order
  // forecast, needs no Value: multiplying again would count the chance
  // twice.
  const { chance, amount, already } = valuePair(cols);
  const names = new Set(cols.map((c) => c.name));
  if (chance && amount && !already && !amount.expected && !steps.some((s) => s.kind === "math" && s.math.includes(ref(chance.name)) && s.math.includes(ref(amount.name)))) {
    const name = names.has(t("Value")) ? t("Expected value") : t("Value");
    out.push({ label: t("{name} = {a} × {b}", { name, a: chance.name, b: amount.name }), make: () => newMath(name, `${ref(chance.name)} * ${ref(amount.name)}`) });
  }
  // A chance reads more easily as a percent.
  if (chance && !steps.some((s) => s.kind === "math" && s.math.includes(`${ref(chance.name)} * 100`))) {
    out.push({ label: t("{name} as a percent", { name: chance.name }), make: () => newMath(t("{name} %", { name: chance.name }), `round(${ref(chance.name)} * 100, 1)`) });
  }
  // The number most likely ranked by: the last number a step made, else
  // the last number answer.
  const target = [...cols].reverse().find((c) => c.kind === "number" && c.from === "step") ?? [...cols].reverse().find((c) => c.kind === "number" && c.from === "answer");
  if (target) {
    out.push({
      label: t("Push down when…"),
      make: () => ({ ...newDecision(target.name), replace: true, branches: [{ ...newBranch(), say: "math", math: "0" }] }),
    });
    out.push({
      label: t("Put first when…"),
      make: () => ({ ...newDecision(target.name), replace: true, branches: [{ ...newBranch(), say: "math", math: `${ref(target.name)} + highest(${ref(target.name)})` }] }),
    });
  }
  out.push({ label: t("Leave out when…"), make: () => newKeep("none") });
  // The words column with the fewest values, such as a category: an id
  // has a value for every row.
  const groups = cols.filter((c) => c.from !== "step" && c.kind === "words" && c.values.length >= 2 && c.values.length <= 12)
    .sort((a, b) => a.values.length - b.values.length)[0];
  if (groups) {
    out.push({
      label: t("A different number for each {name}", { name: groups.name }),
      make: (): DecisionStep => ({
        ...newDecision(t("{name} number", { name: groups.name })), layout: "pick", pick: groups.name,
        branches: groups.values.map((v) => ({ ...newBranch({ ...emptyCond(groups.name), op: "one_of", value: v }), key: newKey() })),
      }),
    });
  }
  return out;
}

// stepsReady tells whether every step can be saved.
export const stepsReady = (steps: Step[], columns: Column[]) =>
  steps.every((s, i) => { const cols = stepColumns(columns, steps.slice(0, i)); return !stepProblem(s, cols, cols.map((c) => c.name)); });

// sendable are the steps that can be saved, for a preview while others
// are still being filled in.
export const sendable = (steps: Step[], columns: Column[]) =>
  steps.filter((s, i) => { const cols = stepColumns(columns, steps.slice(0, i)); return !stepProblem(s, cols, cols.map((c) => c.name)); });
