import { Alert, Badge, Button, Divider, Drawer, Group, List, Stack, Text, ThemeIcon, Timeline, Title } from "@mantine/core";
import { IconAlertTriangle, IconBulb, IconCheck, IconServer2, IconSparkles, IconX } from "@tabler/icons-react";

import type { Architecture } from "../api/gen/mimir/v1/model_pb";
import type { AdviseKindResponse } from "../api/gen/mimir/v1/training_pb";
import { familyOf, idea, isAuto, kind } from "../lib/algorithms";
import { howItWorks } from "../lib/howItWorks";
import { number as fmt } from "../lib/report";
import { t } from "../i18n";
import { reasonText } from "./KindAdvice";

// ModelGuide explains one kind of model on the teach page, for someone
// deciding whether to follow the recommendation: how it works step by
// step, an example with their own columns, what it is good and less good
// at, and what mimir found about it for their table.
export function ModelGuide({ arch, opened, onClose, recommended, chosen, advice, answer, column, onUse }: {
  arch?: Architecture;
  opened: boolean;
  onClose: () => void;
  recommended: boolean;
  chosen: boolean;
  advice?: AdviseKindResponse;
  answer: string;
  column: string;
  onUse: (name: string) => void;
}) {
  if (!arch) return null;
  const num = arch.output === "number";
  const fam = isAuto(arch.name) ? "auto" : familyOf(arch.name);
  const k = fam && fam !== "auto" ? kind(fam, num) : undefined;
  const other = idea(arch.name);
  const how = fam ? howItWorks(fam, num, answer || t("the answer"), column || t("a column")) : undefined;
  const mine = advice?.kinds.find((a) => a.architecture === arch.name);
  const tried = advice?.test?.tries.find((q) => q.architecture === arch.name && !q.failed);
  const best = Math.max(...(advice?.test?.tries ?? []).filter((q) => !q.failed).map((q) => q.plain));
  const score = (v: number) => (num ? t("R² {v}", { v: fmt(v, 2) }) : t("{n} right in 100", { n: Math.round(v * 100) }));
  const name = isAuto(arch.name) ? t("Best of several (automatic)") : k?.name ?? arch.title;
  return (
    <Drawer opened={opened} onClose={onClose} position="right" size="lg" title={<Title order={3} fz="lg">{name}</Title>}>
      <Stack gap="lg">
        <Group gap="xs">
          {recommended && <Badge leftSection={<IconSparkles size={12} />}>{t("Recommended for your table")}</Badge>}
          {chosen && <Badge variant="light" color="gray">{t("Chosen")}</Badge>}
          {tried && <Badge variant="default">{t("Quick test: {score}", { score: score(tried.plain) })}</Badge>}
        </Group>

        <Stack gap={6}>
          <Text>{k?.idea ?? other?.idea ?? arch.description}</Text>
          {(k?.like ?? other?.like) && (
            <Group gap={6} wrap="nowrap" align="flex-start">
              <IconBulb size={18} className="mt-0.5 shrink-0 text-[var(--mantine-color-yellow-6)]" />
              <Text size="sm"><b>{t("Like this:")}</b> {k?.like ?? other?.like}</Text>
            </Group>
          )}
        </Stack>

        {mine && (mine.reasons.length > 0 || mine.warnings.length > 0 || tried) && (
          <Stack gap="xs">
            <Title order={4} fz="md">{recommended ? t("Why mimir recommends it for your table") : t("How it suits your table")}</Title>
            <List size="sm" spacing={6}>
              {mine.reasons.map((r, i) => (
                <List.Item key={`r${i}`} icon={<ThemeIcon size={20} radius="xl" color="teal" variant="light"><IconCheck size={13} /></ThemeIcon>}>{reasonText(r, num)}</List.Item>
              ))}
              {mine.warnings.map((r, i) => (
                <List.Item key={`w${i}`} icon={<ThemeIcon size={20} radius="xl" color="orange" variant="light"><IconAlertTriangle size={13} /></ThemeIcon>}>{reasonText(r, num)}</List.Item>
              ))}
              {tried && best > tried.plain && (
                <List.Item icon={<ThemeIcon size={20} radius="xl" color="gray" variant="light"><IconX size={13} /></ThemeIcon>}>
                  {num
                    ? t("In the quick test it scored R² {v}, against {best} for the best kind.", { v: fmt(tried.plain, 2), best: fmt(best, 2) })
                    : t("In the quick test it got {n} right in 100, against {best} for the best kind.", { n: Math.round(tried.plain * 100), best: Math.round(best * 100) })}
                </List.Item>
              )}
            </List>
            {mine.poor && <Alert color="orange" icon={<IconAlertTriangle size={16} />} p="xs">{t("mimir thinks this kind is a poor fit for this table. You can still use it.")}</Alert>}
          </Stack>
        )}

        {how && (
          <Stack gap="xs">
            <Title order={4} fz="md">{t("How it works, step by step")}</Title>
            <Timeline active={how.steps.length} bulletSize={22} lineWidth={2}>
              {how.steps.map((s, i) => (
                <Timeline.Item key={i} bullet={<Text size="xs" fw={700}>{i + 1}</Text>}>
                  <Text size="sm">{s}</Text>
                </Timeline.Item>
              ))}
            </Timeline>
          </Stack>
        )}

        {how && (
          <Stack gap="xs">
            <Title order={4} fz="md">{t("An example with your table")}</Title>
            <Text size="sm">{how.example}</Text>
          </Stack>
        )}

        {k && k.good && (
          <Stack gap="xs">
            <Title order={4} fz="md">{t("When to choose it")}</Title>
            <List size="sm" spacing={6}>
              <List.Item icon={<ThemeIcon size={20} radius="xl" color="teal" variant="light"><IconCheck size={13} /></ThemeIcon>}>{t("Good when: {when}", { when: k.good })}</List.Item>
              <List.Item icon={<ThemeIcon size={20} radius="xl" color="orange" variant="light"><IconAlertTriangle size={13} /></ThemeIcon>}>{t("Not so good when: {when}", { when: k.bad })}</List.Item>
            </List>
          </Stack>
        )}

        {how && (
          <Group gap={8} wrap="nowrap" align="flex-start">
            <IconServer2 size={18} className="mt-0.5 shrink-0 text-[var(--mantine-color-dimmed)]" />
            <Text size="sm" c="dimmed"><b>{t("On a big table:")}</b> {how.big}</Text>
          </Group>
        )}

        {arch.algorithm && <Text size="xs" c="dimmed"><b>{t("For data scientists:")}</b> {arch.algorithm.replace(/\.?$/, ".")}</Text>}

        <Divider />
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Close")}</Button>
          {chosen
            ? <Button disabled>{t("This kind is chosen")}</Button>
            : <Button onClick={() => { onUse(arch.name); onClose(); }}>{t("Use {name}", { name })}</Button>}
        </Group>
      </Stack>
    </Drawer>
  );
}
