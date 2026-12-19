import { Alert, Select, Stack, Text } from "@mantine/core";
import { IconAlertTriangle, IconInfoCircle } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";

import type { Architecture } from "../api/gen/mimir/v1/model_pb";
import type { Worker } from "../api/gen/mimir/v1/worker_pb";
import { settings } from "../api/queries";
import { t } from "../i18n";

// MostRunWorkers is the most workers one run can be split between, as the
// server allows (MaxGroupWorkers).
export const MostRunWorkers = 16;

// RunWorkers chooses how many workers one run is split between: the
// server's setting, one, or any number up to 16. It says how many that
// can take the run are connected now, and warns when the table is small
// enough that splitting may cost a little accuracy.
export function RunWorkers({ arch, rows, workers, value, onChange }: {
  arch: Architecture; rows: number; workers: Worker[]; value: number; onChange: (n: number) => void;
}) {
  const { data } = useQuery({ ...settings, retry: false });
  const usual = Math.max(1, data?.training?.groupWorkers ?? 1);
  const able = workers.filter((w) => w.online && w.trains && w.architectures.includes(arch.name)).length;
  const choices = [
    { value: "0", label: usual > 1 ? t("Automatic: up to {k} workers on a big table", { k: usual }) : t("Automatic: one worker") },
    { value: "1", label: t("One worker") },
    ...Array.from({ length: MostRunWorkers - 1 }, (_, i) => i + 2).map((k) => ({ value: String(k), label: t("{k} workers", { k }) })),
  ];
  const small = value > 1 && arch.splitRows > 0 && rows > 0 && rows < arch.splitRows;
  const how = arch.learned
    ? t("Each worker learns from its own random share of the rows at the same time, and their models are joined into one at the end.")
    : t("Each worker learns from its own share of the batches, and every few steps they average what they learned, so they keep learning as one model.");
  return (
    <Stack gap="xs">
      <Select
        label={t("Workers for this run")}
        description={how}
        data={choices}
        value={String(value)}
        onChange={(v) => onChange(Number(v ?? "0"))}
        allowDeselect={false}
        maxDropdownHeight={280}
      />
      {value > 1 && (
        <Text size="xs" c="dimmed">
          {able === 0
            ? t("No worker that can teach this kind of model is connected now. The run waits for them.")
            : able === 1
              ? t("Only one worker that can teach this kind of model is connected now, so the run learns there alone.")
              : able < value
                ? t("{n} workers that can teach this kind of model are connected now. The run waits until all {n} are free, and uses them all.", { n: able })
                : t("The run waits until {k} workers are free, then learns on all of them at once.", { k: value })}
        </Text>
      )}
      {small && (
        <Alert color="yellow" icon={<IconAlertTriangle />} p="xs">
          {t("This table has {rows} rows. Splitting starts to help from {from} rows; below that, each worker sees too few rows and the model may come out a little less accurate than on one worker.", { rows: rows.toLocaleString(), from: arch.splitRows.toLocaleString() })}
        </Alert>
      )}
      {value === 0 && arch.splitRows > 0 && usual > 1 && (
        <Text size="xs" c="dimmed"><IconInfoCircle size={12} className="inline align-[-1px]" />{" "}{t("Automatic splits a table of {from} rows or more, where it helps.", { from: arch.splitRows.toLocaleString() })}</Text>
      )}
    </Stack>
  );
}
