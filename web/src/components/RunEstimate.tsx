import { useQuery } from "@connectrpc/connect-query";
import { Card, Group, Stack, Text } from "@mantine/core";
import { IconClock } from "@tabler/icons-react";

import { TrainingService, type JobEstimate } from "../api/gen/mimir/v1/training_pb";
import { dollars, roughly } from "../lib/estimate";
import { t } from "../i18n";

// where names the place a guess is for.
function where(e: JobEstimate) {
  if (e.where === "here") return t("On this server");
  if (e.where === "cloud") return e.name ? t("On a rented GPU ({name})", { name: e.name.split(" · ")[0] }) : t("On a rented GPU");
  return t("On {name}", { name: e.name });
}

// RunEstimate says about how long a run would take in each place it could
// train, and what a rented GPU would cost, learned from earlier runs of
// the same model type. epochs is 0 for a type that learns in one go.
export function RunEstimate({ architecture, datasetId, epochs }: { architecture: string; datasetId: string; epochs: number }) {
  const { data } = useQuery(TrainingService.method.estimateJob, { architecture, datasetId, epochs }, { enabled: !!architecture && !!datasetId, retry: false });
  if (!data) return null;
  return (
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
            <Group key={`${e.where}-${e.name}`} justify="space-between" wrap="wrap" gap="xs">
              <Text size="sm">{where(e)}{e.rough && <Text span size="xs" c="dimmed">{" · "}{t("a rougher guess")}</Text>}</Text>
              <Text size="sm" fw={600}>
                {e.costUsd > 0 ? t("{time}, about {cost}", { time: roughly(e.seconds), cost: dollars(e.costUsd) }) : roughly(e.seconds)}
              </Text>
            </Group>
          ))}
          <Text size="xs" c="dimmed" mt={4}>
            {t("Guessed from how long earlier runs of this type took for their number of examples.")}
            {data.estimates.some((e) => e.rough) ? " " + t("A rougher guess is for a place that hasn't run this type yet, scaled from how it compares on other types.") : ""}
            {data.estimates.some((e) => e.where === "cloud" && e.costUsd > 0) ? " " + t("The GPU cost includes a few minutes for the machine to start.") : ""}
          </Text>
        </Stack>
      )}
    </Card>
  );
}
