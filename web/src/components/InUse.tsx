import { Alert, Code, Card, List, Switch, Text, Tooltip, Title } from "@mantine/core";
import { useMutation } from "@connectrpc/connect-query";
import { IconAlertCircle, IconAlertTriangle, IconHelpCircle } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { message } from "../api/client";
import { ModelService, type DataChange, type GetModelQualityResponse, type Model } from "../api/gen/mimir/v1/model_pb";
import { allModelQueries, modelQuality } from "../api/queries";
import { inList, isSeen, isUnsure, saysChange, toCheck } from "../lib/changes";
import { score } from "../lib/training";
import { locale, t } from "../i18n";
import { count } from "../lib/templates";

const day = 86_400_000;

// InUse shows how a model does on real questions: its answers each day,
// and of those apps sent the right answer for, how many it got.
export function InUse({ model: m, number, canWrite }: { model: Model; number: boolean; canWrite?: boolean }) {
  const { data } = useQuery(modelQuality(m.id));
  const days = new Map((data?.days ?? []).map((d) => [Number(d.day?.seconds ?? 0n) * 1000, d]));
  const today = Math.floor(Date.now() / day) * day;
  const span = Array.from({ length: 30 }, (_, i) => today - (29 - i) * day);
  const curl = `curl ${location.origin}/mimir.v1.PredictService/SendFeedback \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '{"predictionId": "<from the prediction>", ${number ? `"value": 42.5` : `"label": "${m.labels[0] ?? t("the right answer")}"`}}'`;

  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={2} mb="sm">{t("How it does in use, the last 30 days")}</Title>
      {data?.dropped && (
        <Alert color="orange" icon={<IconAlertTriangle />} mb="sm">{t("It got")}{" "}{Math.round(data.weekAccuracy * 100)}{" "}{t("of 100 right this week, by the answers apps sent back, against")}{" "}{Math.round(m.accuracy * 100)}{" "}{t("when it was trained. Look at its versions, or teach it again with newer examples.")}</Alert>
      )}
      <Unknown quality={data} />
      <DataCheck quality={data} />
      <div className="flex h-16 items-end gap-[2px]" role="img" aria-label={t("Answers each day for the last 30 days")}>
        {span.map((tick) => {
          const d = days.get(tick);
          const answers = Number(d?.answers ?? 0n), fb = Number(d?.feedback ?? 0n), ok = Number(d?.correct ?? 0n);
          const most = Math.max(1, ...[...days.values()].map((x) => Number(x.answers)));
          const label = `${new Date(tick).toLocaleDateString(locale, { month: "short", day: "numeric" })}: ${count(answers, "answer")}${fb > 0 ? t(", {n1} of {fb} checked", { n1: score(ok / fb, number), fb }) : ""}`;
          return (
            <Tooltip key={tick} label={label} withinPortal>
              <div className="flex h-full flex-1 flex-col justify-end">
                <div
                  className="rounded-sm"
                  style={{
                    height: `${answers > 0 ? Math.max(6, (answers / most) * 100) : 2}%`,
                    background: fb === 0 ? "var(--mantine-color-gray-4)" : ok / fb >= m.accuracy - 0.1 ? "var(--mantine-color-teal-6)" : "var(--mantine-color-orange-6)",
                  }}
                />
              </div>
            </Tooltip>
          );
        })}
      </div>
      <Text size="xs" c="dimmed" mt={4} mb="sm">{t("Last 30 days. Green days got about as many right as in training, orange fewer, grey had no answers sent back.")}</Text>
      <Text size="sm" c="dimmed" mb="xs">{t("Each prediction comes back with a predictionId. When your app learns the right answer, send it back, within 30 days:")}</Text>
      <Code block>{curl}</Code>
      <Retrain model={m} canWrite={!!canWrite} />
    </Card>
  );
}

