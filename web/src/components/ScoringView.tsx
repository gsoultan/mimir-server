import { useMutation } from "@connectrpc/connect-query";
import { Button, NativeSelect, Progress, Table } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconDownload, IconPlayerPlay, IconPlayerStop, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";

import { message } from "../api/client";
import { ScoringService, type Scoring } from "../api/gen/mimir/v1/scoring_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import { allScoringQueries, getScoring } from "../api/queries";
import { ago, bytes } from "../lib/format";
import { progress, repeats, resultsURL, statusText, waiting } from "../lib/scoring";
import { Acts, Facts, Note, Says, Tag, Wide } from "./kit";
import { AnchorLink } from "./links";
import { t } from "../i18n";

// scoringTag says where a list someone asked about stands, in one word.
export function ScoringTag({ s }: { s: Scoring }) {
  if (s.error || s.status === JobStatus.FAILED) return <Tag tone="bad">{t("Failed")}</Tag>;
  if (waiting(s)) return <Tag tone="busy">{t("Scoring")}</Tag>;
  if (s.status === JobStatus.SUCCEEDED) return <Tag tone="good">{t("Done")}</Tag>;
  return <Tag>{t("Stopped")}</Tag>;
}

// scoringText is the line under a list's name: how many rows, and when.
export function scoringText(s: Scoring) {
  const when = s.repeatSeconds > 0n && s.nextRunTime ? t("next {nextRunTime}", { nextRunTime: ago(s.nextRunTime) }) : s.endTime ? t("last run {endTime}", { endTime: ago(s.endTime) }) : t("made {createTime}", { createTime: ago(s.createTime) });
  return `${s.modelName} · ${Number(s.rows) > 0 ? t("{n} rows", { n: Number(s.rows).toLocaleString() }) : s.sourceDetail} · ${when}`;
}

