import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Group, Modal, SimpleGrid, Stack, Table, Text, TextInput, ThemeIcon } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconListCheck, IconPencil, IconRoute, IconSparkles, IconTable, IconTrendingUp } from "@tabler/icons-react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { ConnectionService, type ConnectionUse, type SavedConnection } from "../../../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries, getConnection, listWorkerChoices } from "../../../api/queries";
import { ConnectionFields, fieldsOf, filled, kindOf, settingsOf, StatusBadge, TestResult, type Fields, type Kind } from "../../../components/Connections";
import { AnchorLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { ago } from "../../../lib/format";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/connections/$id")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getConnection(params.id)),
  component: ConnectionPage,
});

const sslText: Record<string, string> = { prefer: t("If the server has it"), require: t("Always"), disable: t("Never") };
const authText: Record<string, string> = { none: t("No sign-in"), key: t("API key"), bearer: t("Bearer token"), basic: t("User and password") };

function details(c: SavedConnection, workerName: (id: string) => string): [string, string][] {
  const s = c.settings!;
  const secret = c.hasSecret ? t("Stored, hidden") : t("None");
  switch (c.kind) {
    case "postgres":
    case "mysql": {
      const who: [string, string] = [t("Who connects to it"), s.via.length ? s.via.map(workerName).join(", ") : t("This server")];
      if (s.raw) return [who, [t("Connection string"), secret]];
      return [who, [t("Server address"), s.host], [t("Port"), String(s.port)], [t("Database"), s.database], [t("User name"), s.user], [t("Password"), secret], [t("Secure connection"), sslText[s.ssl] ?? s.ssl]];
    }
    case "sqlite":
      return [[t("Database file"), s.path]];
    case "webapi": {
      const rows: [string, string][] = [[t("Address"), s.address], [t("How it signs in"), authText[s.auth] ?? s.auth]];
      if (s.auth === "key") rows.push([s.keyIn === "query" ? t("Parameter name") : t("Header name"), s.keyName]);
      if (s.auth === "basic") rows.push([t("User name"), s.username]);
      if (s.auth !== "none") rows.push([t("Key or password"), secret]);
      for (const [k, v] of Object.entries(s.headers)) rows.push([k, v]);
      return rows;
    }
    default: {
      const rows: [string, string][] = [];
      if (s.accountId) rows.push([t("Account ID"), s.accountId]);
      if (s.endpoint) rows.push([t("Address"), s.endpoint]);
      if (s.region) rows.push([t("Region"), s.region]);
      rows.push([t("Bucket"), s.bucket], [t("Access key ID"), s.accessKeyId], [t("Secret access key"), secret]);
      return rows;
    }
  }
}

const useKinds: Record<string, { label: string; icon: typeof IconTable }> = {
  dataset: { label: t("Examples"), icon: IconTable },
  scoring: { label: t("Score a list"), icon: IconListCheck },
  visit_plan: { label: t("Visit plan"), icon: IconRoute },
  visit_forecast: { label: t("Sales forecast"), icon: IconTrendingUp },
  solution: { label: t("Solution"), icon: IconSparkles },
};

function UseLink({ u }: { u: ConnectionUse }) {
  switch (u.kind) {
    case "scoring": return <AnchorLink to="/scoring/$id" params={{ id: u.id }} fw={650} size="sm">{u.name}</AnchorLink>;
    case "visit_plan": return <AnchorLink to="/visits/$id" params={{ id: u.id }} fw={650} size="sm">{u.name}</AnchorLink>;
    case "visit_forecast": return <AnchorLink to="/visits/forecasts/$id" params={{ id: u.id }} fw={650} size="sm">{u.name}</AnchorLink>;
    case "solution": return <AnchorLink to="/solutions/$id" params={{ id: u.id }} fw={650} size="sm">{u.name}</AnchorLink>;
    default: return <AnchorLink to="/training" fw={650} size="sm">{u.name}</AnchorLink>;
  }
}

