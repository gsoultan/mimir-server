import { ActionIcon, Badge, Button, Card, Divider, Group, SimpleGrid, Stack, Text, TextInput, ThemeIcon, Tooltip } from "@mantine/core";
import { IconArrowRight, IconPin, IconPinFilled, IconPlus, IconSearch } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";

import { listCollections, listModels, listSolutionPins, listSolutions, listVisitForecasts, listVisitPlans, whoAmI } from "../../../api/queries";
import { ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { StatusPill } from "../../../components/ui";
import { t } from "../../../i18n";
import { kindColor, SolutionLinkTo, solutionKinds, usePins, useSolutions, type Solution } from "../../../lib/solutions";

const search = z.object({ kind: z.enum(["own", "forecast", "visits", "documents", "ask"]).optional(), q: z.string().optional() });

export const Route = createFileRoute("/_app/solutions/")({
  validateSearch: search,
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listSolutions),
    context.queryClient.ensureQueryData(listVisitPlans),
    context.queryClient.ensureQueryData(listVisitForecasts),
    context.queryClient.ensureQueryData(listCollections),
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listSolutionPins),
  ]),
  component: Solutions,
});

function Solutions() {
  const s = Route.useSearch();
  const navigate = Route.useNavigate();
  const set = (patch: z.infer<typeof search>) => void navigate({ search: (cur) => ({ ...cur, ...patch }), replace: true });
  const { data: me } = useSuspenseQuery(whoAmI);
  const canMake = me.permissions.includes("models.write");
  const { solutions } = useSolutions();
  const pins = usePins();
  const q = (s.q ?? "").trim().toLowerCase();
  const shown = solutions.filter((x) => (!s.kind || x.kind === s.kind) && (!q || x.name.toLowerCase().includes(q)));
  const chips = [{ id: undefined, label: t("All"), n: solutions.length }, ...solutionKinds.map((k) => ({ id: k.id, label: k.label, n: solutions.filter((x) => x.kind === k.id).length }))];

  return (
    <Page
      title={t("Solutions")}
      intro={t("Everything that puts your models to work, about anything: machines, invoices, customers or shipments. Build your own from your data and models, or start from a ready-made one. Pin the ones you use most to the menu.")}
      actions={canMake && <ButtonLink to="/solutions/new" leftSection={<IconPlus size={18} />}>{t("New solution")}</ButtonLink>}
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center">
        <TextInput placeholder={t("Find a solution")} aria-label={t("Find a solution")} leftSection={<IconSearch size={18} />}
          value={s.q ?? ""} onChange={(e) => set({ q: e.currentTarget.value || undefined })} className="w-full sm:w-64" />
        <div role="group" aria-label={t("Kind of solution")} className="flex flex-wrap gap-1.5">
          {chips.filter((c) => c.n > 0 || c.id === s.kind).map((c) => {
            const on = s.kind === c.id;
            return (
              <Button key={c.id ?? "all"} radius="xl" size="compact-sm" fw={600} variant={on ? "filled" : "default"} color={on ? "dark" : undefined}
                aria-pressed={on} onClick={() => set({ kind: on ? undefined : c.id })}
                rightSection={<Text span size="xs" opacity={0.7}>{c.n}</Text>}>{c.label}</Button>
            );
          })}
        </div>
      </div>
      {shown.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <Text c="dimmed">{t("No solution matches.")}</Text>
        </Card>
      ) : (
        <SimpleGrid cols={{ base: 1, sm: 2, lg: 3 }} spacing="md">
          {shown.map((x) => <SolutionCard key={x.kind + x.ref} solution={x} pinned={pins.pinned(x.kind, x.ref)} onPin={() => pins.toggle(x.kind, x.ref)} busy={pins.busy} />)}
        </SimpleGrid>
      )}
    </Page>
  );
}

function SolutionCard({ solution: x, pinned, onPin, busy }: { solution: Solution; pinned: boolean; onPin: () => void; busy: boolean }) {
  const kind = solutionKinds.find((k) => k.id === x.kind)!;
  return (
    <Card withBorder padding="lg" radius="lg" className="relative flex flex-col transition-colors hover:border-[var(--mantine-color-teal-6)]">
      <Group justify="space-between" align="flex-start" mb="xs" wrap="nowrap">
        <ThemeIcon variant="light" size={38} radius="md"><x.icon size={22} /></ThemeIcon>
        <Group gap={6} wrap="nowrap" className="relative z-10">
          <Tooltip label={pinned ? t("Unpin from the menu") : t("Pin to the menu")}>
            <ActionIcon variant="subtle" color={pinned ? "teal" : "gray"} onClick={onPin} disabled={busy}
              aria-label={pinned ? t("Unpin {name} from the menu", { name: x.name }) : t("Pin {name} to the menu", { name: x.name })} aria-pressed={pinned}>
              {pinned ? <IconPinFilled size={18} /> : <IconPin size={18} />}
            </ActionIcon>
          </Tooltip>
          <StatusPill tone={x.tone}>{x.status}</StatusPill>
        </Group>
      </Group>
      <SolutionLinkTo link={x.link} className="text-inherit no-underline after:absolute after:inset-0 after:content-['']">
        <Text fw={700} fz="lg" lh={1.25}>{x.name}</Text>
      </SolutionLinkTo>
      <Group gap={6} mt={4}>
        <Badge variant="light" color={kindColor[x.kind]} size="sm">{kind.label}</Badge>
        <Text size="xs" c="dimmed">{x.about}</Text>
      </Group>
      <Stack gap={4} mt="sm">
        {x.asks.map((a) => (
          <Group key={a} gap={8} wrap="nowrap" align="flex-start">
            <span aria-hidden className="mt-[7px] size-2 shrink-0 rounded-full" style={{ background: `var(--mantine-color-${kindColor[x.kind]}-6)` }} />
            <Text size="sm">{a}</Text>
          </Group>
        ))}
      </Stack>
      <Divider my="sm" />
      <Group gap={6} wrap="nowrap" className="mt-auto">
        <IconArrowRight size={14} color="var(--mantine-color-dimmed)" className="shrink-0" />
        <Text size="sm" c="dimmed">{x.out}</Text>
      </Group>
    </Card>
  );
}