// Retrain turns on teaching the model again on its own when it gets
// fewer answers right in use or its questions change a lot. The server
// says why when a model can't be.
function Retrain({ model: m, canWrite }: { model: Model; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const save = useMutation(ModelService.method.setRetrainOnAlert, {
    onSuccess: () => queryClient.invalidateQueries({ queryKey: allModelQueries }),
  });
  const on = save.isPending ? !!save.variables?.on : m.retrainOnAlert;
  return (
    <div className="mt-4">
      <Switch checked={on} disabled={!canWrite || save.isPending} onChange={(e) => save.mutate({ modelId: m.id, on: e.currentTarget.checked })}
        label={t("Teach it again on its own when it gets worse")}
        description={t("When it gets clearly fewer answers right, or its questions look different from what it learned from, mimir teaches it again: from its database rows fetched again, or with its checked answers added. At most once a week, and the new version goes live only if it does at least as well.")} />
      {save.error && <Alert color="red" icon={<IconAlertCircle />} mt="xs">{message(save.error)}</Alert>}
    </div>
  );
}

// Unknown says plainly when a model answers questions but no app sends
// the right answers back: how often it is right in use can't be known,
// so a drop from its score when taught can't be seen either.
function Unknown({ quality: q }: { quality?: GetModelQualityResponse }) {
  const asked = Number(q?.weekAnswers ?? 0n);
  if (!q || asked === 0 || q.weekFeedback > 0n) return null;
  return (
    <Alert color="gray" icon={<IconHelpCircle />} mb="sm" title={t("How often it is right in use is unknown")}>
      {asked === 1
        ? t("It answered one question this week, but no app sent the right answer back. mimir can't tell whether it does as well as when it was taught, or warn you when it gets worse. Send the right answers back as shown below, or answer the ones in its review queue.")
        : t("It answered {n} questions this week, but no app sent the right answers back. mimir can't tell whether it does as well as when it was taught, or warn you when it gets worse. Send the right answers back as shown below, or answer the ones in its review queue.", { n: asked.toLocaleString(locale) })}
    </Alert>
  );
}

function Changed({ c }: { c: DataChange }) {
  const { title, more } = saysChange(c);
  return <List.Item><b>{title}</b>{more ? `: ${more}` : "."}</List.Item>;
}

// Changes lists what changed: of photos or sounds the biggest change, since the
// others mostly come with it, and those in one line.
function Changes({ changes, ...list }: { changes: DataChange[]; spacing: number; my?: string; mt?: number }) {
  const seen = changes.filter(isSeen);
  return (
    <List size="sm" {...list}>
      {changes.filter((c) => !seen.includes(c) || c === seen[0]).map((c) => <Changed key={c.of + c.column} c={c} />)}
      {seen.length > 1 && <List.Item>{t("Also {list}.", { list: inList(seen.slice(1)) })}</List.Item>}
    </List>
  );
}

// WhatToDo is the way out of a big change.
function WhatToDo({ big }: { big: DataChange[] }) {
  const seen = big.find(isSeen);
  if (seen) {
    return <>{toCheck(seen)}{" "}{seen.of === "photo" ? t("Until then its answers may be less reliable. If photos look like this from now on, teach it again with some of them.") : t("Until then its answers may be less reliable. If sounds are like this from now on, teach it again with some of them.")}</>;
  }
  if (big.every(isUnsure)) return t("Something it is asked about may be new to it. Look at its last answers under Check answers, or teach it again with newer examples.");
  return t("Its answers may be less reliable. Check that the app asking still sends what it used to, or teach it again with newer examples.");
}

// DataCheck says whether the questions of the last week still look like
// the examples the model learned from. It needs no answers sent back.
function DataCheck({ quality: q }: { quality?: GetModelQualityResponse }) {
  if (!q?.dataChecked) return null;
  const asked = Number(q.dataQuestions);
  const big = q.dataChanges.filter((c) => c.aLot);
  const little = q.dataChanges.filter((c) => !c.aLot);
  if (asked < 100) {
    return <Text size="sm" c="dimmed" mb="sm">{t("Once it has been asked 100 questions in a week, this checks they still look like the examples it learned from.")}</Text>;
  }
  const head = big.some((c) => c.of === "photo") ? t("The photos it gets look different from what it learned from:")
    : big.some((c) => c.of === "sound") ? t("The sounds it gets are different from what it learned from:")
    : big.every(isUnsure) ? t("It gets questions it isn't sure about:")
    : t("The questions it gets look different from what it learned from:");
  return (
    <>
      {big.length > 0 && (
        <Alert color="orange" icon={<IconAlertTriangle />} mb="sm">{head}<Changes changes={big} spacing={4} my="xs" /><WhatToDo big={big} /></Alert>
      )}
      {little.length > 0 && (
        <Text component="div" size="sm" c="dimmed" mb="sm">{t("A little different lately:")}<Changes changes={little} spacing={2} mt={4} />
        </Text>
      )}
      {q.dataChanges.length === 0 && (
        <Text size="sm" c="dimmed" mb="sm">{t("The last {n} questions look like the examples it learned from.", { n: asked.toLocaleString(locale) })}</Text>
      )}
    </>
  );
}
