import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Checkbox, Group, List, Modal, Popover, ScrollArea, SegmentedControl, Stack, Text, TextInput, ThemeIcon, UnstyledButton } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCircleDashed, IconPlus, IconSearch, IconTable, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { DatasetService, type Dataset, type DatasetDeleteFailure, type DatasetUse } from "../../../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, listDatasets } from "../../../api/queries";
import { fromSource, kindIcon, kindText, madeByMimir, OriginBadge, origins, refreshHow, refreshedText, rowsText, UseLink, useKinds } from "../../../components/Datasets";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { RowList } from "../../../components/ui";
import { bytes } from "../../../lib/format";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/datasets/")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listDatasets),
  component: Datasets,
});

type Show = "yours" | "mimir";

function Datasets() {
  const { data } = useSuspenseQuery(listDatasets);
  const usesOf = new Map<string, DatasetUse[]>();
  for (const u of data.uses) usesOf.set(u.datasetId, [...(usesOf.get(u.datasetId) ?? []), u]);
  const yours = data.datasets.filter((d) => !madeByMimir(d));
  const mimirs = data.datasets.filter(madeByMimir);
  const [show, setShow] = useState<Show>("yours");
  const [q, setQ] = useState("");
  const list = (show === "yours" ? yours : mimirs).filter((d) => d.name.toLowerCase().includes(q.trim().toLowerCase()));
  // Only datasets shown can be picked, so a search never deletes one out
  // of sight. One a run is learning from right now can't be picked.
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [deleting, setDeleting] = useState(false);
  const busy = (d: Dataset) => (usesOf.get(d.id) ?? []).some((u) => u.busy);
  const pickable = list.filter((d) => !busy(d));
  const chosen = pickable.filter((d) => picked.has(d.id));
  const pick = (id: string, on: boolean) => setPicked((p) => {
    const next = new Set(p);
    if (on) next.add(id); else next.delete(id);
    return next;
  });
  const pickAll = (on: boolean) => setPicked(on ? new Set(pickable.map((d) => d.id)) : new Set());

  return (
    <Page
      title={t("Datasets")}
      intro={t("Rows you can teach models with and run solutions on. One dataset can feed many models and solutions. Ones read from a database or built from your history can be refreshed, and the rows each run learned from are kept.")}
    >
      {data.datasets.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <ThemeIcon size={44} radius="xl" variant="light" mx="auto" mb="sm"><IconTable size={22} /></ThemeIcon>
          <Text fw={650}>{t("No datasets yet")}</Text>
          <Text c="dimmed" mb="md">{t("When you teach a model, the examples you give it are saved here, so other models can learn from them too.")}</Text>
          <Group justify="center"><ButtonLink to="/models/build">{t("Build a model")}</ButtonLink></Group>
        </Card>
      ) : (
        <>
          <Group gap="sm" wrap="wrap">
            <SegmentedControl value={show} onChange={(v) => setShow(v as Show)} data={[
              { value: "yours", label: t("Yours ({n})", { n: yours.length }) },
              { value: "mimir", label: t("Made by mimir ({n})", { n: mimirs.length }) },
            ]} />
            <TextInput className="min-w-[200px] flex-1" leftSection={<IconSearch size={16} />} placeholder={t("Find by name")} value={q} onChange={(e) => setQ(e.currentTarget.value)} aria-label={t("Find by name")} />
          </Group>
          {show === "mimir" && (
            <Text size="sm" c="dimmed">{t("mimir makes these itself. An order forecast saves two tables each time it learns, and a model keeps its own copy of examples it shared when it learns again. Old ones can go once nothing needs them.")}</Text>
          )}
          {list.length === 0 ? (
            <Card withBorder padding="lg"><Text c="dimmed" size="sm">{q.trim() ? t("No dataset here has that in its name.") : show === "yours" ? t("Everything here was made by mimir.") : t("mimir hasn't made any tables of its own.")}</Text></Card>
          ) : (
            <>
              <Group gap="sm" justify="space-between" wrap="wrap" mih={36}>
                <Checkbox
                  disabled={pickable.length === 0}
                  checked={pickable.length > 0 && chosen.length === pickable.length}
                  indeterminate={chosen.length > 0 && chosen.length < pickable.length}
                  onChange={(e) => pickAll(e.currentTarget.checked)}
                  label={chosen.length === 0 ? t("Select all shown") : chosen.length === 1 ? t("1 dataset selected") : t("{n} datasets selected", { n: chosen.length })}
                />
                {chosen.length > 0 && (
                  <Group gap="xs">
                    <Button size="xs" variant="subtle" color="gray" onClick={() => pickAll(false)}>{t("Clear")}</Button>
                    <Button size="xs" color="red" variant="light" leftSection={<IconTrash size={16} />} onClick={() => setDeleting(true)}>
                      {chosen.length === 1 ? t("Delete 1 dataset…") : t("Delete {n} datasets…", { n: chosen.length })}
                    </Button>
                  </Group>
                )}
              </Group>
              <RowList>
                <ListHead />
                {list.map((d) => (
                  <DatasetRow key={d.id} d={d} uses={usesOf.get(d.id) ?? []} picked={picked.has(d.id)} onPick={busy(d) ? undefined : (on) => pick(d.id, on)} />
                ))}
              </RowList>
            </>
          )}
        </>
      )}
      {deleting && chosen.length > 0 && (
        <DeleteDatasets
          datasets={chosen}
          usesOf={usesOf}
          onDeleted={(ids) => setPicked((p) => new Set([...p].filter((id) => !ids.includes(id))))}
          onClose={() => setDeleting(false)}
        />
      )}
    </Page>
  );
}

