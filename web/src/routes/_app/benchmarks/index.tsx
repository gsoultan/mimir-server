import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Group, Modal, NumberInput, Select, Stack, Text, TextInput, Textarea } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPlus, IconTrophy, IconUpload } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { useState } from "react";

import { message } from "../../../api/client";
import { BenchmarkService } from "../../../api/gen/mimir/v1/benchmark_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { allBenchmarkQueries, listBenchmarks, listDatasets } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Entry, Lines, Note, Pane, Says, Side, Tag } from "../../../components/kit";
import { Page } from "../../../components/Page";
import { headlineText } from "../../../lib/benchmark";
import { ago } from "../../../lib/format";
import { count } from "../../../lib/templates";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/benchmarks/")({
  validateSearch: z.object({ pick: z.string().optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listBenchmarks),
    context.queryClient.ensureQueryData(listDatasets),
  ]),
  component: Benchmarks,
});

function Benchmarks() {
  const { data } = useSuspenseQuery(listBenchmarks);
  const { data: datasets } = useSuspenseQuery(listDatasets);
  const tables = datasets.datasets.filter((d) => d.kind === DatasetKind.TABLE);
  const [adding, setAdding] = useState(false);
  const search = Route.useSearch();
  const navigate = useNavigate();

  const picked = data.benchmarks.find((b) => b.id === search.pick) ?? data.benchmarks[0];
  const go = (pick: string) => void navigate({ to: "/benchmarks", search: { pick }, replace: true });

  return (
    <Page
      title={t("Who is best?")}
      crumbs={[{ label: t("Your models"), to: "/models" }, { label: t("Who is best?") }]}
      intro={t("Give several models the same test. The best one is on top. Its rows are kept out of training from then on, and a model that saw some of them before gets no place until you teach it again.")}
    >
      {data.benchmarks.length === 0 ? (
        <Pane title={t("No benchmarks yet")}
          intro={tables.length === 0
            ? t("Upload a table of examples first; a benchmark keeps some of its rows aside as the test.")
            : t("Pick a table of examples and keep a fifth of its rows aside. Every model taught from it is then scored on those same rows.")}
          end={tables.length > 0 && <Button leftSection={<IconPlus size={18} />} onClick={() => setAdding(true)}>{t("New benchmark")}</Button>} />
      ) : (
        <Side min={320}>
          <Pane title={t("Your tests")} end={<ButtonLink variant="default" to="/training" search={{ part: "side" }}>{t("Put two trainings side by side")}</ButtonLink>}>
            <Lines label={t("Your tests")}>
              {data.benchmarks.map((b) => (
                <Entry key={b.id} on={b.id === picked?.id} onPick={() => go(b.id)} icon={<IconTrophy size={20} />} title={b.name}
                  text={t("{models}, {rows} rows", { models: count(b.scored, "model"), rows: b.rows.toLocaleString() })} />
              ))}
              <Entry on={false} onPick={() => setAdding(true)} icon={<IconPlus size={20} />} title={t("Make a new test")}
                text={tables.length === 0 ? t("Upload a table of examples first; a benchmark keeps some of its rows aside as the test.") : t("Pick rows with the right answers")} />
            </Lines>
            <Note tone="tip">{t("A fair test uses rows that no model has learned from.")}</Note>
          </Pane>
          {picked && (
            <Pane grow={1.4} title={<AnchorLink c="inherit" fz="inherit" fw="inherit" to="/benchmarks/$id" params={{ id: picked.id }} className="break-words">{picked.name}</AnchorLink>}
              intro={<>{picked.rows.toLocaleString()}{" "}{t("rows from")}{" "}{picked.datasetName || t("deleted examples")}{" "}{t("· answers")}{" "}{picked.target}{" "}{t("· made")}{" "}{ago(picked.createTime)}</>}
              actions={<Tag>{picked.kind === "number" ? t("Numbers") : t("Labels")}</Tag>}
              end={<ButtonLink to="/benchmarks/$id" params={{ id: picked.id }}>{t("Open")}</ButtonLink>}>
              {picked.scored === 0 ? <Says>{t("No model scored yet")}</Says>
                : picked.leaderName === "" ? <Note tone="look">{noBest(picked.scored)}</Note>
                : <Note tone="good" title={t("Best so far:")}>{picked.leaderName}, {headlineText(picked, picked.leaderHeadline)} · {count(picked.scored, "model")}{" "}{t("scored")}</Note>}
            </Pane>
          )}
        </Side>
      )}
      <NewBenchmark open={adding} onClose={() => setAdding(false)} tables={tables.map((d) => ({ value: d.id, label: t("{name} ({n2} rows)", { name: d.name, n2: d.rows.toLocaleString() }) }))} />
    </Page>
  );
}

