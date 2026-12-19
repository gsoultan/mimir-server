import { useMutation } from "@connectrpc/connect-query";
import { useMediaQuery } from "@mantine/hooks";
import { Alert, Badge, Button, Card, Group, Paper, Progress, SegmentedControl, Stack, Table, Text, Title } from "@mantine/core";
import { IconAlertTriangle, IconBolt, IconCheck, IconFlask, IconInfoCircle, IconSparkles } from "@tabler/icons-react";
import { useQueryClient } from "@tanstack/react-query";

import { message } from "../api/client";
import type { AdviseKindResponse, KindReason, QuickTestResult } from "../api/gen/mimir/v1/training_pb";
import { TrainingService } from "../api/gen/mimir/v1/training_pb";
import { adviseKind } from "../api/queries";
import { kind } from "../lib/algorithms";
import { number as fmt } from "../lib/report";
import { t } from "../i18n";

export type Goal = "best" | "explain" | "small";

const pct = (x: number) => `${Math.round(x * 100)}%`;

// score says a quick-test score the way people read it: right in 100, or
// R² for a number.
function score(v: number, num: boolean) {
  return num ? t("R² {v}", { v: fmt(v, 2) }) : t("{n} right in 100", { n: Math.round(v * 100) });
}

// reasonText words one reason for or against a kind.
export function reasonText(r: KindReason, num: boolean): string {
  const n = Number(r.n), of = Number(r.of);
  const name = (f: string) => kind(f, num)?.name ?? f;
  switch (r.code) {
    case "boost_usual": return t("It wins most often on tables like this one.");
    case "few_rows_forest": return t("With {n} rows, a forest is less likely to learn the rows by heart.", { n: n.toLocaleString() });
    case "tiny_table": return t("With only {n} rows and {of} columns, a simple sum of weights is the safest choice.", { n: n.toLocaleString(), of });
    case "explain": return t("You can see how much each column pushes every answer up or down.");
    case "explain_cost": return t("It may be a few points less accurate than boosted trees. Run the quick test to see how many.");
    case "small": return t("It makes the smallest model and answers fastest.");
    case "categories_trees": return t("{n} of the {of} columns are categories. Trees use them as they are.", { n, of });
    case "categories_spread": return t("{n} of the {of} columns are categories, which it has to turn into many yes-or-no columns.", { n, of });
    case "empty_trees": return t("{pct} of the cells are empty. Trees handle empty cells themselves.", { pct: pct(r.share) });
    case "empty_filled": return t("{pct} of the cells are empty, and it has to fill them in first.", { pct: pct(r.share) });
    case "rows_plenty": return t("{n} rows is plenty for boosted trees.", { n: n.toLocaleString() });
    case "rows_few_boost": return t("Only {n} rows: boosted trees can learn them by heart.", { n: n.toLocaleString() });
    case "weights_readable": return t("Its weights can be read and explained.");
    case "text_words": return n === 1 ? t("The text column is read as the words it uses.") : t("The {n} text columns are read as the words they use.", { n });
    case "rare_answer": return t("Only {pct} of the answers are \"{label}\". Its scores are judged against always giving the other answer.", { pct: pct(r.share), label: r.name });
    case "svm_slow": return t("Slow on {n} rows: it's made for up to about 10,000.", { n: n.toLocaleString() });
    case "knn_slow": return t("Slow and large on {n} rows, because it keeps every row.", { n: n.toLocaleString() });
    case "knn_many_columns": return t("With {n} columns, \"most similar\" gets blurry.", { n });
    case "bayes_linked": return t("It assumes the columns don't depend on each other, which is rarely quite true.");
    case "gives_away": return n > 1
      ? t("\"{name}\" and {more} other columns give the answer away. Take them out, or the model will do far worse in use.", { name: r.name, more: n - 1 })
      : t("\"{name}\" gives the answer away. Take it out, or the model will do far worse in use.", { name: r.name });
    case "test_best": return t("Best in the quick test: {score}.", { score: score(r.share, num) });
    case "test_close": return t("Too close to call against {name} in the quick test, so it keeps the usual choice.", { name: name(r.name) });
    case "test_small": return t("In the quick test it was within {pts} points of the best, and it's the smallest.", { pts: Math.round(r.share * 100) });
    case "test_cost": return t("In the quick test it was {pts} points below {name}.", { pts: Math.round(r.share * 100), name: name(r.name) });
  }
  return "";
}