// The list's columns from a tablet up: tick, icon, dataset, what uses it,
// when its rows were read, and Open. On a phone each row stacks.
const cols = "md:grid-cols-[20px_40px_minmax(0,1fr)_220px_170px_auto] md:items-center md:gap-4";

function ListHead() {
  return (
    <div className={`hidden px-5 py-2.5 md:grid ${cols}`}>
      <span /><span />
      {[t("Dataset"), t("Used by"), t("Rows read")].map((h) => <Text key={h} size="xs" fw={650} c="dimmed" tt="uppercase">{h}</Text>)}
      <span />
    </div>
  );
}

function DatasetRow({ d, uses, picked, onPick }: { d: Dataset; uses: DatasetUse[]; picked: boolean; onPick?: (on: boolean) => void }) {
  const Icon = kindIcon(d);
  const facts = [kindText[d.kind], rowsText(d), d.sizeBytes > 0n ? bytes(d.sizeBytes) : ""].filter(Boolean).join(" · ");
  const color = origins[d.origin]?.color ?? "gray";
  return (
    <div className={`grid grid-cols-[20px_40px_minmax(0,1fr)_auto] items-start gap-x-3 gap-y-1.5 px-4 py-3.5 md:px-5 ${cols}`}>
      <Checkbox
        className="mt-2.5 md:mt-0"
        checked={picked && Boolean(onPick)}
        disabled={!onPick}
        onChange={(e) => onPick?.(e.currentTarget.checked)}
        aria-label={onPick ? t("Select {name}", { name: d.name }) : t("{name} is in use right now, so it can't be deleted yet", { name: d.name })}
        title={onPick ? undefined : t("In use right now")}
      />
      <ThemeIcon size={40} radius="md" variant="light" color={color === "gray" ? "gray" : color}><Icon size={20} /></ThemeIcon>
      <div className="min-w-0">
        <Group gap={8} wrap="wrap" className="min-w-0" style={{ rowGap: 4 }}>
          <AnchorLink fw={650} to="/datasets/$id" params={{ id: d.id }} c="inherit" className="min-w-0 max-w-full truncate max-md:whitespace-normal max-md:line-clamp-2">{d.name}</AnchorLink>
          <OriginBadge d={d} />
        </Group>
        <Text size="sm" c="dimmed" className="md:truncate">
          {facts}
          {d.versions > 0 && <Text span size="xs" c="dimmed">{" · "}{d.versions === 1 ? t("1 earlier version") : t("{n} earlier versions", { n: d.versions })}</Text>}
        </Text>
      </div>
      <ButtonLink size="xs" variant="default" to="/datasets/$id" params={{ id: d.id }} className="md:hidden">{t("Open")}</ButtonLink>
      <div className="col-span-2 col-start-3 min-w-0 md:col-span-1 md:col-start-auto"><UsesCell uses={uses} /></div>
      <div className="col-span-2 col-start-3 min-w-0 md:col-span-1 md:col-start-auto">
        <Text size="sm">{refreshedText(d)}</Text>
        {refreshHow(d) && <Text size="xs" c="dimmed">{refreshHow(d)}</Text>}
      </div>
      <ButtonLink size="xs" variant="default" to="/datasets/$id" params={{ id: d.id }} className="hidden md:inline-flex">{t("Open")}</ButtonLink>
    </div>
  );
}

