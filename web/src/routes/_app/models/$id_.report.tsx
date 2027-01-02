import { createQueryOptions } from "@connectrpc/connect-query";
import { Alert, Button, Group, List, Select, Stack, Text } from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconPrinter } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { z } from "zod";

import { message, transport } from "../../../api/client";
import { ModelService } from "../../../api/gen/mimir/v1/model_pb";
import { getJob, getModel, listArchitectures, modelQuality, whoAmI } from "../../../api/queries";
import { GroupScores, groupsIntro, worseText } from "../../../components/Fairness";
import { Pane, Side } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { saysChange } from "../../../lib/changes";
import { explains } from "../../../lib/explain";
import { ago } from "../../../lib/format";
import { kind, learnsWith } from "../../../lib/algorithms";
import { gradeWord, overall } from "../../../lib/grade";
import type { SearchMethod } from "../../../api/gen/mimir/v1/training_pb";
import { locale, t } from "../../../i18n";

// The model report: one page for a manager or an auditor on what a
// model does, what it learned from, how good it is overall and for each
// group, whether its questions changed, and its limits. Printed or saved
// as a PDF from the browser.
export const Route = createFileRoute("/_app/models/$id_/report")({
  validateSearch: z.object({ split: z.string().optional() }),
  loader: ({ context, params }) => Promise.all([
    context.queryClient.ensureQueryData(getModel(params.id)),
    context.queryClient.ensureQueryData(listArchitectures),
  ]),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/models">{t("Back to models")}</Link>
    </Alert>
  ),
  component: ModelReport,
});

const of100 = (share: number) => t("{n} of 100", { n: Math.round(share * 100) });
const num = (v: number) => v.toLocaleString(locale, { maximumFractionDigits: 2 });

// Section is one part of the report, kept whole on a printed page.
function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Pane title={title} className="report-section">
      {children}
    </Pane>
  );
}

