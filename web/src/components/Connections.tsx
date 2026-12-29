import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Badge, Button, Card, Group, Menu, Modal, MultiSelect, NumberInput, PasswordInput, ScrollArea, SegmentedControl, Select, SimpleGrid,
  Stack, Table, Text, Textarea, TextInput, ThemeIcon, UnstyledButton,
} from "@mantine/core";
import {
  IconAlertCircle, IconApi, IconBrandAws, IconBucket, IconCheck, IconChevronDown, IconCloud, IconDatabase, IconFile, IconInfoCircle, IconPlus, IconSettings, IconTrash,
  type Icon,
} from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { ConnectionService, type SavedConnection, type TestConnectionResponse } from "../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries, listConnections, listWorkerChoices } from "../api/queries";
import { filled, fieldsOf, noFields, settingsOf, suggestName, type Fields, type Kind } from "../lib/connections";
import { ago } from "../lib/format";
import { t } from "../i18n";

export { filled, fieldsOf, noFields, settingsOf, suggestName, type Fields, type Kind };
export type Group = "database" | "storage" | "webapi";

export type KindInfo = { kind: Kind; group: Group; icon: Icon; label: string; hint: string };

// What can be connected, grouped the way people think of them.
export const kinds: KindInfo[] = [
  { kind: "postgres", group: "database", icon: IconDatabase, label: "PostgreSQL", hint: t("Also Supabase, Neon and Amazon RDS.") },
  { kind: "mysql", group: "database", icon: IconDatabase, label: "MySQL", hint: t("Also MariaDB and PlanetScale.") },
  { kind: "sqlite", group: "database", icon: IconFile, label: t("SQLite file"), hint: t("A .db file on the server.") },
  { kind: "r2", group: "storage", icon: IconCloud, label: t("Cloudflare R2"), hint: t("Read .csv files, photos or sounds.") },
  { kind: "s3", group: "storage", icon: IconBrandAws, label: t("AWS S3"), hint: t("Read .csv files, photos or sounds.") },
  { kind: "other", group: "storage", icon: IconBucket, label: t("Other S3-compatible"), hint: t("MinIO, Backblaze B2 or Wasabi.") },
  { kind: "webapi", group: "webapi", icon: IconApi, label: t("Web API"), hint: t("An address that answers with JSON or CSV.") },
];

export const groupLabels: Record<Group, string> = { database: t("Database"), storage: t("File storage"), webapi: t("Web API") };

// SQLite files aren't read any more: a connection made before still shows,
// and no new one can be made.
const offered = kinds.filter((k) => k.kind !== "sqlite");

export function kindOf(kind: string): KindInfo {
  return kinds.find((k) => k.kind === kind) ?? kinds[0]!;
}

const defaultPort: Partial<Record<Kind, number>> = { postgres: 5432, mysql: 3306 };

const sslChoices = [
  { value: "prefer", label: t("Use it if the server has it") },
  { value: "require", label: t("Always use it") },
  { value: "disable", label: t("Never") },
];