// UsesCell names what uses a dataset: two at most, or the first and a
// count that opens them all, so every row stays two lines tall.
function UsesCell({ uses }: { uses: DatasetUse[] }) {
  // Runs show on the dataset's own page; the list names what people use.
  const named = uses.filter((u) => u.kind !== "training_run");
  if (named.length === 0) {
    const runs = uses.length;
    return <Group gap={6} wrap="nowrap" c="dimmed"><IconCircleDashed size={15} /><Text size="sm" c="dimmed" truncate>{runs > 0 ? (runs === 1 ? t("1 training run") : t("{n} training runs", { n: runs })) : t("Nothing uses it yet")}</Text></Group>;
  }
  const shown = named.length > 2 ? named.slice(0, 1) : named;
  return (
    <Stack gap={3} className="min-w-0">
      {shown.map((u) => <UseLine key={u.kind + u.id} u={u} />)}
      {named.length > 2 && (
        <Popover width={300} position="bottom-start" shadow="lg" radius="lg" withinPortal>
          <Popover.Target>
            <UnstyledButton className="flex items-center gap-1.5 text-left" c="var(--mantine-primary-color-filled)">
              <IconPlus size={15} /><Text size="sm" fw={650} c="inherit">{t("{n} more", { n: named.length - 1 })}</Text>
            </UnstyledButton>
          </Popover.Target>
          <Popover.Dropdown>
            <Text fw={700} mb={4}>{t("Used by {n} things", { n: named.length })}</Text>
            <ScrollArea.Autosize mah={320} type="auto">
              <Stack gap={10}>
                {Object.entries(useKinds).filter(([k]) => named.some((u) => u.kind === k)).map(([k, kind]) => (
                  <div key={k}>
                    <Text size="xs" fw={650} c="dimmed" tt="uppercase" mb={4}>{groupNames[k] ?? kind.label}</Text>
                    <Stack gap={4}>{named.filter((u) => u.kind === k).map((u) => <UseLine key={u.id} u={u} link />)}</Stack>
                  </div>
                ))}
              </Stack>
            </ScrollArea.Autosize>
          </Popover.Dropdown>
        </Popover>
      )}
    </Stack>
  );
}

const groupNames: Record<string, string> = {
  model: t("Models"),
  solution: t("Solutions"),
  scoring: t("Scored lists"),
  visit_plan: t("Visit plans"),
  visit_forecast: t("Order forecasts"),
  benchmark: t("Benchmarks"),
};

function UseLine({ u, link }: { u: DatasetUse; link?: boolean }) {
  const K = (useKinds[u.kind] ?? useKinds.model!).icon;
  return (
    <Group gap={6} wrap="nowrap" className="min-w-0" title={u.name}>
      <K size={15} className="shrink-0 opacity-60" />
      {link ? <div className="min-w-0 truncate"><UseLink u={u} /></div> : <Text size="sm" fw={600} truncate>{u.name}</Text>}
    </Group>
  );
}

