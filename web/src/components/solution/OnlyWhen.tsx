import { Button, Group, Stack, Text } from "@mantine/core";
import { IconFilter } from "@tabler/icons-react";
import type { ReactNode } from "react";

import { t } from "../../i18n";
import { ConditionGroup } from "./ConditionGroup";
import { emptyCond, type Column, type Cond, type Match } from "./model";

// OnlyWhen is a question's "only ask when": the model is asked only
// about the rows its conditions hold for, and the others get an empty
// answer. Two questions with opposite conditions ask a different model
// for different rows.
export function OnlyWhen({ conds, match, columns, onChange, showProblems, tools }: {
  conds: Cond[]; match: Match; columns: Column[]; showProblems?: boolean;
  // tools go at the end of its line.
  tools?: ReactNode;
  onChange: (conds: Cond[], match: Match) => void;
}) {
  const some = conds.length > 0;
  return (
    <Stack gap={8}>
      <Group gap={8} wrap="nowrap" className="min-w-0">
        <IconFilter size={16} color="var(--mimir-faint)" className="shrink-0" />
        <Text size="sm" className="min-w-0">{some ? t("Asked only when") : t("Asked for every row")}</Text>
        <Button size="compact-sm" variant="subtle" className="shrink-0" onClick={() => onChange(some ? [] : [emptyCond()], "all")}>{some ? t("Ask for every row") : t("Only when…")}</Button>
        {tools && <div className="ml-auto shrink-0">{tools}</div>}
      </Group>
      {some && (
        <div className="soft">
          <Stack gap={8}>
            <ConditionGroup conds={conds} match={match} columns={columns} listWide={false} showProblems={showProblems} onChange={onChange} />
            <Text size="xs" c="dimmed">{t("Other rows get an empty answer, and this model isn't asked about them.")}</Text>
          </Stack>
        </div>
      )}
    </Stack>
  );
}
