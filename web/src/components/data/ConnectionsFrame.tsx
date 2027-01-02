import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Modal, Stack, Text, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconFileSpreadsheet, IconListCheck, IconPlus, IconRoute, IconSparkles, IconTable, IconTrendingUp } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";

import { message } from "../../api/client";
import { ConnectionService, type ConnectionUse, type GetConnectionResponse, type SavedConnection } from "../../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries, listWorkerChoices } from "../../api/queries";
import { ago } from "../../lib/format";
import { t } from "../../i18n";
import { ConnectionFields, fieldsOf, filled, kindOf, settingsOf, TestResult, usesText, type Fields, type Kind } from "../Connections";
import { Acts, Entry, Facts, Lines, Note, Page, Pane, Pills, Small, Tag } from "../kit";
import { ButtonLink } from "../links";

// The Connections page has two parts: the ones you have, and adding one.
// Each part is its own address, so Back and reload work.
export function ConnectionsFrame({ now, children }: { now: "yours" | "new"; children: ReactNode }) {
  const navigate = useNavigate();
  return (
    <Page title={t("Connections")} intro={t("Where your data lives. Connect once, then use it everywhere.")}>
      <Pills label={t("Parts of this page")} value={now} onChange={(v) => navigate({ to: v === "new" ? "/connections/new" : "/connections" })}
        data={[{ value: "yours", label: t("Yours") }, { value: "new", label: t("Connect something") }]} />
      {children}
    </Page>
  );
}

export function ConnectionTone(c: SavedConnection): { tone: "good" | "look" | "plain"; word: string } {
  if (!c.checkTime) return { tone: "plain", word: t("Not tried yet") };
  return c.checkOk ? { tone: "good", word: t("Works") } : { tone: "look", word: t("Can't connect") };
}

// ConnectionList is the list on the left: every saved connection, the open
// one marked.
export function ConnectionList({ connections, open }: { connections: SavedConnection[]; open?: string }) {
  const navigate = useNavigate();
  return (
    <Pane title={t("Yours")} grow={1} end={<Note tone="tip">{t("Passwords and keys are stored encrypted on the server. Nobody can see them again, but anyone who may connect databases can use a connection.")}</Note>}>
      <Lines label={t("Yours")}>
        {connections.map((c) => {
          const k = kindOf(c.kind);
          const s = ConnectionTone(c);
          return <Entry key={c.id} on={c.id === open} onPick={() => navigate({ to: "/connections/$id", params: { id: c.id } })}
            icon={<k.icon size={20} />} title={c.name} text={`${k.label}, ${usesText(c.uses).toLowerCase()}`} right={<Tag tone={s.tone}>{s.word}</Tag>} />;
        })}
      </Lines>
      <Acts><ButtonLink variant="default" to="/connections/new" leftSection={<IconPlus size={18} />}>{t("Add a connection")}</ButtonLink></Acts>
    </Pane>
  );
}

export function NoConnections() {
  return (
    <Pane title={t("No connections yet")} intro={t("Add your database, storage or web API once. Then every model, list and visit plan can read from it, and a changed password is set in one place.")}
      end={<ButtonLink to="/connections/new" leftSection={<IconPlus size={18} />}>{t("Add a connection")}</ButtonLink>}>
      <Note tone="tip">{t("Passwords and keys are stored encrypted on the server. Nobody can see them again, but anyone who may connect databases can use a connection.")}</Note>
    </Pane>
  );
}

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
      return [[t("Server address"), s.host], [t("Port"), String(s.port)], [t("Database"), s.database], [t("User name"), s.user], [t("Password"), secret], [t("Secure connection"), sslText[s.ssl] ?? s.ssl], who];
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

function useLink(u: ConnectionUse) {
  switch (u.kind) {
    case "scoring": return { to: "/scoring/$id", params: { id: u.id } } as const;
    case "visit_plan": return { to: "/visits/$id", params: { id: u.id } } as const;
    case "visit_forecast": return { to: "/visits/forecasts/$id", params: { id: u.id } } as const;
    case "solution": return { to: "/solutions/$id", params: { id: u.id } } as const;
    default: return { to: "/training" } as const;
  }
}

