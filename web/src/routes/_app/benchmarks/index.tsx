import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Group, Modal, NumberInput, Select, Stack, Text, TextInput, Textarea, ThemeIcon } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPlus, IconTrophy, IconUpload } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { BenchmarkService } from "../../../api/gen/mimir/v1/benchmark_pb";
import { DatasetKind } from "../../../api/gen/mimir/v1/training_pb";
import { allBenchmarkQueries, listBenchmarks, listDatasets } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Row, RowList } from "../../../components/ui";
import { Page } from "../../../components/Page";
import { headlineText } from "../../../lib/benchmark";
import { ago } from "../../../lib/format";
import { count } from "../../../lib/templates";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/benchmarks/")({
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

  return (
    <Page
      title={t("Benchmarks")}
      crumbs={[{ label: t("Models"), to: "/models" }, { label: t("Benchmarks") }]}
      intro={t("A fixed test every model takes the same way, so you can see which is really better. Its rows are kept out of training from then on, and a model that saw some of them before gets no place until you teach it again.")}
      actions={data.benchmarks.length > 0 && <Button leftSection={<IconPlus size={18} />} disabled={tables.length === 0} onClick={() => setAdding(true)}>{t("New benchmark")}</Button>}
    >
      {data.benchmarks.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <ThemeIcon size={44} radius="xl" variant="light" mx="auto" mb="sm"><IconTrophy size={22} /></ThemeIcon>
          <Text fw={650}>{t("No benchmarks yet")}</Text>
          <Text c="dimmed" mb="md">
            {tables.length === 0
              ? t("Upload a table of examples first; a benchmark keeps some of its rows aside as the test.")
              : t("Pick a table of examples and keep a fifth of its rows aside. Every model taught from it is then scored on those same rows.")}
          </Text>
          {tables.length > 0 && <Group justify="center"><Button leftSection={<IconPlus size={18} />} onClick={() => setAdding(true)}>{t("New benchmark")}</Button></Group>}
        </Card>
      ) : (
        <RowList>
          {data.benchmarks.map((b) => (
            <Row
              key={b.id}
              tone={b.leaderName !== "" ? "ok" : b.scored > 0 ? "warn" : "idle"}
              icon={<IconTrophy size={20} />}
              title={<Group gap="xs" wrap="nowrap"><AnchorLink fw={650} truncate to="/benchmarks/$id" params={{ id: b.id }} c="inherit">{b.name}</AnchorLink><Badge variant="light" color="gray">{b.kind === "number" ? t("Numbers") : t("Labels")}</Badge></Group>}
              detail={<>
                {b.scored === 0
                  ? t("No model scored yet")
                  : b.leaderName === ""
                  ? noBest(b.scored)
                  : <>{t("Best so far:")}{" "}<Text span fw={600} c="var(--mantine-color-text)">{b.leaderName}</Text>, {headlineText(b, b.leaderHeadline)} · {count(b.scored, "model")}{" "}{t("scored")}</>}
                <br />{b.rows.toLocaleString()}{" "}{t("rows from")}{" "}{b.datasetName || t("deleted examples")}{" "}{t("· answers")}{" "}{b.target}{" "}{t("· made")}{" "}{ago(b.createTime)}
              </>}
            >
              <ButtonLink size="xs" variant="default" to="/benchmarks/$id" params={{ id: b.id }}>{t("Open")}</ButtonLink>
            </Row>
          ))}
        </RowList>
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
        <Group justify="flex-end">
          <Button variant="default" onClick={close}>{t("Cancel")}</Button>
          <Button loading={create.isPending} disabled={!datasetId || name.trim() === ""}
            onClick={() => create.mutate({ name: name.trim(), description: description.trim(), datasetId: datasetId!, share: csv ? 0 : percent / 100, csv })}>{t("Make the benchmark")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