// ScoringView is one list someone asked about: how far it is, its first
// rows with the answers, and what can be done with it. onDeleted runs once
// it is gone.
export function ScoringView({ id, onDeleted, full }: { id: string; onDeleted: () => void | Promise<unknown>; full?: boolean }) {
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery({
    ...getScoring(id),
    refetchInterval: (q) => (q.state.data?.scoring && waiting(q.state.data.scoring) ? 1500 : false),
  });
  const s = data.scoring!;
  const refresh = () => queryClient.invalidateQueries({ queryKey: allScoringQueries });
  const run = useMutation(ScoringService.method.runScoring, { onSuccess: refresh });
  const cancel = useMutation(ScoringService.method.cancelScoring, { onSuccess: refresh });
  const repeat = useMutation(ScoringService.method.setScoringRepeat, { onSuccess: refresh });
  const remove = useMutation(ScoringService.method.deleteScoring, {
    onSuccess: async () => {
      await onDeleted();
      queryClient.removeQueries({ queryKey: getScoring(id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: s.name }) });
    },
  });
  const error = run.error ?? cancel.error ?? repeat.error ?? remove.error;
  const busy = waiting(s);
  const fetched = s.source === "database" || s.source === "storage";
  // The answer's columns come after the rows' own, starting at the last
  // one named predicted (or predicted_2 when the rows had one).
  const firstOurs = s.columns.findLastIndex((c) => /^predicted(_\d+)?$/.test(c));
  const rows = data.sample.slice(0, full ? undefined : 6);
  // Shown with the answer's columns first, so the answer stays in sight.
  const order = s.columns.map((_, i) => i);
  if (firstOurs > 0) order.splice(0, order.length, ...order.slice(firstOurs), ...order.slice(0, firstOurs));

  return (
    <>
      {error && <Note tone="look">{message(error)}</Note>}
      {!full && <Says>{t("Rows from")}{" "}{s.sourceDetail}{t(", answered by")}{" "}<AnchorLink to="/models/$id" params={{ id: s.modelId }}>{s.modelName}</AnchorLink>{" "}{t("· made by")}{" "}{s.createdBy} {ago(s.createTime)}</Says>}
      {Number(s.rows) > 0 && (
        <Facts min={130} items={[
          [t("rows answered"), t("{n1} of {n2}", { n1: Number(s.done).toLocaleString(), n2: Number(s.rows).toLocaleString() })],
          [t("rows it couldn't answer"), Number(s.failed).toLocaleString()],
          [s.runs === 1 ? t("time scored") : t("times scored"), String(s.runs)],
        ]} />
      )}
      {Number(s.failed) > 0 && <Says>{t("The problem column says why")}</Says>}
      {(busy || !!s.error || fetched || Number(s.rows) === 0) && (
        <div className="k-box">
          <b className="k-name">{statusText(s)}</b>
          {busy && <Progress value={progress(s)} animated aria-label={t("Progress")} />}
          {s.error && <Note tone="look">{s.error}</Note>}
          <span className="k-says">
            {s.runs > 0 ? (s.runs === 1 ? t("Run once") : t("Run {runs} times", { runs: s.runs })) : t("Not finished yet")}
            {s.endTime ? t(" · last {endTime}", { endTime: ago(s.endTime) }) : ""}
            {s.resultBytes > 0n ? t(" · results {resultBytes}", { resultBytes: bytes(s.resultBytes) }) : ""}
            {s.repeatSeconds > 0n && s.nextRunTime ? t(" · next {nextRunTime}", { nextRunTime: ago(s.nextRunTime) }) : ""}
          </span>
          {fetched && (
            <NativeSelect label={t("Score it again")} className="max-w-xs" data={repeats} value={s.repeatSeconds.toString()}
              onChange={(e) => { const v = e.currentTarget.value; repeat.mutate({ id, repeatSeconds: BigInt(v) }, { onSuccess: () => notifications.show({ message: v === "0" ? t("It won't run again on its own.") : t("Saved.") }) }); }} />
          )}
        </div>
      )}
      {rows.length > 0 && (
        <>
          <Wide label={t("First rows")}>
            <Table fz="sm" highlightOnHover>
              <Table.Thead>
                <Table.Tr>{order.map((i) => <Table.Th key={s.columns[i]} className="whitespace-nowrap" c={firstOurs >= 0 && i >= firstOurs ? "var(--k-go)" : undefined}>{s.columns[i]}</Table.Th>)}</Table.Tr>
              </Table.Thead>
              <Table.Tbody>
                {rows.map((r, i) => (
                  <Table.Tr key={i}>{order.map((k) => <Table.Td key={k} fw={k === firstOurs ? 700 : undefined} bg={firstOurs >= 0 && k >= firstOurs ? "var(--k-tint)" : undefined}>{r.values[k]}</Table.Td>)}</Table.Tr>
                ))}
              </Table.Tbody>
            </Table>
          </Wide>
          <Says>{t("The answers come first here. The download has every row with its columns in the order they came.")}</Says>
        </>
      )}
      <div className="k-end">
        <Acts>
          {s.resultBytes > 0n && <Button component="a" href={resultsURL(s.id)} download variant="light" leftSection={<IconDownload size={18} />}>{t("Download")}</Button>}
          {busy
            ? <Button variant="default" leftSection={<IconPlayerStop size={18} />} loading={cancel.isPending} onClick={() => cancel.mutate({ id })}>{t("Stop")}</Button>
            : <Button variant="default" leftSection={<IconPlayerPlay size={18} />} loading={run.isPending} onClick={() => run.mutate({ id })}>{fetched ? t("Fetch and score again") : t("Score again")}</Button>}
          <Button variant="light" color="red" leftSection={<IconTrash size={16} />} disabled={s.status === JobStatus.RUNNING} loading={remove.isPending} onClick={() => window.confirm(t("Delete {name} and its results?", { name: s.name })) && remove.mutate({ id })}>{t("Delete")}</Button>
        </Acts>
      </div>
    </>
  );
}
