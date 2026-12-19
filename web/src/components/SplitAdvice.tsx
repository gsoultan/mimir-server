import { Table, Text } from "@mantine/core";

import type { SplitEstimate } from "../api/gen/mimir/v1/training_pb";
import { dollars, roughly } from "../lib/estimate";
import { t } from "../i18n";

// saved is the share of time k workers save against one, in whole
// percent; 0 or less when they save nothing.
export function saved(e: SplitEstimate) {
  const alone = Number(e.aloneSeconds);
  return alone > 0 ? Math.round((1 - Number(e.seconds) / alone) * 100) : 0;
}

// times is how many times as fast, to one decimal.
const times = (e: SplitEstimate) => (Number(e.aloneSeconds) / Math.max(1, Number(e.seconds))).toFixed(1);

// WorkerAdvice says what splitting a run between k workers does to its
// time, against the fastest of them alone: how much quicker, or that it
// is no quicker because the group waits on its slowest worker.
export function WorkerAdvice({ e }: { e: SplitEstimate }) {
  const pct = saved(e);
  const rough = (e.measured ? " " + t("How much splitting saves is measured from your earlier split runs of this kind.") : " " + t("How much splitting saves is a general figure for this kind until one of your runs is split.")) +
    (e.rough ? " " + t("This is a rougher guess: fewer workers like these have run this kind of model.") : "");
  if (pct < 5) {
    return (
      <Text size="xs" c="orange.8">
        {t("On {k} workers it would take {time}, no quicker than {alone} on one. Keeping the workers in step, and waiting for the slowest, costs as much as splitting saves here, so one worker is the better choice.", { k: e.workers, time: roughly(e.seconds), alone: roughly(e.aloneSeconds) })}
        {rough}
      </Text>
    );
  }
  return (
    <Text size="xs">
      {t("On {k} workers it would take {time} instead of {alone} on one: {pct}% less time, {x} times as fast.", { k: e.workers, time: roughly(e.seconds), alone: roughly(e.aloneSeconds), pct, x: times(e) })}
      {rough}
    </Text>
  );
}

// bestMachines is the machine count worth renting: the most machines
// where adding them still cuts at least a fifth of the time that is
// left, so the extra cost buys real speed.
export function bestMachines(cloud: SplitEstimate[]) {
  let best = 1;
  let prev = Number(cloud[0]?.aloneSeconds ?? 0);
  for (const e of cloud) {
    if (Number(e.seconds) > prev * 0.8) break;
    best = e.workers;
    prev = Number(e.seconds);
  }
  return best;
}

// GpuMachines is a small table of how long a run takes and what it costs
// on 1, 2, 4, 8 and 16 rented GPU machines at once, with the count worth
// renting.
export function GpuMachines({ cloud }: { cloud: SplitEstimate[] }) {
  const first = cloud[0];
  if (!first) return null;
  const shown = cloud.filter((e) => [2, 4, 8, 16].includes(e.workers));
  const best = bestMachines(cloud.filter((e) => [2, 4, 8, 16].includes(e.workers)));
  const pick = cloud.find((e) => e.workers === best);
  const priced = first.aloneCostUsd > 0;
  return (
    <>
      <Text fw={600} size="sm" mt="md">{t("On several rented GPU machines at once")}</Text>
      <Table fz="sm" verticalSpacing={4} horizontalSpacing="xs" mt={4}>
        <Table.Thead>
          <Table.Tr>
            <Table.Th>{t("Machines")}</Table.Th>
            <Table.Th>{t("Time")}</Table.Th>
            <Table.Th>{t("Less time")}</Table.Th>
            {priced && <Table.Th>{t("Cost")}</Table.Th>}
          </Table.Tr>
        </Table.Thead>
        <Table.Tbody>
          <Table.Tr>
            <Table.Td>1</Table.Td>
            <Table.Td>{roughly(first.aloneSeconds)}</Table.Td>
            <Table.Td>{"—"}</Table.Td>
            {priced && <Table.Td>{dollars(first.aloneCostUsd)}</Table.Td>}
          </Table.Tr>
          {shown.map((e) => (
            <Table.Tr key={e.workers} fw={e.workers === best ? 600 : undefined}>
              <Table.Td>{e.workers}</Table.Td>
              <Table.Td>{roughly(e.seconds)}</Table.Td>
              <Table.Td>{`${saved(e)}%`}</Table.Td>
              {priced && <Table.Td>{dollars(e.costUsd)}</Table.Td>}
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
      <Text size="xs" c="dimmed" mt={4}>
        {pick
          ? priced
            ? t("{k} machines is the best value here: {pct}% less time for {cost} in all, against {alone} on one machine. Past that, each extra machine saves little time but still costs its own hours and its few minutes to start.", { k: pick.workers, pct: saved(pick), cost: dollars(pick.costUsd), alone: dollars(pick.aloneCostUsd) })
            : t("{k} machines is the best value here: {pct}% less time. Past that, each extra machine saves little time but still costs its own hours and its few minutes to start.", { k: pick.workers, pct: saved(pick) })
          : t("One machine is the best value here: more machines would save little time but cost more in all.")}
        {first.rough ? " " + t("This is a rougher guess, scaled from how the rented GPU compares on other model types.") : ""}
      </Text>
    </>
  );
}