// ConnectionFields are the fields for one kind of connection. hasSecret
// says a saved password or key is kept when its field is left empty.
export function ConnectionFields({ kind, fields, onFields, secret, onSecret, hasSecret, compact }: {
  kind: Kind; fields: Fields; onFields: (f: Fields) => void; secret: string; onSecret: (s: string) => void; hasSecret?: boolean; compact?: boolean;
}) {
  const set = (p: Partial<Fields>) => onFields({ ...fields, ...p });
  const kept = hasSecret ? t("Saved. Leave empty to keep it.") : undefined;
  const cols = { base: 1, sm: compact ? 1 : 2 };
  const [pasting, setPasting] = useState(false);

  if (kind === "postgres" || kind === "mysql") {
    if (fields.raw) {
      return (
        <Stack gap="sm">
          <ReadThrough via={fields.via} onChange={(via) => set({ via })} />
          <PasswordInput label={t("Connection string")} placeholder={kind === "postgres" ? "postgres://user:password@db.example.com:5432/shop" : "user:password@tcp(db.example.com:3306)/shop"}
            description={kept ?? t("Kept whole because it sets more than the fields can hold. Stored encrypted.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="off" />
          <Anchor size="sm" component="button" type="button" onClick={() => set({ raw: false })} className="self-start">{t("Fill in the fields instead")}</Anchor>
        </Stack>
      );
    }
    return (
      <Stack gap="sm">
        <ReadThrough via={fields.via} onChange={(via) => set({ via })} />
        <SimpleGrid cols={cols}>
          <TextInput label={t("Server address")} description={t("A host name or IP address.")} placeholder="db.example.com" value={fields.host} onChange={(e) => set({ host: e.currentTarget.value })} />
          <NumberInput label={t("Port")} description={t("{name} uses {port} unless you changed it.", { name: kindOf(kind).label, port: defaultPort[kind] })} placeholder={String(defaultPort[kind])}
            hideControls min={1} max={65535} value={fields.port} onChange={(v) => set({ port: typeof v === "number" ? v : "" })} />
          <TextInput label={t("Database")} placeholder="shop" value={fields.database} onChange={(e) => set({ database: e.currentTarget.value })} />
          <Select label={t("Secure connection (SSL)")} data={sslChoices} value={fields.ssl} onChange={(v) => v && set({ ssl: v })} allowDeselect={false} />
          <TextInput label={t("User name")} value={fields.user} onChange={(e) => set({ user: e.currentTarget.value })} autoComplete="off" />
          <PasswordInput label={t("Password")} description={kept ?? t("Stored encrypted. Read access is enough.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="new-password" />
        </SimpleGrid>
        {pasting
          ? <PasteString kind={kind} onRead={(f, s) => { onFields({ ...fields, ...f }); onSecret(s); setPasting(false); }} onCancel={() => setPasting(false)} />
          : <Anchor size="sm" component="button" type="button" onClick={() => setPasting(true)} className="self-start">{t("Paste a connection string instead")}</Anchor>}
      </Stack>
    );
  }
  if (kind === "sqlite") {
    return <TextInput label={t("Database file")} description={t("The path to the file on the server, for example /srv/data/shop.db.")} value={fields.path} onChange={(e) => set({ path: e.currentTarget.value })} />;
  }
  if (kind === "webapi") {
    return (
      <Stack gap="sm">
        <TextInput label={t("Address")} description={t("The start of every address mimir will call.")} placeholder="https://api.example.com/v1" value={fields.address} onChange={(e) => set({ address: e.currentTarget.value })} classNames={{ input: "font-mono" }} />
        <div>
          <Text size="sm" fw={500} mb={4}>{t("How it signs in")}</Text>
          <SegmentedControl value={fields.auth} onChange={(v) => set({ auth: v })} data={[
            { value: "none", label: t("No sign-in") }, { value: "key", label: t("API key") },
            { value: "bearer", label: t("Bearer token") }, { value: "basic", label: t("User and password") },
          ]} />
        </div>
        {fields.auth === "key" && (
          <SimpleGrid cols={{ base: 1, sm: compact ? 1 : 3 }}>
            <Select label={t("Send the key in")} data={[{ value: "header", label: t("A header") }, { value: "query", label: t("The address") }]} value={fields.keyIn} onChange={(v) => v && set({ keyIn: v })} allowDeselect={false} />
            <TextInput label={fields.keyIn === "header" ? t("Header name") : t("Parameter name")} value={fields.keyName} onChange={(e) => set({ keyName: e.currentTarget.value })} classNames={{ input: "font-mono" }} />
            <PasswordInput label={t("Key")} description={kept ?? t("Stored encrypted.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="off" />
          </SimpleGrid>
        )}
        {fields.auth === "bearer" && <PasswordInput label={t("Token")} description={kept ?? t("Sent as Authorization: Bearer. Stored encrypted.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="off" />}
        {fields.auth === "basic" && (
          <SimpleGrid cols={cols}>
            <TextInput label={t("User name")} value={fields.username} onChange={(e) => set({ username: e.currentTarget.value })} autoComplete="off" />
            <PasswordInput label={t("Password")} description={kept ?? t("Stored encrypted.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="new-password" />
          </SimpleGrid>
        )}
        {fields.headers.map((h, i) => (
          <Group key={i} gap="xs" align="flex-end" wrap="nowrap">
            <TextInput className="flex-1" label={i === 0 ? t("Header") : undefined} aria-label={t("Header")} placeholder="Accept" value={h.name} classNames={{ input: "font-mono" }}
              onChange={(e) => set({ headers: fields.headers.map((x, j) => j === i ? { ...x, name: e.currentTarget.value } : x) })} />
            <TextInput className="flex-1" label={i === 0 ? t("Value") : undefined} aria-label={t("Value")} placeholder="application/json" value={h.value} classNames={{ input: "font-mono" }}
              onChange={(e) => set({ headers: fields.headers.map((x, j) => j === i ? { ...x, value: e.currentTarget.value } : x) })} />
            <ActionIcon variant="subtle" color="gray" size="lg" aria-label={t("Remove this header")} onClick={() => set({ headers: fields.headers.filter((_, j) => j !== i) })}><IconTrash size={16} /></ActionIcon>
          </Group>
        ))}
        <Anchor size="sm" component="button" type="button" onClick={() => set({ headers: [...fields.headers, { name: "", value: "" }] })} className="self-start">{t("Add a header")}</Anchor>
      </Stack>
    );
  }
  // Storage.
  return (
    <SimpleGrid cols={cols}>
      {kind === "r2" && <TextInput label={t("Account ID")} description={t("On the R2 page of your Cloudflare dashboard.")} value={fields.accountId} onChange={(e) => set({ accountId: e.currentTarget.value })} />}
      {kind === "s3" && <TextInput label={t("Region")} placeholder="us-east-1" description={t("Where the bucket lives.")} value={fields.region} onChange={(e) => set({ region: e.currentTarget.value })} />}
      {kind === "other" && <TextInput label={t("Address")} placeholder="https://minio.example.com" description={t("The storage's S3 address.")} value={fields.endpoint} onChange={(e) => set({ endpoint: e.currentTarget.value })} />}
      <TextInput label={t("Bucket")} placeholder="training-data" value={fields.bucket} onChange={(e) => set({ bucket: e.currentTarget.value })} />
      {kind === "other" && <TextInput label={t("Region")} placeholder="us-east-1" description={t("Leave empty if the storage doesn't use one.")} value={fields.region} onChange={(e) => set({ region: e.currentTarget.value })} />}
      <TextInput label={t("Access key ID")} value={fields.accessKeyId} onChange={(e) => set({ accessKeyId: e.currentTarget.value })} autoComplete="off" />
      <PasswordInput label={t("Secret access key")} description={kept ?? t("Stored encrypted. Read access is enough.")} value={secret} onChange={(e) => onSecret(e.currentTarget.value)} autoComplete="off" />
    </SimpleGrid>
  );
}

// ReadThrough says who connects to a database: this server, or workers on
// the database's own network, for one only they can reach. Several can
// be picked: the first one connected reads, and another takes over when
// it drops.
function ReadThrough({ via, onChange }: { via: string[]; onChange: (via: string[]) => void }) {
  const { data, isError } = useQuery({ ...listWorkerChoices, retry: false });
  const [workers, setWorkers] = useState(via.length > 0);
  const all = data?.workers ?? [];
  // Workers with reading turned on on their page can be picked, and ones
  // already picked stay so they can be taken off.
  const choices = all.filter((w) => w.readData || via.includes(w.id)).map((w) => ({
    value: w.id,
    label: !w.readData ? t("{name} (reading is off)", { name: w.name })
      : !w.online ? t("{name} (offline)", { name: w.name })
      : w.readsData ? w.name : t("{name} (needs an update to read databases)", { name: w.name }),
  }));
  const readers = all.filter((w) => w.readsData).length;
  const turnedOn = all.filter((w) => w.readData).length;
  if (isError && via.length === 0) return null; // can't list workers: connect from here, as before
  return (
    <Stack gap={6}>
      <div>
        <Text size="sm" fw={500} mb={4}>{t("Who connects to it")}</Text>
        <SegmentedControl value={workers ? "workers" : "here"} onChange={(v) => { setWorkers(v === "workers"); if (v === "here") onChange([]); }} data={[
          { value: "here", label: t("This server") },
          { value: "workers", label: t("Workers on its network") },
        ]} />
      </div>
      {workers && (
        <>
          <MultiSelect label={t("Workers that read it")} description={t("For a database only machines on its own network can reach. The first one connected reads it, and another takes over if it drops.")}
            placeholder={via.length ? undefined : t("Pick one or more")} data={choices} value={via} onChange={onChange} searchable />
          {readers === 0 && (
            <Alert color="yellow" icon={<IconInfoCircle size={16} />} p="xs">
              <Text size="sm">{turnedOn === 0
                ? t("No worker reads databases yet. Open a worker on that network under Settings → Workers and turn on Read databases on its network.")
                : t("None of the workers that read databases is connected right now. Reads wait for one to come back.")}</Text>
            </Alert>
          )}
        </>
      )}
    </Stack>
  );
}

// PasteString reads a pasted connection string into the fields.
function PasteString({ kind, onRead, onCancel }: { kind: Kind; onRead: (f: Partial<Fields>, secret: string) => void; onCancel: () => void }) {
  const [text, setText] = useState("");
  const parse = useMutation(ConnectionService.method.parseConnectionString, {
    onSuccess: (res) => {
      const f = fieldsOf(res.settings);
      onRead(f.raw ? { raw: true } : { host: f.host, port: f.port, database: f.database, user: f.user, ssl: f.ssl, raw: false }, res.secret);
    },
  });
  return (
    <Card withBorder radius="md" padding="sm">
      <Stack gap="xs">
        {parse.error && <Alert color="red" icon={<IconAlertCircle />}>{message(parse.error)}</Alert>}
        <Textarea label={t("Connection string")} placeholder={kind === "postgres" ? "postgres://user:password@db.example.com:5432/shop" : "user:password@tcp(db.example.com:3306)/shop"}
          description={t("We fill in the fields from it. Anything the fields can't hold keeps the string whole.")} autosize minRows={2} value={text} onChange={(e) => setText(e.currentTarget.value)} classNames={{ input: "font-mono" }} />
        <Group gap="xs">
          <Button size="xs" variant="default" disabled={!text.trim()} loading={parse.isPending} onClick={() => parse.mutate({ kind, connectionString: text })}>{t("Fill in the fields")}</Button>
          <Button size="xs" variant="subtle" color="gray" onClick={onCancel}>{t("Cancel")}</Button>
        </Group>
      </Stack>
    </Card>
  );
}

// TestResult says how a test went, with a few rows when a web API answered.
export function TestResult({ res }: { res: TestConnectionResponse }) {
  return (
    <Stack gap="xs">
      <Alert color={res.ok ? "teal" : "red"} icon={res.ok ? <IconCheck /> : <IconAlertCircle />}>
        {res.message}
        {res.ok && res.found && <> {t("The rows were in {path}.", { path: res.found })}</>}
      </Alert>
      {res.columns.length > 0 && (
        <ScrollArea type="auto">
          <Table withTableBorder fz="xs">
            <Table.Thead><Table.Tr>{res.columns.map((c) => <Table.Th key={c} className="font-mono">{c}</Table.Th>)}</Table.Tr></Table.Thead>
            <Table.Tbody>{res.sample.map((r, i) => <Table.Tr key={i}>{r.values.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}</Table.Tbody>
          </Table>
        </ScrollArea>
      )}
    </Stack>
  );
}

// StatusBadge says whether a saved connection worked when last tried.
export function StatusBadge({ c }: { c: SavedConnection }) {
  if (!c.checkTime) return <Badge variant="light" color="gray">{t("Not tried yet")}</Badge>;
  return c.checkOk
    ? <Badge variant="light" color="teal" leftSection={<IconCheck size={12} />}>{t("Works")}</Badge>
    : <Badge variant="light" color="red" leftSection={<IconAlertCircle size={12} />}>{t("Can't connect")}</Badge>;
}

export function checkedText(c: SavedConnection) {
  if (!c.checkTime) return t("Not tried yet");
  return c.checkOk ? t("Worked {when}", { when: ago(c.checkTime) }) : t("Failed {when}", { when: ago(c.checkTime) });
}

export function usesText(n: number) {
  if (n === 0) return t("Not used yet");
  if (n === 1) return t("Used by 1 thing");
  return t("Used by {n} things", { n });
}

// KindTiles is the first step of adding a connection: what to connect.
export function KindTiles({ value, onChange, only }: { value: Kind; onChange: (k: Kind) => void; only?: Group[] }) {
  const groups = (["database", "storage", "webapi"] as Group[]).filter((g) => !only || only.includes(g));
  return (
    <Stack gap="lg">
      {groups.map((g) => (
        <div key={g}>
          {groups.length > 1 && <Text fw={700} mb="xs">{groupLabels[g]}</Text>}
          <SimpleGrid cols={{ base: 1, sm: 3 }}>
            {offered.filter((k) => k.group === g).map((k) => (
              <UnstyledButton key={k.kind} onClick={() => onChange(k.kind)} aria-pressed={value === k.kind}
                className={`rounded-xl border-2 p-3 text-left ${value === k.kind ? "border-[var(--mantine-color-teal-7)] ring-4 ring-[var(--mantine-color-teal-light)]" : "border-[var(--mantine-color-default-border)]"}`}>
                <Group wrap="nowrap" gap="sm">
                  <ThemeIcon variant="light" size={36} radius="md"><k.icon size={20} /></ThemeIcon>
                  <div><Text fw={650} size="sm">{k.label}</Text><Text size="xs" c="dimmed">{k.hint}</Text></div>
                </Group>
              </UnstyledButton>
            ))}
          </SimpleGrid>
        </div>
      ))}
    </Stack>
  );
}

// NewConnection is adding a connection without leaving the page: it is
// saved under Connections and picked here.
export function NewConnection({ opened, onClose, only, onSaved }: { opened: boolean; onClose: () => void; only: Group[]; onSaved: (c: SavedConnection) => void }) {
  const queryClient = useQueryClient();
  const first = offered.find((k) => only.includes(k.group))!.kind;
  const [kind, setKind] = useState<Kind>(first);
  const [fields, setFields] = useState<Fields>(noFields);
  const [secret, setSecret] = useState("");
  const [name, setName] = useState("");
  const [path, setPath] = useState("");
  const test = useMutation(ConnectionService.method.testConnection);
  const create = useMutation(ConnectionService.method.createConnection, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allConnectionQueries });
      if (res.connection) onSaved(res.connection);
      close();
    },
  });
  const close = () => { setFields(noFields); setSecret(""); setName(""); setPath(""); test.reset(); create.reset(); setKind(first); onClose(); };
  const edit = (f: Fields) => { setFields(f); test.reset(); };
  const choices = offered.filter((k) => only.includes(k.group));
  const ready = filled(kind, fields, secret, false);
  const named = name.trim() || suggestName(kind, fields);
  return (
    <Modal opened={opened} onClose={close} title={<Text fw={700} size="lg">{t("New connection")}</Text>} size="lg" radius="lg" centered>
      <Stack gap="sm">
        {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
        {choices.length > 1 && (
          <Select label={t("What to connect")} data={choices.map((k) => ({ value: k.kind, label: k.label }))} value={kind} allowDeselect={false}
            onChange={(v) => { if (v) { setKind(v as Kind); setFields(noFields); setSecret(""); test.reset(); } }} />
        )}
        <TextInput label={t("Name")} description={t("What people see when they pick it.")} placeholder={suggestName(kind, fields) || t("Shop database")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
        <ConnectionFields kind={kind} fields={fields} onFields={edit} secret={secret} onSecret={(s) => { setSecret(s); test.reset(); }} compact />
        {kind === "webapi" && <TextInput label={t("Path to try")} placeholder="/orders?limit=5" value={path} onChange={(e) => { setPath(e.currentTarget.value); test.reset(); }} classNames={{ input: "font-mono" }} />}
        <Group><Button variant="default" disabled={!ready} loading={test.isPending} onClick={() => test.mutate({ kind, settings: settingsOf(fields, kind), secret, path })}>{t("Test the connection")}</Button></Group>
        {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
        {test.data && <TestResult res={test.data} />}
        <Alert variant="light" color="gray" icon={<IconInfoCircle />}>{t("It is saved under Connections, so you can pick it again for other models.")}</Alert>
        <Group justify="flex-end">
          <Button variant="default" onClick={close}>{t("Cancel")}</Button>
          <Button disabled={!ready || !named} loading={create.isPending} onClick={() => create.mutate({ name: named, kind, settings: settingsOf(fields, kind), secret })}>{t("Save and use it")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// ConnectionPicker picks a saved connection of the given groups, or makes
// a new one in place.
export function ConnectionPicker({ only, value, onChange, label }: { only: Group[]; value: string; onChange: (id: string, c?: SavedConnection) => void; label?: string }) {
  const list = useQuery(listConnections);
  const navigate = useNavigate();
  const [adding, setAdding] = useState(false);
  const fits = (list.data?.connections ?? []).filter((c) => only.includes(kindOf(c.kind).group));
  const picked = fits.find((c) => c.id === value);
  const Ico = picked ? kindOf(picked.kind).icon : only[0] === "storage" ? IconBucket : only[0] === "webapi" ? IconApi : IconDatabase;
  const newOne = <NewConnection opened={adding} onClose={() => setAdding(false)} only={only} onSaved={(c) => onChange(c.id, c)} />;
  // Once one is picked it shows as a single row: what it is, whether it
  // works and where it points, with one menu to change it.
  if (picked) {
    return (
      <Stack gap={4}>
        {label && <Text size="sm" fw={500}>{label}</Text>}
        <div className="conn-row">
          <ThemeIcon variant="white" color="gray" size={38} radius="md" className="shrink-0"><Ico size={20} /></ThemeIcon>
          <div className="min-w-0 flex-1">
            <Group gap={8} wrap="wrap">
              <Text fw={650} truncate>{picked.name}</Text>
              <Badge variant="default" className="border-0">{kindOf(picked.kind).label}</Badge>
              <StatusBadge c={picked} />
            </Group>
            <Text size="xs" c="dimmed" truncate>
              <span className="font-mono">{picked.summary}</span>{picked.settings?.user ? <> · {t("as {user}", { user: picked.settings.user })}</> : null}
            </Text>
          </div>
          <Menu position="bottom-end" withinPortal>
            <Menu.Target>
              <Button variant="white" color="dark" size="sm" rightSection={<IconChevronDown size={14} />}>{t("Change")}</Button>
            </Menu.Target>
            <Menu.Dropdown>
              {fits.length > 1 && <Menu.Label>{t("Use another connection")}</Menu.Label>}
              {fits.filter((c) => c.id !== picked.id).map((c) => {
                const K = kindOf(c.kind).icon;
                return <Menu.Item key={c.id} leftSection={<K size={16} />} onClick={() => onChange(c.id, c)}>{c.name} · {kindOf(c.kind).label}</Menu.Item>;
              })}
              {fits.length > 1 && <Menu.Divider />}
              <Menu.Item leftSection={<IconPlus size={16} />} onClick={() => setAdding(true)}>{t("New connection")}</Menu.Item>
              <Menu.Item leftSection={<IconSettings size={16} />} onClick={() => navigate({ to: "/connections/$id", params: { id: picked.id } })}>{t("Manage connections")}</Menu.Item>
            </Menu.Dropdown>
          </Menu>
        </div>
        {list.error && <Text size="xs" c="red">{message(list.error)}</Text>}
        {newOne}
      </Stack>
    );
  }
  return (
    <Stack gap={4}>
      <Group align="flex-end" wrap="nowrap" gap="xs">
        <Select className="flex-1" label={label ?? t("Connection")} placeholder={list.isPending ? t("Loading…") : fits.length === 0 ? t("None yet. Add one with New.") : t("Pick a connection")}
          data={fits.map((c) => ({ value: c.id, label: `${c.name} · ${kindOf(c.kind).label}` }))} value={null}
          onChange={(v) => v && onChange(v, fits.find((c) => c.id === v))} allowDeselect={false} searchable={fits.length > 8}
          leftSection={<Ico size={16} />} />
        <Button variant="default" leftSection={<IconPlus size={16} />} onClick={() => setAdding(true)}>{t("New")}</Button>
      </Group>
      {list.error && <Text size="xs" c="red">{message(list.error)}</Text>}
      {newOne}
    </Stack>
  );
}