// ConnectionDetail is the card on the right: how it is set up, what reads
// through it, and testing, changing or deleting it.
export function ConnectionDetail({ data }: { data: GetConnectionResponse }) {
  const c = data.connection!;
  const { data: workers } = useQuery({ ...listWorkerChoices, retry: false, enabled: (c.settings?.via.length ?? 0) > 0 });
  const workerName = (id: string) => workers?.workers.find((w) => w.id === id)?.name ?? (workers ? t("a deleted worker") : "…");
  const k = kindOf(c.kind);
  const s = ConnectionTone(c);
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
  const facts = details(c, workerName);
  return (
    <Pane grow={1.2} title={c.name} intro={c.checkTime ? t("{kind} · tried {when}", { kind: k.label, when: ago(c.checkTime) }) : k.label} actions={<Tag tone={s.tone}>{s.word}</Tag>}
      end={<>
        {remove.error && <Alert color="red" icon={<IconAlertCircle />} mb="sm">{message(remove.error)}</Alert>}
        <Acts>
          <Button loading={test.isPending} onClick={() => test.mutate({ id: c.id })}>{c.checkTime ? t("Test again") : t("Test it")}</Button>
          <Button variant="default" onClick={() => setEditing(true)}>{t("Change it")}</Button>
          <Button color="red" variant="light" disabled={n > 0} loading={remove.isPending} onClick={() => remove.mutate({ id: c.id })}>{t("Delete")}</Button>
        </Acts>
        <Text size="sm" c="dimmed" mt="xs">{n === 0 ? t("Nothing uses it, so it can go.") : n === 1 ? t("You can delete it once nothing uses it. 1 thing still uses it.") : t("You can delete it once nothing uses it. {n} things still use it.", { n })}</Text>
      </>}>
      {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
      {test.data && <TestResult res={test.data} />}
      {!test.data && c.checkTime && !c.checkOk && <Note tone="look" title={t("Last test")}>{c.checkMessage}</Note>}
      <Facts min={170} items={[
        ...facts.map(([a, b]) => [a, <span key={a} className="break-all">{b || "–"}</span>] as [ReactNode, ReactNode]),
        [t("Added"), c.createdBy ? t("By {who}, {when}", { who: c.createdBy, when: ago(c.createTime) }) : ago(c.createTime)],
      ]} />
      <Small>{t("Used by")}</Small>
      <Text size="sm" c="dimmed">{n === 0 ? t("Nothing reads through it yet. Pick it when you teach a model, score a list or plan visits.") : t("Change the password here and all of these keep working.")}</Text>
      <Lines>
        {data.uses.map((u) => {
          const uk = useKinds[u.kind] ?? useKinds.dataset!;
          return (
            <Link key={u.kind + u.id} {...useLink(u)} className="k-line">
              <span className="k-icon"><uk.icon size={18} /></span>
              <span className="k-line-text"><b className="k-name">{u.name}</b><span className="k-says">{uk.label}</span></span>
            </Link>
          );
        })}
      </Lines>
      {editing && <EditConnection c={c} onClose={() => setEditing(false)} />}
    </Pane>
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
    <Modal opened onClose={onClose} title={t("Edit {name}", { name: c.name })} size="lg" centered>
      <Stack gap="sm">
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        <TextInput label={t("Name")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
        <ConnectionFields kind={kind} fields={fields} onFields={(f) => { setFields(f); test.reset(); }} secret={secret} onSecret={(s) => { setSecret(s); test.reset(); }} hasSecret={c.hasSecret} compact />
        {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
        {test.data && <TestResult res={test.data} />}
        <Acts>
          <Button variant="default" disabled={!ready} loading={test.isPending} onClick={() => test.mutate({ id: c.id, kind, settings: settingsOf(fields, kind), secret, keepSecret: keep })}>{t("Test the connection")}</Button>
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button disabled={!ready || !name.trim()} loading={save.isPending} onClick={() => save.mutate({ id: c.id, name, settings: settingsOf(fields, kind), secret, keepSecret: keep })}>{t("Save")}</Button>
        </Acts>
      </Stack>
    </Modal>
  );
}

export const fileIcon = IconFileSpreadsheet;