// noBest says why a test with scores has no best model: all it scored saw
// some of its rows while learning.
function noBest(scored: number) {
  return scored === 1
    ? t("1 model scored, but it saw some of the rows while learning. Teach it again for a fair score.")
    : t("{n} models scored, but all of them saw some of the rows while learning. Teach one again for a fair score.", { n: scored });
}

function NewBenchmark({ open, onClose, tables }: { open: boolean; onClose: () => void; tables: { value: string; label: string }[] }) {
  const queryClient = useQueryClient();
  const [datasetId, setDatasetId] = useState<string | null>(tables.at(0)?.value ?? null);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [percent, setPercent] = useState<number>(20);
  const [csv, setCsv] = useState<Uint8Array>();
  const [csvName, setCsvName] = useState("");
  const create = useMutation(BenchmarkService.method.createBenchmark, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allBenchmarkQueries });
      notifications.show({ message: t("{name} is ready, with {rows} rows.", { name: res.benchmark?.name, rows: res.benchmark?.rows }) });
      close();
    },
  });
  const close = () => {
    setName(""); setDescription(""); setCsv(undefined); setCsvName(""); create.reset();
    onClose();
  };
  const pickFile = async (file: File | undefined) => {
    if (!file) { setCsv(undefined); setCsvName(""); return; }
    setCsv(new Uint8Array(await file.arrayBuffer()));
    setCsvName(file.name);
  };

  return (
    <Modal opened={open} onClose={close} title={t("New benchmark")} radius="lg" centered>
      <Stack gap="md">
        {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
        <TextInput label={t("Name")} placeholder={t("Fruit test")} value={name} onChange={(e) => setName(e.currentTarget.value)} required />
        <Textarea label={t("What it tests")} placeholder={t("Optional")} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} />
        <Select label={t("Examples")} data={tables} value={datasetId} onChange={setDatasetId} allowDeselect={false}
          description={t("The test rows come from this table, and training on it leaves them out.")} />
        {csv ? (
          <Group gap="xs">
            <Text size="sm">{t("Test rows:")}{" "}<b>{csvName}</b></Text>
            <Button size="compact-xs" variant="subtle" onClick={() => pickFile(undefined)}>{t("Use rows from the table instead")}</Button>
          </Group>
        ) : (
          <>
            <NumberInput label={t("Rows to keep aside")} suffix="%" min={5} max={50} value={percent} onChange={(v) => setPercent(Number(v) || 20)}
              description={t("A fifth is usually enough: plenty to judge by, and most of the examples still go into learning.")} />
            <Button component="label" variant="default" leftSection={<IconUpload size={18} />}>{t("Or upload the test rows")}<input type="file" accept=".csv,text/csv" hidden onChange={(e) => pickFile(e.currentTarget.files?.[0])} />
            </Button>
          </>
        )}
        <Group justify="flex-end" wrap="wrap">
          <Button variant="default" onClick={close}>{t("Cancel")}</Button>
          <Button loading={create.isPending} disabled={!datasetId || name.trim() === ""}
            onClick={() => create.mutate({ name: name.trim(), description: description.trim(), datasetId: datasetId!, share: csv ? 0 : percent / 100, csv })}>{t("Make the benchmark")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
