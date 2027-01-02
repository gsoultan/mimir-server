import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Modal, Stack, Text, Textarea } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPencil, IconRefresh } from "@tabler/icons-react";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { VisitService, type ForecastQuery, type VisitForecast } from "../api/gen/mimir/v1/visit_pb";
import { allDatasetQueries, allModelQueries, allTrainingQueries, allVisitQueries } from "../api/queries";
import { t } from "../i18n";
import { Pane } from "./kit";
import { forecastTeaching, fromOrders } from "../lib/forecasts";
import { fromHistory } from "../lib/history";
import { QueryEditor } from "./QueryBuilder";
import { QueryText } from "./QueryText";

// tableName says which rows a query reads, in plain words.
function tableName(q: ForecastQuery): string {
  switch (q.table) {
    case "orders": return t("Orders");
    case "visits": return t("Visits");
    case "promos": return t("Promos");
    case "days_off": return t("Days off");
    case "details": return t("Details about each one");
  }
  const name = q.name.replaceAll("_", " ") || t("rows");
  return name.charAt(0).toUpperCase() + name.slice(1);
}

// ForecastQueries is the card for a model taught from a history or from
// orders, or an order forecast: the queries it reads its rows by, and a
// way to change each when it was wrong. modelId is the model whose
// page the card is on, which links to its own page, and to the model in
// use when this one was taught before it.
export function ForecastQueries({ f, canWrite, modelId = "" }: { f: VisitForecast; canWrite: boolean; modelId?: string }) {
  const [changing, setChanging] = useState<ForecastQuery>();
  const busy = forecastTeaching(f);
  const database = f.source === "database";
  // Each teaching makes a new model; the one in use is the newest.
  const newest = f.chanceModelId || f.amountModelId;
  const older = modelId !== "" && newest !== "" && modelId !== f.chanceModelId && modelId !== f.amountModelId;
  const link = modelId !== "" && <Link to="/visits/forecasts/$id" params={{ id: f.id }}>{t("Open its settings")}</Link>;
  return (
    <Pane title={t("Where it learns from")} intro={<>
        {!database
          ? fromHistory(f)
            ? t("Files you uploaded. If they were wrong, build the model again from the right files.")
            : t("Files you uploaded. Newer or corrected ones are uploaded on its own page.")
          : f.queries.length === 0
            ? t("A database. Only admins can see and change the queries.")
            : fromHistory(f) && (f.history?.logs.length ?? 0) + (f.history?.details ? 1 : 0) > f.queries.length
            ? t("Its lists come from more than one place. The database queries below are run again each time it learns; files stay as they were uploaded, and data in mimir is read as it is then.")
          : f.queries.length === 1
              ? t("A database query. It is run again each time it learns.")
              : t("{n} database queries. They are run again each time it learns.", { n: f.queries.length })}{" "}
        {link}
    </>}>
      {older && (
        <Text size="sm">
          {t("This is an older model. It was taught again since, and solutions that ask through its history or orders use the newest one.")}{" "}
          <Link to="/models/$id" params={{ id: newest }}>{t("Open the newest model")}</Link>
        </Text>
      )}
      {f.queries.length > 0 && (
        <Stack gap="lg">
          {f.queries.map((q) => (
            <div key={q.table + q.log}>
              <Group justify="space-between" wrap="wrap" gap="xs" mb="xs">
                <div className="min-w-0">
                  <Text fw={600}>{tableName(q)}</Text>
                  {q.connectionName && <Text size="sm" c="dimmed">{t("From {place}", { place: q.connectionName })}</Text>}
                </div>
                {canWrite && (
                  <Button variant="default" leftSection={<IconPencil size={18} />} disabled={busy} onClick={() => setChanging(q)}
                    aria-label={t("Change the query of {name}", { name: tableName(q) })}>{t("Change the query")}</Button>
                )}
              </Group>
              <QueryText text={q.query} connectionId={q.connectionId || f.connectionId} />
            </div>
          ))}
          {canWrite && busy && <Text size="sm" c="dimmed">{t("It is learning now. The queries can be changed when it finishes.")}</Text>}
        </Stack>
      )}
      {changing && <ChangeQuery f={f} q={changing} onClose={() => setChanging(undefined)} />}
    </Pane>
  );
}

// ChangeQuery replaces one query with the same builder it was first made
// with, and teaches the model again on the new rows.
function ChangeQuery({ f, q, onClose }: { f: VisitForecast; q: ForecastQuery; onClose: () => void }) {
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  // A connection that was typed in can't be browsed, so its query is text.
  // Each list may run on a connection of its own.
  const conn = q.connectionId || f.connectionId;
  const builder = conn !== "";
  const [query, setQuery] = useState(builder ? "" : q.query);
  const one = fromOrders(f);
  const changed = query.trim() !== "" && query.trim() !== q.query.trim();
  const save = useMutation(VisitService.method.setVisitForecastQuery, {
    onSuccess: async (res) => {
      for (const queryKey of [allVisitQueries, allTrainingQueries, allModelQueries, allDatasetQueries]) await queryClient.invalidateQueries({ queryKey });
      notifications.show({ color: "teal", message: t("The query was changed. It's learning from the new rows now.") });
      onClose();
      const run = res.forecast?.chanceJobId || res.forecast?.amountJobId;
      if (one && run) await navigate({ to: "/training/$id", params: { id: run } });
      else await navigate({ to: "/visits/forecasts/$id", params: { id: f.id } });
    },
  });
  const edit = (v: string) => { setQuery(v); save.reset(); };
  const columns = q.columns.join(", ");
  const label = tableName(q);
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Change the query")}</Text>} size={builder ? "xl" : "lg"} fullScreen={phone} centered radius="lg">
      <Stack gap="md">
        {builder ? (
          <QueryEditor connectionId={conn} label={label} query={query} onQuery={edit} startSql={q.query} names={q.columns}
            description={t("Build a new query, or write SQL starting from the one it reads now. The rows need these columns: {columns}.", { columns })} />
        ) : (
          <Textarea label={label} description={t("The rows need these columns: {columns}.", { columns })} value={query} onChange={(e) => edit(e.currentTarget.value)} autosize minRows={4} maxRows={14} ff="monospace" />
        )}
        {changed && (
          <Text size="sm" c="dimmed">
            {one
              ? t("It learns from scratch on the new rows and makes a new model. Until that is ready, the model now keeps answering; then solutions switch to the new one by themselves. An app that asks this model by its own id must be given the new id.")
              : t("It learns from scratch on the new rows. Plans keep using the models it has now until the new ones are ready.")}
          </Text>
        )}
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button leftSection={<IconRefresh size={18} />} loading={save.isPending} disabled={!changed}
            onClick={() => save.mutate({ id: f.id, table: q.table, log: q.log, query: query.trim(), teach: true })}>{t("Teach from the new query")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
