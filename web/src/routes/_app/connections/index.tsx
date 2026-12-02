import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Stack, Text, ThemeIcon } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconDatabase, IconLock, IconPencil, IconPlus } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";

import { message } from "../../../api/client";
import { ConnectionService, type SavedConnection } from "../../../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries, listConnections } from "../../../api/queries";
import { checkedText, kindOf, StatusBadge, usesText } from "../../../components/Connections";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/connections/")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listConnections),
  component: Connections,
});

function Connections() {
  const { data } = useSuspenseQuery(listConnections);
  return (
    <Page
      title={t("Connections")}
      intro={t("Databases, storage and web APIs mimir can read from. Set one up once, then pick it when you teach a model, score a list or plan visits.")}
      actions={data.connections.length > 0 && <ButtonLink to="/connections/new" leftSection={<IconPlus size={18} />}>{t("Add a connection")}</ButtonLink>}
    >
      {data.connections.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <ThemeIcon size={44} radius="xl" variant="light" mx="auto" mb="sm"><IconDatabase size={22} /></ThemeIcon>
          <Text fw={650}>{t("No connections yet")}</Text>
          <Text c="dimmed" mb="md">{t("Add your database, storage or web API once. Then every model, list and visit plan can read from it, and a changed password is set in one place.")}</Text>
          <Group justify="center"><ButtonLink to="/connections/new" leftSection={<IconPlus size={18} />}>{t("Add a connection")}</ButtonLink></Group>
        </Card>
      ) : (
        <Stack gap="sm">{data.connections.map((c) => <ConnectionRow key={c.id} c={c} />)}</Stack>
      )}
      <Alert variant="light" color="gray" icon={<IconLock />}>{t("Passwords and keys are stored encrypted on the server. Nobody can see them again, but anyone who may connect databases can use a connection.")}</Alert>
    </Page>
  );
}

function ConnectionRow({ c }: { c: SavedConnection }) {
  const queryClient = useQueryClient();
  const k = kindOf(c.kind);
  const test = useMutation(ConnectionService.method.testConnection, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allConnectionQueries });
      notifications.show({ color: res.ok ? "teal" : "red", title: c.name, message: res.message });
    },
    onError: (err) => notifications.show({ color: "red", title: c.name, message: message(err) }),
  });
  const tone = !c.checkTime ? "gray" : c.checkOk ? "teal" : "red";
  return (
    <Card withBorder radius="lg" padding="md">
      <Group wrap="wrap" align="flex-start">
        <ThemeIcon variant="light" size={42} radius="md" color={tone}><k.icon size={22} /></ThemeIcon>
        <div className="min-w-0 flex-1 basis-[220px]">
          <Group gap="xs"><AnchorLink fw={700} c="inherit" to="/connections/$id" params={{ id: c.id }}>{c.name}</AnchorLink><StatusBadge c={c} /></Group>
          <Text size="sm" c="dimmed">{k.label} · <span className="font-mono break-all">{c.summary}</span></Text>
          <Text size="xs" c="dimmed" mt={4}>{checkedText(c)} · {usesText(c.uses)}</Text>
        </div>
        <Group gap="xs" wrap="nowrap" className="ml-auto">
          <Button variant="default" size="xs" loading={test.isPending} onClick={() => test.mutate({ id: c.id })}>{t("Test")}</Button>
          <ButtonLink variant="default" size="xs" leftSection={<IconPencil size={14} />} to="/connections/$id" params={{ id: c.id }}>{t("Open")}</ButtonLink>
        </Group>
      </Group>
    </Card>
  );
}
