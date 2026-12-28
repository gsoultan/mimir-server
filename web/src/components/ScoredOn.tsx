import { Group, Loader, Select, Text } from "@mantine/core";
import { useMutation } from "@connectrpc/connect-query";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

import { message } from "../api/client";
import type { DataCheck } from "../api/gen/mimir/v1/template_pb";
import { DatasetService } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries } from "../api/queries";
import { t } from "../i18n";

// auto is the choice that lets mimir pick the column, as a Select can't
// hold an empty value.
const auto = "\u0000auto";

// ScoredOn says which rows a table model is scored on, and lets people
// pick the column that says when each row happened. With one, the model
// is scored on the latest rows, as it will be used; without, on random
// rows, which can make it look better than it will do. The pick is kept
// with the dataset. Shown only when some column may say when.
export function ScoredOn({ datasetId }: { datasetId: string }) {
  const queryClient = useQueryClient();
  const read = useMutation(DatasetService.method.checkDataset);
  const pick = useMutation(DatasetService.method.checkDataset, {
    onSuccess: () => queryClient.invalidateQueries({ queryKey: allDatasetQueries }),
  });
  useEffect(() => {
    read.mutate({ datasetId });
    pick.reset();
  }, [datasetId]); // eslint-disable-line react-hooks/exhaustive-deps
  const check: DataCheck | undefined = pick.data?.check ?? read.data?.check;
  if (!check || (check.dateColumns.length === 0 && !check.datePicked)) return null;
  return <DateChoice check={check} busy={pick.isPending} error={pick.error ? message(pick.error) : undefined} onPick={(c) => pick.mutate({ datasetId, apply: true, dateColumn: c })} />;
}

// DateChoice is the pick itself, for a check already made: the teach
// page's data check shows it too.
export function DateChoice({ check, busy, error, onPick }: { check: DataCheck; busy?: boolean; error?: string; onPick: (column: string) => void }) {
  const picked = check.datePicked;
  const wrong = !!picked && check.dateColumn !== picked;
  const how = check.dateColumn
    ? t("Scored on the latest rows by {column}, so its score is what to expect when it answers rows that come later.", { column: check.dateColumn })
    : t("Scored on random rows. If the rows come from over time, pick the column that says when each row happened, so the score matches what to expect in use.");
  return (
    <div>
      <Group gap="sm" align="flex-end" wrap="wrap">
        <Select label={t("When each row happened")} size="sm" w={280} allowDeselect={false} disabled={busy}
          data={[{ value: auto, label: t("Let mimir pick") }, ...check.dateColumns.map((c) => ({ value: c, label: c }))]}
          value={picked || auto} onChange={(v) => v !== null && v !== (picked || auto) && onPick(v === auto ? "" : v)} />
        {busy && <Loader size="sm" mb={8} />}
      </Group>
      <Text size="sm" c={wrong || error ? "orange" : "dimmed"} mt={4}>
        {error ?? (wrong ? t("{column} doesn't hold dates in most rows, so the model is scored on random rows. Pick another column, or let mimir pick.", { column: picked }) : how)}
      </Text>
    </div>
  );
}