// DeleteDatasets says, in plain words, what deleting the picked datasets
// changes, then deletes them. Any that can't go yet stay, with the reason.
function DeleteDatasets({ datasets, usesOf, onDeleted, onClose }: { datasets: Dataset[]; usesOf: Map<string, DatasetUse[]>; onDeleted: (ids: string[]) => void; onClose: () => void }) {
  const queryClient = useQueryClient();
  // The list is kept as it was when the dialog opened, so it doesn't
  // change under the person while the datasets are deleted.
  const [ds] = useState(datasets);
  const [failed, setFailed] = useState<DatasetDeleteFailure[]>([]);
  const uses = ds.flatMap((d) => usesOf.get(d.id) ?? []);
  const of = (kind: string) => {
    const seen = new Set<string>();
    return uses.filter((u) => u.kind === kind && !seen.has(u.id) && Boolean(seen.add(u.id)));
  };
  const runs = of("training_run");
  const models = of("model");
  const one = ds.length === 1;
  const first = ds[0]!;
  const remove = useMutation(DatasetService.method.deleteDatasets, {
    onSuccess: async (res) => {
      onDeleted(res.deletedIds);
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      const n = res.deletedIds.length;
      if (n > 0) notifications.show({ message: n === 1 ? t("1 dataset is deleted.") : t("{n} datasets are deleted.", { n }) });
      if (res.failed.length === 0) onClose();
      else setFailed(res.failed);
    },
  });
  const effects = [
    runs.length > 0 && (runs.length === 1
      ? t("Their training run, {names}, is deleted too, with its progress and notes.", { names: runs.map((u) => u.name).join(", ") })
      : t("Their {n} training runs are deleted too, with their progress and notes.", { n: runs.length })),
    models.length > 0 && t("The models that learned from them keep working and answering: {names}. They just can't learn from these rows again.", { names: models.map((u) => u.name).join(", ") }),
    ...of("solution").map((u) => t("The solution {name} stops working until you pick other rows for it under Change.", { name: u.name })),
    ...of("visit_plan").map((u) => t("The visit plan {name} stops working until you give it other customers.", { name: u.name })),
    ...of("scoring").map((u) => t("The scored list {name} keeps its results, but can't be scored again.", { name: u.name })),
    ...of("visit_forecast").map((u) => t("The order forecast {name} keeps working. It saves new tables the next time it learns.", { name: u.name })),
    ...of("benchmark").map((u) => t("The benchmark {name} keeps its own copy of the test rows.", { name: u.name })),
    ds.some(fromSource) && t("The databases and storage they were read from aren't touched."),
  ].filter((x): x is string => Boolean(x));
  const label = runs.length === 0
    ? (one ? t("Delete 1 dataset") : t("Delete {n} datasets", { n: ds.length }))
    : runs.length === 1 ? t("Delete them and their run") : t("Delete them and their {n} runs", { n: runs.length });

  if (failed.length > 0) {
    return (
      <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{failed.length === 1 ? t("1 dataset stayed") : t("{n} datasets stayed", { n: failed.length })}</Text>} radius="lg" centered>
        <Stack gap="md">
          <Text size="sm">{t("The others are deleted. These couldn't go yet:")}</Text>
          <List size="sm" spacing={4}>
            {failed.map((f) => <List.Item key={f.id}><Text span fw={600} size="sm">{f.name || t("A dataset that was already gone")}</Text>{": "}{f.reason}</List.Item>)}
          </List>
          <Group justify="flex-end"><Button onClick={onClose}>{t("Done")}</Button></Group>
        </Stack>
      </Modal>
    );
  }

  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{one ? t("Delete {name}?", { name: first.name }) : t("Delete {n} datasets?", { n: ds.length })}</Text>} radius="lg" centered>
      <Stack gap="md">
        {remove.error && <Alert color="red" icon={<IconAlertCircle />}>{message(remove.error)}</Alert>}
        <Text size="sm">{one ? t("Its {rows} are deleted from this server for good.", { rows: rowsText(first) }) : t("Their rows are deleted from this server for good.")}</Text>
        {!one && (
          <ScrollArea.Autosize mah={160} type="auto">
            <List size="sm" spacing={2}>{ds.map((d) => <List.Item key={d.id}>{d.name} <Text span size="xs" c="dimmed">· {rowsText(d)}</Text></List.Item>)}</List>
          </ScrollArea.Autosize>
        )}
        {effects.length > 0 && (
          <div>
            <Text size="sm" fw={600} mb={4}>{t("What else changes")}</Text>
            <List size="sm" spacing={4}>{effects.map((e) => <List.Item key={e}>{e}</List.Item>)}</List>
          </div>
        )}
        {runs.length > 0 && (
          <Group gap="xs" wrap="wrap">
            <Text size="xs" c="dimmed">{t("Want to keep a run's history? Look at it under Training first.")}</Text>
            <ButtonLink to="/training" size="compact-xs" variant="subtle">{t("Go to training")}</ButtonLink>
          </Group>
        )}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button color="red" loading={remove.isPending} onClick={() => remove.mutate({ ids: ds.map((d) => d.id), deleteRuns: runs.length > 0 })}>{label}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