// Seen sums up what mimir saw in a table, in a row of small facts.
function Seen({ a }: { a: AdviseKindResponse }) {
  const p = a.profile!;
  const facts = [
    t("{n} rows", { n: Number(p.rows).toLocaleString() }),
    p.inputs === 1 ? t("1 column to learn from") : t("{n} columns to learn from", { n: p.inputs }),
    p.categories > 0 ? (p.categories === 1 ? t("1 is a category") : t("{n} are categories", { n: p.categories })) : "",
    p.texts > 0 ? (p.texts === 1 ? t("1 is text") : t("{n} are text", { n: p.texts })) : "",
    p.empty >= 0.005 ? t("{pct} of cells empty", { pct: pct(p.empty) }) : t("no empty cells"),
    !p.number && p.labels >= 2 ? (p.rare < 0.2 ? t("only {pct} are \"{label}\"", { pct: pct(p.rare), label: p.rareLabel }) : t("answers fairly even")) : "",
    p.dated ? t("dated by {name}", { name: p.dated }) : "",
  ].filter(Boolean);
  return (
    <Paper p="md" radius="md" bg="var(--mantine-color-default-hover)">
      <Text size="sm" fw={600} mb={6}>{t("What mimir saw in your data")}</Text>
      <Group gap={6} wrap="wrap">
        {facts.map((f) => <Badge key={f} variant="default" radius="sm" size="lg" tt="none" fw={500}>{f}</Badge>)}
      </Group>
    </Paper>
  );
}

// KindAdvice recommends a kind of model for a table: what mimir saw in
// it, what matters most to the person, the kind that fits with its
// reasons, and a quick test that teaches each kind on a sample and lets
// the result overrule the rules.
export function KindAdvice({ datasetId, number: num, goal, onGoal, advice, onUse, chosen }: {
  datasetId: string; number: boolean; goal: Goal; onGoal: (g: Goal) => void;
  advice?: AdviseKindResponse; onUse: (arch: string) => void; chosen: string;
}) {
  const qc = useQueryClient();
  const test = useMutation(TrainingService.method.quickTest, {
    onSuccess: () => qc.invalidateQueries({ queryKey: adviseKind(datasetId, goal, num).queryKey.slice(0, 2) }),
  });
  const top = advice?.kinds[0];
  const k = top ? kind(top.family, num) : undefined;
  const result = advice?.test ?? test.data?.test;
  const narrow = useMediaQuery("(max-width: 30em)");
  return (
    <Stack gap="md" mt="md">
      {advice?.profile && <Seen a={advice} />}
      <div>
        <Text size="sm" fw={600} mb={6}>{t("What matters most to you?")}</Text>
        <SegmentedControl value={goal} onChange={(v) => onGoal(v as Goal)} fullWidth orientation={narrow ? "vertical" : "horizontal"} withItemsBorders={false}
          styles={{ root: { backgroundColor: "var(--mantine-color-gray-1)", border: "1px solid var(--mantine-color-gray-3)" } }} data={[
          { value: "best", label: t("Best answers") },
          { value: "explain", label: t("Easy to explain") },
          { value: "small", label: t("Small and fast") },
        ]} />
        <Text size="xs" c="dimmed" mt={6}>
          {goal === "explain" ? t("For when people need to see why it decided, such as loans or hiring.")
            : goal === "small" ? t("For phones and other small devices, or thousands of answers a second.")
            : t("It picks what is likely to be right most often. The usual choice.")}
        </Text>
      </div>
      {top && k && (
        <Card withBorder radius="md" padding="lg" style={{ borderColor: "var(--mantine-color-teal-6)", borderWidth: 2 }}>
          <Group justify="space-between" wrap="wrap" gap="xs">
            <Group gap="xs"><Badge leftSection={<IconSparkles size={12} />}>{t("Recommended for your data")}</Badge></Group>
            {chosen === top.architecture
              ? <Badge color="teal" variant="light" leftSection={<IconCheck size={12} />}>{t("Chosen")}</Badge>
              : <Button size="xs" onClick={() => onUse(top.architecture)}>{t("Use this")}</Button>}
          </Group>
          <Title order={3} fz="lg" mt="xs">{k.name}</Title>
          <Text size="sm" c="dimmed">{k.idea}</Text>
          <Stack gap={4} mt="sm">
            {top.reasons.map((r, i) => reasonText(r, num) && (
              <Group key={i} gap={8} wrap="nowrap" align="flex-start">
                <IconCheck size={16} className="mt-0.5 shrink-0 text-[var(--mantine-color-teal-6)]" />
                <Text size="sm">{reasonText(r, num)}</Text>
              </Group>
            ))}
            {top.warnings.map((r, i) => reasonText(r, num) && (
              <Group key={`w${i}`} gap={8} wrap="nowrap" align="flex-start">
                <IconInfoCircle size={16} className="mt-0.5 shrink-0 text-[var(--mantine-color-orange-6)]" />
                <Text size="sm">{reasonText(r, num)}</Text>
              </Group>
            ))}
          </Stack>
        </Card>
      )}
      {result ? <QuickResult r={result} num={num} onUse={onUse} chosen={chosen} /> : (
        <Paper withBorder p="md" radius="md">
          <Group justify="space-between" wrap="wrap" gap="sm">
            <div className="min-w-0 flex-1">
              <Group gap={6}><IconFlask size={18} /><Text fw={600}>{t("Not sure? Run a quick test")}</Text></Group>
              <Text size="sm" c="dimmed">{t("It teaches each kind on up to 2,000 of your rows and ranks them on rows they didn't learn from. About a minute. If it disagrees with the recommendation, the test wins.")}</Text>
            </div>
            <Button variant="default" leftSection={<IconBolt size={16} />} loading={test.isPending} onClick={() => test.mutate({ datasetId, number: num })}>{t("Run a quick test")}</Button>
          </Group>
          {test.isPending && <Text size="xs" c="dimmed" mt="xs">{t("Teaching each kind on a sample of your rows…")}</Text>}
          {test.error && <Alert mt="sm" color="red" icon={<IconAlertTriangle size={18} />}>{message(test.error)}</Alert>}
        </Paper>
      )}
    </Stack>
  );
}

