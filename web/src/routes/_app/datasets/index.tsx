import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Checkbox, Group, List, Modal, ScrollArea, Stack, Table, Text, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPlus, IconSearch, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { DatasetKind, DatasetService, type Dataset, type DatasetDeleteFailure, type DatasetUse } from "../../../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, listDatasets } from "../../../api/queries";
import { fromSource, kindIcon, kindText, madeByMimir, OriginBadge, refreshHow, refreshedText, rowsText, UseLink, useKinds } from "../../../components/Datasets";
import { Acts, Entry, Facts, Lines, Note, Page, Pane, Pills, Side, Small, Tag, Wide } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { bytes } from "../../../lib/format";
import { columnKinds } from "../../../lib/templates";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/datasets/")({
  validateSearch: z.object({ show: z.enum(["yours", "mimir"]).optional(), open: z.string().optional() }),
  loader: ({ context }) => context.queryClient.ensureQueryData(listDatasets),
  component: Datasets,
});

type Show = "yours" | "mimir";

// Datasets: every dataset on the left, the one picked on the right with
// what it holds and what to do with it. Its whole page has the rest.
function Datasets() {
  const { data } = useSuspenseQuery(listDatasets);
  const navigate = useNavigate();
  const search = Route.useSearch();
  const usesOf = new Map<string, DatasetUse[]>();
  for (const u of data.uses) usesOf.set(u.datasetId, [...(usesOf.get(u.datasetId) ?? []), u]);
  const yours = data.datasets.filter((d) => !madeByMimir(d));
  const mimirs = data.datasets.filter(madeByMimir);
  const show: Show = search.show ?? (yours.length === 0 && mimirs.length > 0 ? "mimir" : "yours");
  const [q, setQ] = useState("");
  const list = (show === "yours" ? yours : mimirs).filter((d) => d.name.toLowerCase().includes(q.trim().toLowerCase()));
  // Only datasets shown can be picked, so a search never deletes one out
  // of sight. One a run is learning from right now can't be picked.
  const [picking, setPicking] = useState(false);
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
  const open = list.find((d) => d.id === search.open) ?? list[0];
  const go = (p: { show?: Show; open?: string }) => navigate({ to: "/datasets", search: { ...search, ...p }, replace: true });

  return (
    <Page
      title={t("Datasets")}
      intro={t("All the data you have in mimir. Look at it, refresh it, or teach with it.")}
      actions={<ButtonLink to="/models/build" leftSection={<IconPlus size={18} />}>{t("Add data")}</ButtonLink>}
    >
      {data.datasets.length === 0 ? (
        <Pane title={t("No datasets yet")} intro={t("When you teach a model, the examples you give it are saved here, so other models can learn from them too.")}
          end={<ButtonLink to="/models/build">{t("Build a model")}</ButtonLink>} />
      ) : (
        <Side min={340}>
          <Pane grow={1} label={t("Datasets")}
            end={list.length > 0 && (picking ? (
              <Stack gap="xs">
                <Checkbox
                  disabled={pickable.length === 0}
                  checked={pickable.length > 0 && chosen.length === pickable.length}
                  indeterminate={chosen.length > 0 && chosen.length < pickable.length}
                  onChange={(e) => pickAll(e.currentTarget.checked)}
                  label={chosen.length === 0 ? t("Select all shown") : chosen.length === 1 ? t("1 dataset selected") : t("{n} datasets selected", { n: chosen.length })}
                />
                <Acts>
                  <Button color="red" variant="light" disabled={chosen.length === 0} leftSection={<IconTrash size={16} />} onClick={() => setDeleting(true)}>
                    {chosen.length <= 1 ? t("Delete 1 dataset…") : t("Delete {n} datasets…", { n: chosen.length })}
                  </Button>
                  <Button variant="default" onClick={() => { pickAll(false); setPicking(false); }}>{t("Cancel")}</Button>
                </Acts>
              </Stack>
            ) : <Acts><Button variant="default" onClick={() => setPicking(true)}>{t("Pick several")}</Button></Acts>)}>
            <TextInput label={t("Find data")} leftSection={<IconSearch size={16} />} placeholder={t("Find by name")} value={q} onChange={(e) => setQ(e.currentTarget.value)} />
            <Pills label={t("Whose data")} value={show} onChange={(v) => { setPicked(new Set()); go({ show: v, open: undefined }); }} data={[
              { value: "yours", label: t("Yours ({n})", { n: yours.length }) },
              { value: "mimir", label: t("Made by mimir ({n})", { n: mimirs.length }) },
            ]} />
            {show === "mimir" && <Note>{t("mimir makes these itself. An order forecast saves two tables each time it learns, and a model keeps its own copy of examples it shared when it learns again. Old ones can go once nothing needs them.")}</Note>}
            {list.length === 0 ? (
              <Text c="dimmed" size="sm">{q.trim() ? t("No dataset here has that in its name.") : show === "yours" ? t("Everything here was made by mimir.") : t("mimir hasn't made any tables of its own.")}</Text>
            ) : (
              <Lines label={t("Datasets")}>
                {list.map((d) => {
                  const Icon = kindIcon(d);
                  const entry = <Entry key={d.id} on={!picking && d.id === open?.id} onPick={() => picking ? (busy(d) ? undefined : pick(d.id, !picked.has(d.id))) : go({ open: d.id })}
                    icon={<Icon size={20} />} title={d.name} text={`${rowsText(d)}, ${refreshedText(d).toLowerCase()}`}
                    right={busy(d) ? <Tag tone="busy">{t("In use")}</Tag> : undefined} />;
                  if (!picking) return entry;
                  return (
                    <div key={d.id} className="flex items-center gap-3">
                      <Checkbox checked={picked.has(d.id) && !busy(d)} disabled={busy(d)} onChange={(e) => pick(d.id, e.currentTarget.checked)}
                        aria-label={!busy(d) ? t("Select {name}", { name: d.name }) : t("{name} is in use right now, so it can't be deleted yet", { name: d.name })} />
                      <div className="min-w-0 flex-1">{entry}</div>
                    </div>
                  );
                })}
              </Lines>
            )}
          </Pane>
          {open ? <Summary d={open} uses={usesOf.get(open.id) ?? []} /> : <div />}
        </Side>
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

// Summary is the dataset picked in the list: what it holds, where from,
// what uses it, and what to do with it.
function Summary({ d, uses }: { d: Dataset; uses: DatasetUse[] }) {
  const named = uses.filter((u) => u.kind !== "training_run");
  const runs = uses.length - named.length;
  const table = d.kind === DatasetKind.TABLE && !d.versionOf;
  const text = d.kind === DatasetKind.TEXT && !d.versionOf;
  const teach = d.versionOf || d.rows === 0n ? undefined : d.kind === DatasetKind.PHOTOS ? "photos" : d.kind === DatasetKind.SOUNDS ? "sounds" : undefined;
  const cols = d.columns.slice(0, 8);
  return (
    <Pane grow={1.3} title={d.name} intro={[kindText[d.kind], rowsText(d), d.sizeBytes > 0n ? bytes(d.sizeBytes) : ""].filter(Boolean).join(" · ")}
      actions={<Group gap={6}><OriginBadge d={d} />{uses.length > 0 && <Tag>{uses.length === 1 ? t("1 thing uses it") : t("{n} things use it", { n: uses.length })}</Tag>}</Group>}
      end={<Acts>
        {table && <ButtonLink to="/models/teach" search={{ data: "table", dataset: d.id }}>{t("Teach a model with it")}</ButtonLink>}
        {text && <ButtonLink to="/models/finetune" search={{ dataset: d.id }}>{t("Teach a language model with it")}</ButtonLink>}
        {teach && <ButtonLink to="/models/teach" search={{ data: teach, dataset: d.id }}>{t("Teach a new model with it")}</ButtonLink>}
        {table && <ButtonLink variant="default" to="/solutions/build" search={{ dataset: d.id }}>{t("Build a solution on it")}</ButtonLink>}
        {table && <ButtonLink variant="default" to="/scoring" search={{ dataset: d.id }}>{t("Score it with a model")}</ButtonLink>}
        <ButtonLink variant="default" to="/datasets/$id" params={{ id: d.id }}>{t("Open it")}</ButtonLink>
      </Acts>}>
      <Facts items={[
        [t("Rows read"), refreshedText(d)],
        refreshHow(d) ? [t("Read again"), refreshHow(d)] : null,
        d.target ? [t("Answer column"), d.target] : null,
        d.versions > 0 ? [t("Versions"), d.versions === 1 ? t("1 earlier version") : t("{n} earlier versions", { n: d.versions })] : null,
      ]} />
      {cols.length > 0 && (
        <Wide label={t("Columns")}>
          <Table verticalSpacing={8} fz="sm">
            <Table.Thead><Table.Tr><Table.Th>{t("Column")}</Table.Th><Table.Th>{t("Kind")}</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>
              {cols.map((c) => <Table.Tr key={c.name}><Table.Td className="break-all">{c.name}{c.name === d.target && <> · <b>{t("Answer")}</b></>}</Table.Td><Table.Td>{columnKinds[c.kind]?.label ?? c.kind}</Table.Td></Table.Tr>)}
            </Table.Tbody>
          </Table>
          {d.columns.length > cols.length && <Text size="sm" c="dimmed" mt={6}>{t("And {n} more columns on its own page.", { n: d.columns.length - cols.length })}</Text>}
        </Wide>
      )}
      <Small>{t("Used by")}</Small>
      {named.length === 0 ? <Text size="sm" c="dimmed">{runs > 0 ? (runs === 1 ? t("1 training run") : t("{n} training runs", { n: runs })) : t("Nothing uses it yet")}</Text> : (
        <Stack gap={6}>
          {Object.entries(useKinds).filter(([k]) => named.some((u) => u.kind === k)).map(([k, kind]) => (
            <div key={k}>
              <Text size="xs" fw={650} c="dimmed" mb={2}>{groupNames[k] ?? kind.label}</Text>
              <Stack gap={2}>{named.filter((u) => u.kind === k).map((u) => <div key={u.id} className="min-w-0 break-words"><UseLink u={u} /></div>)}</Stack>
            </div>
          ))}
        </Stack>
      )}
    </Pane>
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