function ModelReport() {
  const { id } = Route.useParams();
  const { split } = Route.useSearch();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery(getModel(id));
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: me } = useSuspenseQuery(whoAmI);
  const m = data.model!;
  const arch = archs.architectures.find((a) => a.name === m.architecture);
  const number = arch?.output === "number";
  const { data: quality } = useQuery(modelQuality(m.id));
  // The run and its examples are for people who may teach models.
  const canSeeRun = me.permissions.includes("models.write") && m.jobId !== "";
  const { data: run } = useQuery({ ...getJob(m.jobId), enabled: canSeeRun });
  const job = run?.job;
  const r = job?.report;
  const splits = explains(m, arch) && m.jobId !== "" && me.permissions.includes("models.predict");
  const groups = useQuery({ ...createQueryOptions(ModelService.method.checkGroups, { modelId: m.id, column: split ?? "" }, { transport }), enabled: splits, staleTime: 10 * 60_000, retry: false });
  const g = groups.data;

  const columns = m.columns.length > 0 ? m.columns.filter((c) => c.kind !== "photo" && c.kind !== "id").map((c) => c.name) : m.features;
  const checked = Number(quality?.weekFeedback ?? 0n);
  const today = new Date().toLocaleDateString(locale, { year: "numeric", month: "long", day: "numeric" });

  const limits: string[] = [];
  if (r && r.examples > 0n) {
    if (r.onTraining) limits.push(t("Nothing was kept aside when it was taught, so its score is on rows it learned from and is likely higher than it will be on new rows."));
    else if (r.kind === "class" || r.kind === "ranked") limits.push(t("On new rows like its examples, it likely gets between {low} and {high} of 100 right.", { low: Math.round(r.accuracyLow * 100), high: Math.round(r.accuracyHigh * 100) }));
    else if (r.kind === "number") limits.push(t("On new rows like its examples, it is likely off by {low} to {high} on average.", { low: num(r.maeLow), high: num(r.maeHigh) }));
    if (r.baseline > 0 && r.accuracy > 0 && r.accuracy - r.baseline < 0.05) limits.push(t("It does barely better than always answering {label}, which gets {n} right.", { label: r.baselineLabel, n: of100(r.baseline) }));
  }
  if (!number && m.labels.length > 0) limits.push(t("It only ever answers one of: {labels}. Anything else is outside what it knows.", { labels: m.labels.join(", ") }));
  if (columns.length > 0) limits.push(t("It reads only these columns: {columns}. Anything else about a case doesn't change its answer.", { columns: columns.join(", ") }));
  if (g && g.groups.some((x) => x.few)) limits.push(t("Some groups have under 20 rows to score, too few to tell how it does for them."));
  if (quality?.dropped) limits.push(t("In the last week it got fewer answers right than when it was taught."));
  if (quality?.dataChanged) limits.push(t("Its recent questions look different from its examples, so its score may no longer hold."));
  limits.push(t("It learns from past examples, so it repeats their patterns, including unfair ones. Check its groups before it decides anything about people."));

  return (
    <Page
      title={t("Model report: {name}", { name: m.name })}
      crumbs={[{ label: t("Your models"), to: "/models" }, { label: m.name, to: `/models/${m.id}` }, { label: t("Report") }]}
      intro={t("Made {date} by {name}. {type}{version}.", { date: today, name: me.user?.name || me.user?.email || "", type: arch?.title ?? m.architecture, version: m.updateTime ? t(", last learned {when}", { when: ago(m.updateTime) }) : "" })}
      actions={<Group gap="xs" className="no-print"><Button leftSection={<IconPrinter size={18} />} onClick={() => window.print()}>{t("Save as PDF")}</Button><ButtonLink variant="default" to="/models/$id" params={{ id: m.id }}>{t("Back to the model")}</ButtonLink></Group>}
    >
      <Text size="sm" c="dimmed" className="no-print">{t("Save it as a PDF or print it from here; your browser asks where. The buttons and menus are left out of the page.")}</Text>

      <Side min={320}>
      <Section title={t("What it does")}>
        <Text size="sm">{m.description || t("No description yet. Add one on the model's Settings tab.")}</Text>
        <Text size="sm" c="dimmed" mt={6}>{number ? t("It answers with a number.") : m.labels.length > 0 ? t("It answers with one of: {labels}.", { labels: m.labels.join(", ") }) : arch?.description}</Text>
        {arch && <Text size="sm" mt={6}>{t("How it learns: {kind}.", { kind: r?.method ? methodName(r.method, number) : learnsWith(arch) })}{arch.algorithm ? " " + t("Technically: {algorithm}.", { algorithm: arch.algorithm.replace(/\.$/, "") }) : ""}</Text>}
      </Section>

      <Section title={t("Limits")}>
        <List size="sm" spacing={4}>
          {limits.map((l) => <List.Item key={l}>{l}</List.Item>)}
        </List>
      </Section>
      </Side>

      <Side min={320}>
      {job && (
        <Section title={t("What it learned from")}>
          <Stack gap="xs">
            <Text size="sm">{t("Examples: {name}", { name: job.datasetName || t("not kept") })}</Text>
            <Text size="sm">{t("Taught: {when}", { when: ago(job.endTime ?? job.createTime) })}</Text>
            {r && r.examples > 0n && <Text size="sm">{r.onTraining ? t("Scored on the {n} rows it learned from", { n: r.examples.toLocaleString(locale) }) : t("Scored on {n} rows it never learned from", { n: r.examples.toLocaleString(locale) })}</Text>}
            {columns.length > 0 && <Text size="sm">{columns.length === 1 ? t("Reads 1 column") : t("Reads {n} columns", { n: columns.length })}</Text>}
          </Stack>
        </Section>
      )}

      <Section title={t("How good it is")}>
        <Stack gap={6}>
          {r && overall(r) && <Text size="sm" fw={600}>{t("Verdict: {word}, compared with doing nothing.", { word: gradeWord(overall(r)!.grade) })}</Text>}
          {r && r.examples > 0n && (r.kind === "class" || r.kind === "ranked") && <Text size="sm">{t("When taught: {right} right (likely {low} to {high}).", { right: of100(r.accuracy), low: Math.round(r.accuracyLow * 100), high: Math.round(r.accuracyHigh * 100) })}{r.baseline > 0 ? " " + t("Always answering {label} would get {n}.", { label: r.baselineLabel, n: of100(r.baseline) }) : ""}</Text>}
          {r && r.examples > 0n && r.kind === "number" && <Text size="sm">{t("When taught: off by {mae} on average (likely {low} to {high}); {close} within 10% of the real answer.", { mae: num(r.mae), low: num(r.maeLow), high: num(r.maeHigh), close: of100(r.within10) })}</Text>}
          {(!r || r.examples === 0n) && m.accuracy > 0 && <Text size="sm">{t("When taught: {right} right.", { right: of100(m.accuracy) })}</Text>}
          <Text size="sm">{checked > 0 ? t("In use over the last 7 days: {right} {what}, on {n} answers that apps checked.", { right: of100(quality?.weekAccuracy ?? 0), what: number ? t("close") : t("right"), n: checked.toLocaleString(locale) }) : t("In use: no app has sent back the right answers yet, so there's no score from real use.")}</Text>
        </Stack>
      </Section>

      </Side>

      <Side min={320}>
      {splits && (
        <Section title={t("Fair across groups")}>
          {groups.error ? <Text size="sm" c="dimmed">{message(groups.error)}</Text> : !g ? <Text size="sm" c="dimmed">{t("Scoring each group…")}</Text> : g.column === "" ? <Text size="sm" c="dimmed">{t("Its examples have no column to split by.")}</Text> : (
            <Stack gap="sm">
              <Select className="no-print" label={t("Split by")} data={g.columns} value={g.column} onChange={(v) => v && void navigate({ to: "/models/$id/report", params: { id }, search: { split: v }, replace: true })} allowDeselect={false} searchable  />
              <Text size="sm" c="dimmed">{t("Split by {column}.", { column: g.column })}{" "}{groupsIntro(g)}</Text>
              {worseText(g) ? <Alert color="red" variant="light" icon={<IconAlertTriangle />}>{worseText(g)}</Alert> : <Text size="sm">{t("No group does much worse than the rest. Groups with under 20 rows are too few to tell.")}</Text>}
              <GroupScores x={g} />
            </Stack>
          )}
        </Section>
      )}

      <Section title={t("Have its questions changed?")}>
        {!quality?.dataChecked ? <Text size="sm" c="dimmed">{t("Its questions haven't been compared with its examples yet. They are checked every hour for a model that reads a table, photos or sounds and was taught here.")}</Text>
          : quality.dataQuestions < 100n ? <Text size="sm" c="dimmed">{t("Not enough questions in the last week to tell: it needs at least 100.")}</Text>
          : quality.dataChanges.length === 0 ? <Text size="sm">{t("No. The last week's {n} questions look like the examples it learned from.", { n: quality.dataQuestions.toLocaleString(locale) })}</Text>
          : (
            <List size="sm" spacing={4}>
              {quality.dataChanges.map((c) => {
                const { title, more } = saysChange(c);
                return <List.Item key={c.of + c.column}><b>{title}</b>{c.aLot ? ` (${t("a lot")})` : ""}{more ? `: ${more}` : "."}</List.Item>;
              })}
            </List>
          )}
      </Section>

      </Side>
    </Page>
  );
}

// methodName says what a "Best of several" search kept, in words.
function methodName(m: SearchMethod, number: boolean) {
  const name = (k: string) => kind(k, number)?.name ?? k;
  if (m.kind !== "stack") return t("Best of several, which kept {kind}", { kind: name(m.kind) });
  return t("Best of several, which kept a mix of {kinds}", { kinds: m.parts.map((p) => `${name(p.kind)} ${Math.round(p.weight * 100)}%`).join(", ") });
}
