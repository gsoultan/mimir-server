import { useQuery } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Stack, Text } from "@mantine/core";
import { IconAlertTriangle, IconClock, IconCpu } from "@tabler/icons-react";

import { TrainingService, type JobEstimate, type MemoryPlan } from "../api/gen/mimir/v1/training_pb";
import { dollars, roughly } from "../lib/estimate";
import { GpuMachines } from "./SplitAdvice";
import { bytes } from "../lib/format";
import { t } from "../i18n";

// where names the place a guess is for.
function where(e: JobEstimate) {
  if (e.where === "here") return t("On this server");
  if (e.where === "cloud") return e.name ? t("On a rented GPU ({name})", { name: e.name.split(" · ")[0] }) : t("On a rented GPU");
  return t("On {name}", { name: e.name });
}

// machine says what a place has to train with, as its worker or this
// server reports it: cores, the memory a run may use, and its kind of chip.
function machine(e: JobEstimate) {
  const parts: string[] = [];
  if (e.cpus > 0) parts.push(e.cpus === 1 ? t("1 core") : t("{n} cores", { n: e.cpus }));
  if (e.memoryBytes > 0n) parts.push(t("{size} for a run", { size: bytes(e.memoryBytes) }));
  if (e.chip === "arm64") parts.push(t("ARM chip"));
  else if (e.chip === "amd64") parts.push(t("Intel or AMD chip"));
  return parts.join(" · ");
}

// RunEstimate says about how long a run would take in each place it could
// train, and what a rented GPU would cost, learned from earlier runs of
// the same model type. epochs is 0 for a type that learns in one go.
// titleOf names a model type; onPick switches to one, for the memory
// advice to offer the types that learn from every row.
export function RunEstimate({ architecture, datasetId, epochs, titleOf, onPick }: {
  architecture: string; datasetId: string; epochs: number;
  titleOf?: (name: string) => string; onPick?: (name: string) => void;
}) {
  const { data } = useQuery(TrainingService.method.estimateJob, { architecture, datasetId, epochs }, { enabled: !!architecture && !!datasetId, retry: false });
  if (!data) return null;
  return (
    <>
    {data.memory && data.memory.have > 0n && <Memory m={data.memory} rows={data.rows} titleOf={titleOf ?? ((n) => n)} onPick={onPick} />}
    <Card withBorder radius="md" padding="md" mt="lg" maw={560}>
      <Group gap="xs" mb={6} wrap="nowrap">
        <IconClock size={18} aria-hidden />
        <Text fw={600} size="sm">{t("How long it will take")}</Text>
      </Group>
      {data.estimates.length === 0 ? (
        <Text size="sm" c="dimmed">{t("No run of this model type has finished yet, so there is nothing to guess from. After the first one, this shows how long the next will take.")}</Text>
      ) : (
        <Stack gap={6}>
          {data.estimates.map((e) => (
            <div key={`${e.where}-${e.name}`}>
              <Group justify="space-between" wrap="wrap" gap="xs">
                <Text size="sm">{where(e)}{e.rough && <Text span size="xs" c="dimmed">{" · "}{t("a rougher guess")}</Text>}</Text>
                <Text size="sm" fw={600}>
                  {e.costUsd > 0 ? t("{time}, about {cost}", { time: roughly(e.seconds), cost: dollars(e.costUsd) }) : roughly(e.seconds)}
                </Text>
              </Group>
              {machine(e) && <Text size="xs" c="dimmed">{machine(e)}</Text>}
              {e.keep > 0n && (
                <Text size="xs" c="orange.8">
                  {t("Not enough memory there for every row, so it would learn from {keep} of {rows}.", { keep: e.keep.toLocaleString(), rows: data.rows.toLocaleString() })}
                </Text>
              )}
            </div>
          ))}
          <Text size="xs" c="dimmed" mt={4}>
            {t("Guessed from how long earlier runs of this type took for their number of examples.")}
            {data.estimates.some((e) => e.rough && !e.byHardware) ? " " + t("A rougher guess is for a place that hasn't run this type yet, scaled from how it compares on other types.") : ""}
            {data.estimates.some((e) => e.byHardware) ? " " + t("Where this type hasn't run yet, the guess is scaled from another machine's runs by its cores and chip, so treat it as rough.") : ""}
            {data.estimates.some((e) => e.where === "cloud" && e.costUsd > 0) ? " " + t("The GPU cost includes a few minutes for the machine to start.") : ""}
          </Text>
          <GpuMachines cloud={data.splits.filter((e) => e.where === "cloud")} />
        </Stack>
      )}
    </Card>
    </>
  );
}

// Memory says whether the run fits the memory a run here may use, and if
// not, how many rows mimir learns from and which kinds would take them
// all.
function Memory({ m, rows, titleOf, onPick }: { m: MemoryPlan; rows: bigint; titleOf: (name: string) => string; onPick?: (name: string) => void }) {
  if (m.keep === 0n) {
    return (
      <Group gap="xs" mt="lg" wrap="nowrap" maw={560}>
        <IconCpu size={18} aria-hidden className="shrink-0" />
        <Text size="sm">{t("Needs about {need} of memory while it learns. A run on this server may use {have}, so all {rows} rows fit.", { need: bytes(m.need), have: bytes(m.have), rows: rows.toLocaleString() })}</Text>
      </Group>
    );
  }
  return (
    <Alert mt="lg" maw={560} color="yellow" icon={<IconAlertTriangle />} title={t("Too many rows for this server's memory")}>
      <Stack gap="xs">
        <Text size="sm">{t("Learning from all {rows} rows would need about {need} of memory, and a run on this server may use {have}. mimir will learn from {keep} of them instead, picked so each answer keeps its share.", { rows: rows.toLocaleString(), need: bytes(m.need), have: bytes(m.have), keep: m.keep.toLocaleString() })}</Text>
        {m.splitWorkers > 0 && (
          <Text size="sm">{t("Or split this run between {n} workers that each have {have} for a run. Each one holds its share of the rows, so together they learn from all of them. It is seldom quicker than one bigger machine, as the workers wait for each other.", { n: m.splitWorkers, have: bytes(m.have) })}</Text>
        )}
        {m.fitAll.length > 0 ? (
          <>
            <Text size="sm">{m.fitAll.length === 1 ? t("This kind learns from every row here:") : t("These kinds learn from every row here:")}</Text>
            <Group gap="xs">
              {m.fitAll.map((n) => onPick
                ? <Button key={n} size="compact-sm" variant="light" onClick={() => onPick(n)}>{t("Use {name}", { name: titleOf(n) })}</Button>
                : <Text key={n} size="sm" fw={600}>{titleOf(n)}</Text>)}
            </Group>
          </>
        ) : (
          <Text size="sm">{t("To learn from every row, train on a worker with more memory, or leave out columns the model doesn't need.")}</Text>
        )}
      </Stack>
    </Alert>
  );
}
