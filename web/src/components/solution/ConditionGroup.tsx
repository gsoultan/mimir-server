import { Button, Stack } from "@mantine/core";
import { IconPlus } from "@tabler/icons-react";

import { t } from "../../i18n";
import { Choices } from "../Choices";
import { ConditionRow } from "./ConditionRow";
import { emptyCond, type Column, type Cond, type Match } from "./model";

// matchWords are how a group's conditions join, in the words each row
// starts with.
const joinWord = (m: Match, i: number) => i === 0 ? (m === "none" ? t("if not") : t("if")) : m === "any" ? t("or") : m === "none" ? t("nor") : t("and");

// ConditionGroup is conditions joined by all, any or none of them.
export function ConditionGroup({ conds, match, columns, onChange, listWide = true, showProblems, first }: {
  conds: Cond[]; match: Match; columns: Column[]; listWide?: boolean; showProblems?: boolean; first?: string;
  onChange: (conds: Cond[], match: Match) => void;
}) {
  const set = (i: number, c: Cond) => onChange(conds.map((x, j) => j === i ? c : x), match);
  return (
    <Stack gap={8}>
      {conds.length > 1 && (
        <div className="@lg:ml-[52px] @lg:max-w-[420px]">
          <Choices label={t("Which must hold")} min={110} value={match} onChange={(v) => onChange(conds, v as Match)} data={[
            { value: "all", label: t("All of these") },
            { value: "any", label: t("Any of these") },
            { value: "none", label: t("None of these") },
          ]} />
        </div>
      )}
      {conds.map((c, i) => (
        <ConditionRow key={i} cond={c} columns={columns} listWide={listWide} showProblem={showProblems}
          join={i === 0 && first ? first : joinWord(match, i)}
          onChange={(nc) => set(i, nc)}
          onRemove={conds.length > 1 ? () => onChange(conds.filter((_, j) => j !== i), match) : undefined} />
      ))}
      <Button variant="subtle" size="compact-xs" leftSection={<IconPlus size={12} />} className="self-start @lg:ml-[52px]"
        onClick={() => onChange([...conds, emptyCond()], match)}>{t("And another condition")}</Button>
    </Stack>
  );
}
