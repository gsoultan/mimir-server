import { ActionIcon, Button, Card, Group, Stack, Text, Tooltip } from "@mantine/core";
import { IconFilter, IconX } from "@tabler/icons-react";

import { t } from "../../i18n";
import { ConditionGroup } from "./ConditionGroup";
import { emptyCond, type Column, type Cond, type Match } from "./model";

// OnlyWhen is a question's "only ask when": the model is asked only
// about the rows its conditions hold for, and the others get an empty
// answer. Two questions with opposite conditions ask a different model
// for different rows.
export function OnlyWhen({ conds, match, columns, onChange, showProblems }: {
  conds: Cond[]; match: Match; columns: Column[]; showProblems?: boolean;
  onChange: (conds: Cond[], match: Match) => void;
}) {
  if (conds.length === 0) {
    return (
      <Button variant="subtle" size="compact-sm" leftSection={<IconFilter size={14} />} className="self-start" onClick={() => onChange([emptyCond()], "all")}>
        {t("Only ask for some rows")}
      </Button>
    );
  }
  return (
    <Card padding="sm" radius="md" bg="var(--mantine-color-default-hover)">
      <Stack gap={8}>
        <Group justify="space-between">
          <Text size="xs" fw={700} tt="uppercase" c="dimmed">{t("Only ask when")}</Text>
          <Tooltip label={t("Ask about every row")}>
            <ActionIcon size="sm" variant="subtle" color="gray" aria-label={t("Ask about every row")} onClick={() => onChange([], "all")}><IconX size={14} /></ActionIcon>
          </Tooltip>
        </Group>
        <ConditionGroup conds={conds} match={match} columns={columns} listWide={false} showProblems={showProblems} onChange={onChange} />
        <Text size="xs" c="dimmed">{t("Other rows get an empty answer, and this model isn't asked about them.")}</Text>
      </Stack>
    </Card>
  );
}
