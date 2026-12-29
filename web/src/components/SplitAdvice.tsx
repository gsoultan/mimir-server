import { Text } from "@mantine/core";

import type { SplitEstimate } from "../api/gen/mimir/v1/training_pb";
import { roughly } from "../lib/estimate";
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