function QuickResult({ r, num, onUse, chosen }: { r: QuickTestResult; num: boolean; onUse: (arch: string) => void; chosen: string }) {
  const ok = r.tries.filter((q) => !q.failed);
  const lo = num ? Math.min(0, ...ok.map((q) => q.plain)) : 0;
  return (
    <Paper withBorder p="md" radius="md">
      <Group gap={6}><IconFlask size={18} /><Text fw={600}>{t("Quick test")}</Text></Group>
      <Text size="sm" c="dimmed" mb="sm">
        {Number(r.rows) < Number(r.of)
          ? t("Each kind learned from {rows} of your {of} rows, scored on rows it didn't learn from, 5 times over.", { rows: Number(r.rows).toLocaleString(), of: Number(r.of).toLocaleString() })
          : t("Each kind learned from your {rows} rows, scored on rows it didn't learn from, 5 times over.", { rows: Number(r.rows).toLocaleString() })}
      </Text>
      {r.close && <Alert color="yellow" variant="light" mb="sm" icon={<IconInfoCircle size={18} />}><Text size="sm">{t("The best two are too close to call: on new rows either could come out ahead. The recommendation keeps the simpler or usual one.")}</Text></Alert>}
      <Table.ScrollContainer minWidth={340}>
        <Table fz="sm" verticalSpacing={6}>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>{t("Kind")}</Table.Th>
              <Table.Th>{num ? t("Explains (R²)") : t("Right in 100")}</Table.Th>
              {!num && <Table.Th visibleFrom="sm">{t("Likely on new rows")}</Table.Th>}
              <Table.Th visibleFrom="sm">{t("Time")}</Table.Th>
              <Table.Th />
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {r.tries.map((q, i) => (
              <Table.Tr key={q.family} bg={i === 0 && !q.failed ? "var(--mantine-color-teal-light)" : undefined}>
                <Table.Td><Text size="sm" fw={600}>{kind(q.family, num)?.name ?? q.family}</Text>{i === 0 && !q.failed && <Text size="xs" c="teal" fw={600}>{t("Best in the quick test")}</Text>}</Table.Td>
                <Table.Td>
                  {q.failed ? <Text size="sm" c="dimmed">{t("couldn't learn")}</Text> : (
                    <Group gap={8} wrap="nowrap">
                      <Progress value={((q.plain - lo) / (1 - lo)) * 100} color={i === 0 ? "teal" : "gray"} size="sm" className="min-w-16 flex-1" />
                      <Text size="sm" fw={600} w={40} ta="right">{num ? fmt(q.plain, 2) : Math.round(q.plain * 100)}</Text>
                    </Group>
                  )}
                </Table.Td>
                {!num && <Table.Td visibleFrom="sm" c="dimmed" className="whitespace-nowrap">{q.failed ? "–" : `${Math.round(q.low * 100)}–${Math.round(q.high * 100)}`}</Table.Td>}
                <Table.Td visibleFrom="sm" c="dimmed" className="whitespace-nowrap">{t("{n} s", { n: Math.max(1, Math.round(Number(q.millis) / 1000)) })}</Table.Td>
                <Table.Td>
                  {!q.failed && q.architecture && (chosen === q.architecture
                    ? <IconCheck size={16} className="text-[var(--mantine-color-teal-6)]" aria-label={t("Chosen")} />
                    : <Button size="compact-xs" variant="subtle" onClick={() => onUse(q.architecture)}>{t("Use")}</Button>)}
                </Table.Td>
              </Table.Tr>
            ))}
            {!num && r.baselineLabel && (
              <Table.Tr>
                <Table.Td><Text size="sm" c="dimmed">{t("Always \"{label}\"", { label: r.baselineLabel })}</Text><Text size="xs" c="dimmed">{t("doing nothing, to beat")}</Text></Table.Td>
                <Table.Td>
                  <Group gap={8} wrap="nowrap">
                    <Progress value={r.baseline * 100} color="gray.5" size="sm" className="min-w-16 flex-1" />
                    <Text size="sm" c="dimmed" w={40} ta="right">{Math.round(r.baseline * 100)}</Text>
                  </Group>
                </Table.Td>
                <Table.Td visibleFrom="sm" /><Table.Td visibleFrom="sm" /><Table.Td />
              </Table.Tr>
            )}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
      {num && <Text size="xs" c="dimmed" mt="xs">{t("R² is the share of the miss it removes compared with guessing the average: 1 is perfect, 0 no better.")}</Text>}
    </Paper>
  );
}

// adviceScores are each kind's quick-test score, by architecture, for the
// list of kinds.
export function adviceScores(a?: AdviseKindResponse): Map<string, number> {
  return new Map((a?.test?.tries ?? []).filter((q) => !q.failed).map((q) => [q.architecture, q.plain]));
}

