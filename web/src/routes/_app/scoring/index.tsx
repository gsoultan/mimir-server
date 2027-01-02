import { useMutation } from "@connectrpc/connect-query";
import { Button, NativeSelect, Select, TextInput } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconLayoutGrid, IconListCheck, IconRoute, IconUpload } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Suspense, useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import type { SavedConnection } from "../../../api/gen/mimir/v1/connection_pb";
import { ScoringService } from "../../../api/gen/mimir/v1/scoring_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { allScoringQueries, listArchitectures, listDatasets, listModels, listScorings, whoAmI } from "../../../api/queries";
import { ConnectionPicker } from "../../../components/Connections";
import { Acts, Entry, Lines, Note, Page, Pane, Pick, Says, Side, Small } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { QueryEditor } from "../../../components/QueryBuilder";
import { ScoringTag, scoringText, ScoringView } from "../../../components/ScoringView";
import { bytes } from "../../../lib/format";
import { repeats, scores, waiting } from "../../../lib/scoring";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/scoring/")({
  validateSearch: z.object({ model: z.string().optional(), dataset: z.string().optional(), open: z.string().optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listScorings),
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listArchitectures),
    context.queryClient.ensureQueryData(listDatasets),
  ]),
  component: Scorings,
});

function Scorings() {
  const { model, dataset, open } = Route.useSearch();
  const navigate = Route.useNavigate();
  const { data } = useSuspenseQuery({ ...listScorings, refetchInterval: (q) => (q.state.data?.scorings.some(waiting) ? 2000 : false) });
  const { data: models } = useSuspenseQuery(listModels);
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const fit = models.models.filter((m) => scores(archs.architectures.find((a) => a.name === m.architecture)));
  const shown = data.scorings.find((s) => s.id === open) ?? data.scorings[0];

  return (
    <Page
      title={t("Ask about a whole list")}
      crumbs={[{ label: t("Try a model"), to: "/try" }, { label: t("Ask about a whole list") }]}
      intro={t("Give it a list. You get the same list back, with an answer on every row.")}
      actions={
        <Acts>
          {/* Plan visits also works without a model, from a priority column. */}
          <ButtonLink variant="default" to="/visits/new" leftSection={<IconRoute size={18} />}>{t("Plan visits")}</ButtonLink>
          <ButtonLink variant="default" to="/solutions/new" leftSection={<IconLayoutGrid size={18} />}>{t("Make a solution from it")}</ButtonLink>
        </Acts>
      }
    >
      <Side min={320}>
        {fit.length === 0 ? (
          <Pane title={t("Nothing can answer a list yet")} end={<ButtonLink to="/models/build">{t("Build a model")}</ButtonLink>}>
            <Says>{t("Teach a model from a table first. Models that read a row of a table can score a whole list.")}</Says>
          </Pane>
        ) : (
          <NewScoring key={`${model}-${dataset}`} modelId={model} datasetId={dataset} models={fit.map((m) => ({ value: m.id, label: m.name }))}
            onMade={(id) => navigate({ search: { open: id } })} />
        )}
        <Pane title={t("Lists you asked about")}>
          {data.scorings.length === 0 ? (
            <Says>{t("Nothing scored yet")}. {t("Pick a model and a list of rows, like this month's customers, and get each one's answer in a file to download.")}</Says>
          ) : (
            <>
              <Lines label={t("Lists you asked about")}>
                {data.scorings.map((s) => (
                  <Entry key={s.id} on={s.id === shown?.id} title={s.name} text={scoringText(s)} icon={<IconListCheck />} right={<ScoringTag s={s} />}
                    onPick={() => void navigate({ search: { model, dataset, open: s.id } })} />
                ))}
              </Lines>
              {shown && (
                <Suspense fallback={<Says>{t("Loading…")}</Says>}>
                  <ScoringView key={shown.id} id={shown.id} onDeleted={() => navigate({ search: { model, dataset } })} />
                </Suspense>
              )}
            </>
          )}
        </Pane>
      </Side>
    </Page>
  );
}

