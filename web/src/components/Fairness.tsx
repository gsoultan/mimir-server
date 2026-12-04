import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Progress, Select, Stack, Text } from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconUsersGroup } from "@tabler/icons-react";

import { message } from "../api/client";
import { ModelService, type CheckGroupsResponse, type GroupScore, type Model } from "../api/gen/mimir/v1/model_pb";
import { locale, t } from "../i18n";

const num = (v: number) => v.toLocaleString(locale, { maximumFractionDigits: 2 });
const of100 = (share: number) => t("{n} of 100", { n: Math.round(share * 100) });

// groupName is a group as people read it: its value, a band of a number
// column, or the rows left empty or gathered as others.
export function groupName(g: GroupScore, banded: boolean): string {
  if (g.other) return t("All others");
  // A band of a number column; the rows left empty have no ends at all.
  const empty = !g.lowOpen && !g.highOpen && g.low === 0 && g.high === 0;
  if (banded && !empty) {
    if (g.lowOpen && g.highOpen) return t("All rows");
    if (g.lowOpen) return t("Under {n}", { n: num(g.high) });
    if (g.highOpen) return t("{n} and over", { n: num(g.low) });
    return t("{low} to under {high}", { low: num(g.low), high: num(g.high) });
  }
  return g.name === "" ? t("Left empty") : g.name;
}

// worseText says which groups the model does much worse for, or "" for none.
export function worseText(x: CheckGroupsResponse): string {
  const worse = x.groups.filter((g) => g.worse);
  if (worse.length === 0) return "";
  const g = worse[0];
  if (worse.length === 1 && g) {
    return t("It does much worse for {group}: {right} right, against {all} over all rows. Before it decides anything for this group, teach it with more of its rows, or check why its answers are harder to tell.", { group: groupName(g, x.banded), right: of100(g.right), all: of100(x.right) });
  }
  return t("It does much worse for {groups}. Before it decides anything for these groups, teach it with more of their rows, or check why their answers are harder to tell.", { groups: worse.map((g) => groupName(g, x.banded)).join(", ") });
}

// GroupScores lists each group's share right, with its likely range.
export function GroupScores({ x }: { x: CheckGroupsResponse }) {
  return (
    <Stack gap={8}>
      {x.groups.map((g, i) => {
        const name = groupName(g, x.banded);
        return (
          <Group key={i} wrap="nowrap" gap="sm" align="center">
            <div className="w-36 min-w-0 shrink-0">
              <Text size="sm" fw={600} truncate>{name}</Text>
              <Text size="xs" c="dimmed">{g.rows === 1 ? t("1 row") : t("{n} rows", { n: g.rows.toLocaleString(locale) })}</Text>
            </div>
            <Progress value={g.right * 100} color={g.worse ? "red" : g.few ? "gray" : undefined} className="flex-1" size="lg" radius="xl" aria-label={`${name}: ${of100(g.right)}`} />
            <div className="w-28 shrink-0 text-right">
              <Text size="sm" fw={g.worse ? 700 : undefined} c={g.worse ? "red" : undefined}>{of100(g.right)}</Text>
              <Text size="xs" c="dimmed">{g.few ? t("too few to tell") : t("likely {low} to {high}", { low: Math.round(g.rightLow * 100), high: Math.round(g.rightHigh * 100) })}</Text>
            </div>
          </Group>
        );
      })}
    </Stack>
  );
}

// groupsIntro says what the scores were worked out from.
export function groupsIntro(x: CheckGroupsResponse): string {
  const what = x.number ? t("close to the real answer (within 10%)") : t("right");
  return x.heldOutBy
    ? t("On the {rows} latest rows, by {date}, which it never learned from: how often each group's answer was {what}.", { rows: x.rows.toLocaleString(locale), date: x.heldOutBy, what })
    : t("On {rows} rows kept aside when it was taught, which it never learned from: how often each group's answer was {what}.", { rows: x.rows.toLocaleString(locale), what });
}

// FairAcrossGroups checks on request whether a model does as well for
// every group of one column, such as each region or age band.
export function FairAcrossGroups({ model }: { model: Model }) {
  const check = useMutation(ModelService.method.checkGroups);
  const x = check.data;
  const warning = x ? worseText(x) : "";
  const error = check.error;
  return (
    <Card withBorder radius="lg" padding="lg">
      <Text fw={700} mb={4}>{t("Fair across groups")}</Text>
      {!x || x.column === "" ? (
        <Stack gap="sm" align="flex-start">
          <Text size="sm" c="dimmed">{t("See whether it does as well for every region, branch or age band, on the rows it never learned from. Pick the column to split by.")}</Text>
          {x && <Text size="sm" c="dimmed">{t("Its examples have no column to split by.")}</Text>}
          {error && <Alert color="red" icon={<IconAlertCircle />} w="100%">{message(error)}</Alert>}
          {!x && <Button variant="default" leftSection={<IconUsersGroup size={18} />} loading={check.isPending} onClick={() => check.mutate({ modelId: model.id })}>{t("Check groups")}</Button>}
        </Stack>
      ) : (
        <Stack gap="sm">
          <Select
            label={t("Split by")}
            data={x.columns}
            value={x.column}
            onChange={(v) => v && check.mutate({ modelId: model.id, column: v })}
            allowDeselect={false}
            searchable
            disabled={check.isPending}
            maw={280}
          />
          {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
          <Text size="sm" c="dimmed">{groupsIntro(x)}</Text>
          {warning
            ? <Alert color="red" variant="light" icon={<IconAlertTriangle />}>{warning}</Alert>
            : <Text size="sm">{t("No group does much worse than the rest. Groups with under 20 rows are too few to tell.")}</Text>}
          <GroupScores x={x} />
        </Stack>
      )}
    </Card>
  );
}
