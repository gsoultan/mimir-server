import { Badge, Card, Group, Text, ThemeIcon } from "@mantine/core";
import {
  IconArrowRight, IconBooks, IconBrandGolang, IconCategory, IconChartDots3, IconChartLine, IconFileUpload, IconHeartHandshake, IconListNumbers,
  IconMessageChatbot, IconRoute, IconScan, IconShoppingCart, IconTable, IconToggleRight, IconTargetArrow, IconZoomExclamation, IconUserDollar, IconActivity, IconAdjustmentsHorizontal, IconSortDescending, IconMap2, IconMessages, IconTextScan2, IconPolygon, type Icon,
} from "@tabler/icons-react";
import type { ReactNode } from "react";

import type { GoalId, Ready } from "../lib/goals";
import { t } from "../i18n";

export const goalIcons: Record<GoalId, Icon> = {
  yes_no: IconToggleRight,
  group: IconCategory,
  number: IconListNumbers,
  segments: IconChartDots3,
  write: IconMessageChatbot,
  recommend: IconHeartHandshake,
  forecast: IconChartLine,
  odd_one: IconZoomExclamation,
  best_action: IconTargetArrow,
  next_step: IconRoute,
  several_numbers: IconAdjustmentsHorizontal,
  put_in_order: IconSortDescending,
  map_rows: IconMap2,
  text_topics: IconMessages,
  pull_details: IconTextScan2,
  who_to_target: IconUserDollar,
  unusual_days: IconActivity,
  find_in_photo: IconScan,
  outline_photo: IconPolygon,
};

export function ReadyBadge({ ready }: { ready: Ready }) {
  return ready === "ready"
    ? <Badge variant="light" color="teal">{t("No code")}</Badge>
    : ready === "file"
      ? <Badge variant="light" color="blue">{t("Bring a model")}</Badge>
      : <Badge variant="light" color="grape">{t("Your own code")}</Badge>;
}

// GoalCard is one goal on the Build a model page. On a phone it shows
// only the icon, the goal and its example.
export function GoalCard({ id, title, example, ready, how }: { id: GoalId; title: string; example: string; ready: Ready; how: string }) {
  const Icon = goalIcons[id];
  return (
    <Card withBorder radius="lg" padding="md" className="h-full transition-colors hover:border-[var(--mantine-color-teal-6)]">
      <Group justify="space-between" align="flex-start" mb="xs" wrap="nowrap">
        <ThemeIcon variant="light" size={38} radius="md"><Icon size={22} /></ThemeIcon>
        <div className="hidden sm:block"><ReadyBadge ready={ready} /></div>
      </Group>
      <Text fw={700}>{title}</Text>
      <Text size="sm" c="dimmed">{example}</Text>
      <Text size="xs" c="teal.8" fw={600} mt="xs" className="hidden sm:block">{how}</Text>
    </Card>
  );
}

// OrderForecastCard is the goal for an order forecast: for each customer,
// how likely they are to order soon, and how much. It learns from orders
// and visits and is built in its own steps, not from one table.
export function OrderForecastCard() {
  return (
    <Card withBorder radius="lg" padding="md" className="h-full transition-colors hover:border-[var(--mantine-color-teal-6)]">
      <Group justify="space-between" align="flex-start" mb="xs" wrap="nowrap">
        <ThemeIcon variant="light" size={38} radius="md"><IconShoppingCart size={22} /></ThemeIcon>
        <div className="hidden sm:block"><ReadyBadge ready="ready" /></div>
      </Group>
      <Text fw={700}>{t("Who will order, and how much")}</Text>
      <Text size="sm" c="dimmed">{t("Which customers will order this week?")}</Text>
      <Text size="xs" c="teal.8" fw={600} mt="xs" className="hidden sm:block">{t("Each customer, from orders and visits")}</Text>
    </Card>
  );
}

export type WayId = "template" | "data" | "file" | "code";

export const ways: { id: WayId; icon: Icon; title: string; hint: string; who: string }[] = [
  { id: "template", icon: IconBooks, title: t("Start from a template"), hint: t("A ready problem with example data. Bring a file shaped like it."), who: t("Easiest · no code") },
  { id: "data", icon: IconTable, title: t("Start from your own data"), hint: t("Upload a table, text or photos and say which column is the answer."), who: t("No code · you choose") },
  { id: "file", icon: IconFileUpload, title: t("Bring a trained model"), hint: t("A Mimir Model, ONNX or GGUF file, or a Hugging Face Whisper or CLIP folder, trained somewhere else."), who: t("Already trained") },
  { id: "code", icon: IconBrandGolang, title: t("Write your own model"), hint: t("Go code on a worker, for anything the others can't do."), who: t("For developers") },
];

export function WayCard({ icon: Icon, title, hint, who }: { icon: Icon; title: string; hint: string; who: string }) {
  return (
    <Card withBorder radius="lg" padding="md" className="h-full transition-colors hover:border-[var(--mantine-color-teal-6)]">
      <Group gap="sm" wrap="nowrap" align="flex-start">
        <Icon size={26} stroke={1.6} color="var(--mantine-color-teal-7)" />
        <div className="min-w-0 flex-1">
          <Text fw={700}>{title}</Text>
          <Text size="sm" c="dimmed">{hint}</Text>
          <Text size="xs" fw={600} mt={6}>{who}</Text>
        </div>
        <IconArrowRight size={18} color="var(--mantine-color-gray-5)" />
      </Group>
    </Card>
  );
}

// PathOption is one way to build a goal, ranked on its guide.
export function PathOption({ best, title, hint, action, children }: { best?: boolean; title: string; hint: string; action?: ReactNode; children?: ReactNode }) {
  return (
    <Card withBorder radius="lg" padding="lg" style={best ? { borderColor: "var(--mantine-color-teal-6)", borderWidth: 2 } : undefined}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <Group gap="xs">
            <Text fw={700}>{title}</Text>
            {best && <Badge size="sm">{t("Best for you")}</Badge>}
          </Group>
          <Text size="sm" c="dimmed">{hint}</Text>
        </div>
        {action}
      </div>
      {children}
    </Card>
  );
}

export function Stat({ k, v }: { k: string; v: string }) {
  return (
    <div className="rounded-md bg-[var(--mantine-color-default-hover)] p-2">
      <Text size="xs" c="dimmed">{k}</Text>
      <Text size="sm" fw={600}>{v}</Text>
    </div>
  );
}