// NewScoring asks a model about a whole list: which model, where the rows
// are, and whether to do it once or again and again.
function NewScoring({ modelId, datasetId, models, onMade }: { modelId?: string; datasetId?: string; models: { value: string; label: string }[]; onMade: (id: string) => void }) {
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: datasets } = useSuspenseQuery(listDatasets);
  const canConnect = me.permissions.includes("databases.query");
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE).map((d) => ({ value: d.id, label: t("{name} ({n2} rows)", { name: d.name, n2: Number(d.rows).toLocaleString() }) }));
  const [model, setModel] = useState<string | null>(models.find((m) => m.value === modelId)?.value ?? models.at(0)?.value ?? null);
  // A dataset picked on its own page comes in as datasetId.
  const given = tables.find((d) => d.value === datasetId)?.value;
  const [source, setSource] = useState(given ? "dataset" : "upload");
  const [file, setFile] = useState<{ name: string; csv: Uint8Array }>();
  const [dataset, setDataset] = useState<string | null>(given ?? tables.at(0)?.value ?? null);
  const [conn, setConn] = useState<SavedConnection>();
  const [query, setQuery] = useState("");
  const [bucket, setBucket] = useState<SavedConnection>();
  const [path, setPath] = useState("");
  const [repeat, setRepeat] = useState("0");
  const [name, setName] = useState("");
  const create = useMutation(ScoringService.method.createScoring, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allScoringQueries });
      notifications.show({ message: t("Scoring {name}.", { name: res.scoring?.name }) });
      setFile(undefined); setName(""); setRepeat("0");
      onMade(res.scoring!.id);
    },
  });
  const fetched = source === "database" || source === "storage";
  const ready = !!model && (
    (source === "upload" && !!file)
    || (source === "dataset" && !!dataset)
    || (source === "database" && !!conn && !!query.trim())
    || (source === "storage" && !!bucket));
  const submit = () => create.mutate({
    modelId: model!,
    name: name.trim(),
    csv: source === "upload" ? file?.csv : undefined,
    datasetId: source === "dataset" ? dataset! : "",
    connection: source === "database" ? { connectionId: conn?.id ?? "" } : undefined,
    query: source === "database" ? query.trim() : "",
    bucket: source === "storage" ? { connectionId: bucket?.id ?? "" } : undefined,
    path: source === "storage" ? path.trim() : "",
    repeatSeconds: fetched ? BigInt(repeat) : 0n,
  });
  const sources = [
    { value: "upload", label: t("A file") },
    { value: "dataset", label: t("Data already in mimir") },
    ...(canConnect ? [{ value: "database", label: t("A database or an app") }, { value: "storage", label: t("Online storage") }] : []),
  ];
  const again = repeat !== "0";

  return (
    <Pane label={t("Ask about a new list")} end={<Button size="md" loading={create.isPending} disabled={!ready} onClick={submit}>{t("Start")}</Button>}>
      {create.error && <Note tone="look">{message(create.error)}</Note>}
      <Small>{t("1. Pick the model")}</Small>
      <Select label={t("Model")} data={models} value={model} onChange={setModel} allowDeselect={false} searchable
        description={t("It answers every row, from the columns it learned from. Other columns come along untouched.")} />
      <Small>{t("2. Pick the rows")}</Small>
      <NativeSelect label={t("Where the rows are")} value={source} onChange={(e) => setSource(e.currentTarget.value)} data={sources} />
      {source === "upload" && (
        <Dropzone accept={["text/csv", ".csv"]} multiple={false} maxSize={64 << 20} className="k-box"
          onDrop={async ([f]) => f && setFile({ name: f.name, csv: new Uint8Array(await f.arrayBuffer()) })}
          onReject={() => notifications.show({ color: "red", message: t("Choose a .csv file of up to 64 MB.") })}>
          <div className="pointer-events-none flex flex-col items-center gap-1 py-3 text-center">
            <IconUpload size={22} aria-hidden />
            <b className="k-name">{file ? file.name : t("Drop your .csv file here")}</b>
            <span className="k-says">{file ? bytes(file.csv.length) : t("with a header row; it needs no answer column")}</span>
          </div>
        </Dropzone>
      )}
      {source === "dataset" && (
        tables.length === 0
          ? <Says>{t("No tables of examples yet.")}</Says>
          : <Select label={t("Examples")} data={tables} value={dataset} onChange={setDataset} allowDeselect={false}
            description={t("Handy for checking a model on rows whose answers you know: they stay in the results next to its answers.")} />
      )}
      {source === "database" && (
        <>
          <ConnectionPicker only={["database", "webapi"]} value={conn?.id ?? ""} onChange={(_, c) => setConn(c)} />
          {conn && (conn.kind === "webapi"
            ? <TextInput label={t("Path")} description={t("Added to the connection's address. The answer can be JSON or CSV; mimir finds the list of rows in it.")} placeholder="/customers?active=true" value={query} onChange={(e) => setQuery(e.currentTarget.value)} classNames={{ input: "font-mono" }} />
            : <QueryEditor connectionId={conn.id} query={query} onQuery={setQuery} keepLearning={again} stacked
                description={t("One row per thing to score, with the columns the model reads.")} placeholder="SELECT id, plan, monthly_bill, tenure_months FROM customers WHERE active" />)}
        </>
      )}
      {source === "storage" && (
        <>
          <ConnectionPicker only={["storage"]} value={bucket?.id ?? ""} onChange={(_, c) => setBucket(c)} />
          <TextInput label={t("File or folder")} placeholder="customers/2026-10.csv" description={t("A .csv file, or a folder of .csv files with the same header row.")}
            value={path} onChange={(e) => setPath(e.currentTarget.value)} />
        </>
      )}
      <Small>{t("3. When")}</Small>
      <div role="radiogroup" aria-label={t("When")} className="k-lines">
        <Pick on={!fetched || !again} onPick={() => setRepeat("0")} title={t("Just now")} text={t("Once")} />
        <Pick on={fetched && again} disabled={!fetched} onPick={() => setRepeat("86400")} title={t("Again and again")}
          text={fetched ? t("Each time, the rows are fetched again and the results replaced.") : t("For rows from a database, an app or online storage.")} />
      </div>
      {fetched && again && <NativeSelect label={t("Score it")} data={repeats.filter((r) => r.value !== "0")} value={repeat} onChange={(e) => setRepeat(e.currentTarget.value)} />}
      <TextInput label={t("Name")} placeholder={t("Optional")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
    </Pane>
  );
}