function ConnectionPage() {
  const { id } = Route.useParams();
  const { data } = useSuspenseQuery(getConnection(id));
  const c = data.connection!;
  const { data: workers } = useQuery({ ...listWorkerChoices, retry: false, enabled: (c.settings?.via.length ?? 0) > 0 });
  const workerName = (id: string) => workers?.workers.find((w) => w.id === id)?.name ?? (workers ? t("a deleted worker") : "…");
  const k = kindOf(c.kind);
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [editing, setEditing] = useState(false);
  const test = useMutation(ConnectionService.method.testConnection, {
    onSuccess: () => queryClient.invalidateQueries({ queryKey: allConnectionQueries }),
  });
  const remove = useMutation(ConnectionService.method.deleteConnection, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allConnectionQueries });
      notifications.show({ message: t("{name} is deleted.", { name: c.name }) });
      navigate({ to: "/connections" });
    },
  });
  const n = data.uses.length;
  return (
    <Page
      title={c.name}
      crumbs={[{ label: t("Connections"), to: "/connections" }, { label: c.name }]}
      badge={<StatusBadge c={c} />}
      intro={c.checkTime ? t("{kind} · tried {when}", { kind: k.label, when: ago(c.checkTime) }) : k.label}
      actions={<Group gap="xs">
        <Button variant="default" loading={test.isPending} onClick={() => test.mutate({ id: c.id })}>{c.checkTime ? t("Test again") : t("Test")}</Button>
        <Button variant="default" leftSection={<IconPencil size={16} />} onClick={() => setEditing(true)}>{t("Edit")}</Button>
      </Group>}
    >
      {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
      {test.data && <TestResult res={test.data} />}
      <SimpleGrid cols={{ base: 1, md: 2 }}>
        <Card withBorder radius="lg" padding="lg">
          <Text fw={700} mb="sm">{t("Details")}</Text>
          <Table variant="vertical" withRowBorders={false} verticalSpacing={6}>
            <Table.Tbody>
              {details(c, workerName).map(([key, v]) => <Table.Tr key={key}><Table.Th w={170} fw={500} c="dimmed">{key}</Table.Th><Table.Td className="break-all">{v}</Table.Td></Table.Tr>)}
              <Table.Tr><Table.Th w={170} fw={500} c="dimmed">{t("Added")}</Table.Th><Table.Td>{c.createdBy ? t("By {who}, {when}", { who: c.createdBy, when: ago(c.createTime) }) : ago(c.createTime)}</Table.Td></Table.Tr>
              {c.checkTime && !c.checkOk && <Table.Tr><Table.Th w={170} fw={500} c="dimmed">{t("Last test")}</Table.Th><Table.Td c="red">{c.checkMessage}</Table.Td></Table.Tr>}
            </Table.Tbody>
          </Table>
        </Card>
        <Card withBorder radius="lg" padding="lg">
          <Text fw={700}>{t("Used by")}</Text>
          <Text size="sm" c="dimmed" mb="sm">{n === 0 ? t("Nothing reads through it yet. Pick it when you teach a model, score a list or plan visits.") : t("Change the password here and all of these keep working.")}</Text>
          <Stack gap="sm">
            {data.uses.map((u) => {
              const uk = useKinds[u.kind] ?? useKinds.dataset!;
              return (
                <Group key={u.kind + u.id} wrap="nowrap" align="flex-start">
                  <ThemeIcon variant="light" size={34} radius="md"><uk.icon size={18} /></ThemeIcon>
                  <div className="min-w-0"><Group gap={6}><UseLink u={u} /><Badge size="xs" variant="default">{uk.label}</Badge></Group></div>
                </Group>
              );
            })}
          </Stack>
        </Card>
      </SimpleGrid>
      <Card withBorder radius="lg" padding="lg">
        {remove.error && <Alert color="red" icon={<IconAlertCircle />} mb="sm">{message(remove.error)}</Alert>}
        <Group justify="space-between" wrap="wrap">
          <div>
            <Text fw={700}>{t("Delete this connection")}</Text>
            <Text size="sm" c="dimmed">{n === 0 ? t("Nothing uses it, so it can go.") : n === 1 ? t("You can delete it once nothing uses it. 1 thing still uses it.") : t("You can delete it once nothing uses it. {n} things still use it.", { n })}</Text>
          </div>
          <Button color="red" variant="light" disabled={n > 0} loading={remove.isPending} onClick={() => remove.mutate({ id: c.id })}>{t("Delete")}</Button>
        </Group>
      </Card>
      {editing && <EditConnection c={c} onClose={() => setEditing(false)} />}
    </Page>
  );
}

function EditConnection({ c, onClose }: { c: SavedConnection; onClose: () => void }) {
  const queryClient = useQueryClient();
  const kind = c.kind as Kind;
  const [name, setName] = useState(c.name);
  const [fields, setFields] = useState<Fields>(fieldsOf(c.settings));
  const [secret, setSecret] = useState("");
  const keep = secret === "" && c.hasSecret;
  const test = useMutation(ConnectionService.method.testConnection);
  const save = useMutation(ConnectionService.method.updateConnection, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allConnectionQueries });
      notifications.show({ message: t("{name} is saved. Everything that reads through it uses the change.", { name }) });
      onClose();
    },
  });
  const ready = filled(kind, fields, secret, c.hasSecret);
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Edit {name}", { name: c.name })}</Text>} size="lg" radius="lg" centered>
      <Stack gap="sm">
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        <TextInput label={t("Name")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
        <ConnectionFields kind={kind} fields={fields} onFields={(f) => { setFields(f); test.reset(); }} secret={secret} onSecret={(s) => { setSecret(s); test.reset(); }} hasSecret={c.hasSecret} compact />
        <Group><Button variant="default" disabled={!ready} loading={test.isPending} onClick={() => test.mutate({ id: c.id, kind, settings: settingsOf(fields, kind), secret, keepSecret: keep })}>{t("Test the connection")}</Button></Group>
        {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
        {test.data && <TestResult res={test.data} />}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button disabled={!ready || !name.trim()} loading={save.isPending} onClick={() => save.mutate({ id: c.id, name, settings: settingsOf(fields, kind), secret, keepSecret: keep })}>{t("Save")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
