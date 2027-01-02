import { useQuery as useRpc } from "@connectrpc/connect-query";
import { useQuery } from "@tanstack/react-query";

import { PredictService } from "../api/gen/mimir/v1/model_pb";
import type { VisitForecast } from "../api/gen/mimir/v1/visit_pb";
import { listVisitForecasts } from "../api/queries";
import { t } from "../i18n";
import { percent } from "../lib/format";
import { fromHistory } from "../lib/history";
import { Bars, Line, Lines, Note, Pane, Tag } from "./kit";

// historyOf is the model from a history a model was taught as, if any.
function useHistoryOf(modelId: string): VisitForecast | undefined {
  const { data } = useQuery(listVisitForecasts);
  return data?.forecasts.find((f) => fromHistory(f) && modelId !== "" && (f.chanceModelId === modelId || f.amountModelId === modelId));
}

// listName names list i of a model from a history: its place among the
// lists, -1 the details and -2 the calendar.
function listName(f: VisitForecast, i: number): string {
  if (i === -1) return t("Details about each one");
  if (i === -2) return t("The calendar");
  return f.history?.logs[i]?.name.replaceAll("_", " ") || t("List {n}", { n: i + 1 });
}

// ListsBehind says, for a model from more than one list, how new each
// list's rows were when it was last taught, which lists fell behind the
// others, and a list that did not answer. It shows nothing for one list.
export function ListsBehind({ forecast: f }: { forecast: VisitForecast }) {
  const h = f.historyFindings;
  if (!h || !f.history) return null;
  const many = f.history.logs.length > 1 && h.newest.length > 0;
  if (!many && !f.error) return null;
  const stale = new Set(h.staleLists);
  return (
    <Pane title={stale.size > 0 ? t("Some lists fell behind") : t("Are all the lists still filled?")}
      intro={stale.size > 0
        ? t("Their newest rows are much older than the others'. They may have stopped being filled, so the answers lean on old rows. Check where they come from, then teach it again.")
        : t("As of the last teaching, every list had new rows.")}>
      {f.error && <Note tone="look" title={t("A list did not answer.")}>{f.error}</Note>}
      {many && (
        <Lines label={t("Lists")}>
          {f.history.logs.map((_, i) => (
            <Line key={i} tone={stale.has(i) ? "look" : undefined} title={listName(f, i)} text={h.newest[i] ? t("Newest row {date}", { date: h.newest[i] }) : t("No rows read")}>
              {stale.has(i) ? <Tag tone="look">{t("Fell behind")}</Tag> : h.newest[i] ? <Tag tone="good">{t("Up to date")}</Tag> : <Tag tone="look">{t("Empty")}</Tag>}
            </Line>
          ))}
        </Lines>
      )}
    </Pane>
  );
}

// ModelListsBehind is ListsBehind for a model's own page.
export function ModelListsBehind({ modelId }: { modelId: string }) {
  const f = useHistoryOf(modelId);
  return f ? <ListsBehind forecast={f} /> : null;
}

// ListsHelped adds up how much each column matters to a model from a
// history by the list it comes from, so people see which list helps.
export function ListsHelped({ modelId }: { modelId: string }) {
  const f = useHistoryOf(modelId);
  const h = f?.historyFindings;
  const lists = h?.columnLists ?? [];
  const { data } = useRpc(PredictService.method.explainModel, { modelId }, { enabled: !!f && lists.length > 0, retry: false });
  if (!f || !h || lists.length === 0 || !data || data.columns.length === 0) return null;
  const at = new Map(h.columns.map((c, i) => [c, lists[i]!] as const));
  const sums = new Map<number, number>();
  for (const c of data.columns) {
    const i = at.get(c.column);
    if (i === undefined) continue;
    sums.set(i, (sums.get(i) ?? 0) + c.share);
  }
  if (sums.size < 2) return null;
  const rows = [...sums].sort((a, b) => b[1] - a[1]);
  return (
    <Pane title={t("How much each list helps")} intro={t("Each clue's part in the answers, added up by the list it comes from.")}>
      <Bars top={1} rows={rows.map(([i, share]) => ({ name: listName(f, i), value: share, shown: percent(share), tone: share < 0.05 ? "soft" : undefined }))} />
      {rows.some(([, share]) => share < 0.05) && <Note tone="tip">{t("A list that helps very little can be taken out next time, which makes teaching faster.")}</Note>}
    </Pane>
  );
}
