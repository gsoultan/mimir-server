import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Button, Code, CopyButton, Group, Modal, NativeSelect, Stack, Table, Text, TextInput, Tooltip } from "@mantine/core";
import { useDisclosure, useMediaQuery } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconCopy, IconKey, IconTrash } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../api/client";
import { ApiKeyService, type ApiKey } from "../../api/gen/mimir/v1/access_pb";
import type { Model } from "../../api/gen/mimir/v1/model_pb";
import { allKeyQueries, getModel, listApiKeys, listModels, listWebhooks, whoAmI } from "../../api/queries";
import { AccessPicker, describe, type AccessValue } from "../../components/AccessPicker";
import { Acts, Note, Page, Pane, Pills, Says, Side, Small, Switcher, Wide } from "../../components/kit";
import { ButtonLink } from "../../components/links";
import { ToneTag } from "../../components/UseParts";
import { CodeBlock } from "../../components/CodeBlock";
import { Usage } from "../../components/Usage";
import { VisitPlansAPI } from "../../components/VisitPlansAPI";
import { Webhooks } from "../../components/Webhooks";
import { ago } from "../../lib/format";
import { t } from "../../i18n";

const tabNames = ["ask", "keys", "openai", "assistants", "visits", "webhooks", "usage"] as const;
type Tab = (typeof tabNames)[number];

export const Route = createFileRoute("/_app/apps")({
  validateSearch: z.object({ tab: z.enum(tabNames).optional(), model: z.string().optional() }),
  loader: async ({ context }) => {
    const me = await context.queryClient.ensureQueryData(whoAmI);
    await Promise.all([
      context.queryClient.ensureQueryData(listApiKeys),
      context.queryClient.ensureQueryData(listModels),
      me.permissions.includes("webhooks.manage") ? context.queryClient.ensureQueryData(listWebhooks) : null,
    ]);
  },
  component: Apps,
});

function Apps() {
  const { data } = useSuspenseQuery(listApiKeys);
  const { data: models } = useSuspenseQuery(listModels);
  const { data: me } = useSuspenseQuery(whoAmI);
  const { queryClient } = Route.useRouteContext();
  const { tab } = Route.useSearch();
  const navigate = Route.useNavigate();
  const [creating, create] = useDisclosure();
  const [secret, setSecret] = useState<string>();
  const [revoking, setRevoking] = useState<ApiKey>();
  const names = new Map(models.models.map((m) => [m.id, m.name]));
  const narrow = useMediaQuery("(max-width: 47.99em)");
  const refresh = () => queryClient.invalidateQueries({ queryKey: allKeyQueries });
  const revoke = useMutation(ApiKeyService.method.revokeApiKey, {
    onSuccess: async () => { await refresh(); notifications.show({ message: t("{name} no longer works.", { name: revoking?.name }) }); setRevoking(undefined); },
  });
  const tabs = [["ask", t("Ask from an app")], ["keys", t("Keys")], ["openai", t("Like OpenAI")], ["assistants", t("AI assistants")], ["visits", t("Solutions and plans")], ...(me.permissions.includes("webhooks.manage") ? [["webhooks", t("Tell my app")]] : []), ["usage", t("Usage")]] as const;
  const shown = tabs.some(([t]) => t === tab) ? tab! : "ask";
  const go = (v: Tab) => void navigate({ search: (cur) => ({ ...cur, tab: v }), replace: true });

  return (
    <Page title={t("Connect apps")} intro={t("Let your website, your app or a sheet ask mimir. Apps ask with a key: give each app its own, limited to the models it needs.")}
      actions={<ButtonLink variant="default" to="/try">{t("Try a model first")}</ButtonLink>}>
      <Pills label={t("Parts of this page")} value={shown} onChange={go} data={tabs.map(([value, label]) => ({ value: value as Tab, label }))} />

      {shown === "ask" && <AskFromApp models={models.models} onKey={create.open} onKeys={() => go("keys")} />}

      {shown === "keys" && (
        <Pane title={t("Keys")} intro={t("Each app gets its own key. A key sees only the models it is allowed to use.")}
          actions={<Button leftSection={<IconKey size={18} />} onClick={create.open}>{t("Make a key")}</Button>}>
          {data.apiKeys.length === 0 ? (
            <Says>{t("No keys yet")}. {t("Make one and paste it into your app.")}</Says>
          ) : narrow ? (
            <ul className="m-0 flex list-none flex-col gap-3 p-0" aria-label={t("Keys")}>
              {data.apiKeys.map((k) => {
                const recent = !!k.lastUsedTime && Date.now() - Number(k.lastUsedTime.seconds) * 1000 < 30 * 86_400_000;
                return (
                  <li key={k.id} className="k-box">
                    <div className="flex items-start justify-between gap-3">
                      <div className="min-w-0">
                        <b className="k-name break-words">{k.name}</b>
                        <Text size="xs" c="dimmed" ff="monospace" className="break-all">{k.prefix}…</Text>
                      </div>
                      <ActionIcon variant="subtle" color="red" aria-label={t("Revoke {name}", { name: k.name })} onClick={() => setRevoking(k)}><IconTrash size={16} /></ActionIcon>
                    </div>
                    <span className="k-says">{describe(k.access, names)}</span>
                    <div className="flex flex-wrap items-center gap-2">
                      <ToneTag tone={recent ? "ok" : "idle"}>{recent ? t("Working") : k.lastUsedTime ? t("Not used lately") : t("Not used yet")}</ToneTag>
                      <span className="k-says">{k.lastUsedTime ? t("Last used {when}", { when: ago(k.lastUsedTime) }) : t("Never used")}</span>
                    </div>
                  </li>
                );
              })}
            </ul>
          ) : (
            <Wide label={t("Keys")}>
              <Table highlightOnHover>
                <Table.Thead>
                  <Table.Tr>
                    <Table.Th>{t("Key")}</Table.Th>
                    <Table.Th>{t("Can use")}</Table.Th>
                    <Table.Th>{t("Last used")}</Table.Th>
                    <Table.Th>{t("Status")}</Table.Th>
                    <Table.Th w={48}><span className="sr-only">{t("Revoke")}</span></Table.Th>
                  </Table.Tr>
                </Table.Thead>
                <Table.Tbody>
                  {data.apiKeys.map((k) => {
                    const recent = !!k.lastUsedTime && Date.now() - Number(k.lastUsedTime.seconds) * 1000 < 30 * 86_400_000;
                    return (
                      <Table.Tr key={k.id}>
                        <Table.Td miw={160}>
                          <Text fw={650} className="break-words">{k.name}</Text>
                          <Text size="xs" c="dimmed" ff="monospace">{k.prefix}…</Text>
                        </Table.Td>
                        <Table.Td miw={160} c="dimmed">{describe(k.access, names)}</Table.Td>
                        <Table.Td c="dimmed" className="whitespace-nowrap">{k.lastUsedTime ? ago(k.lastUsedTime) : t("Never")}</Table.Td>
                        <Table.Td miw={140}><ToneTag tone={recent ? "ok" : "idle"}>{recent ? t("Working") : k.lastUsedTime ? t("Not used lately") : t("Not used yet")}</ToneTag></Table.Td>
                        <Table.Td>
                          <Tooltip label={t("Revoke")}>
                            <ActionIcon variant="subtle" color="red" aria-label={t("Revoke {name}", { name: k.name })} onClick={() => setRevoking(k)}><IconTrash size={16} /></ActionIcon>
                          </Tooltip>
                        </Table.Td>
                      </Table.Tr>
                    );
                  })}
                </Table.Tbody>
              </Table>
            </Wide>
          )}
        </Pane>
      )}

      {shown === "openai" && <OpenAICard models={models.models.filter((m) => m.language)} />}
      {shown === "assistants" && <Assistants onKey={create.open} />}
      {shown === "visits" && (
        <>
          <Note>{t("Each solution's page shows how your app can ask it, with a ready example.")}{" "}<ButtonLink variant="subtle" size="compact-md" to="/solutions">{t("Your solutions")}</ButtonLink></Note>
          <VisitPlansAPI />
        </>
      )}
      {shown === "usage" && <Usage userId={me.user?.id ?? ""} />}
      {shown === "webhooks" && me.permissions.includes("webhooks.manage") && <Webhooks />}

      <KeyModal key={creating ? "open" : "closed"} opened={creating} onClose={create.close} maxRole={me.user?.access?.role ?? 1} userAllModels={me.user?.access?.allModels ?? false} onCreated={async (s) => { await refresh(); setSecret(s); create.close(); }} />

      <Modal opened={!!secret} onClose={() => setSecret(undefined)} title={t("Your new key")} centered closeOnClickOutside={false}>
        <Alert color="yellow" mb="md">{t("Copy it now. For safety, it's shown only this once.")}</Alert>
        <Group wrap="nowrap" gap="xs">
          <Code block className="flex-1 break-all">{secret}</Code>
          <CopyButton value={secret ?? ""}>
            {({ copied, copy }) => <Button onClick={copy} leftSection={copied ? <IconCheck size={16} /> : <IconCopy size={16} />}>{copied ? t("Copied") : t("Copy")}</Button>}
          </CopyButton>
        </Group>
        <Group justify="flex-end" mt="lg"><Button onClick={() => setSecret(undefined)}>{t("I've saved it")}</Button></Group>
      </Modal>

      <Modal opened={!!revoking} onClose={() => setRevoking(undefined)} title={t("Revoke {name}?", { name: revoking?.name })} centered>
        <Text mb="lg">{t("Any app using this key stops getting answers right away.")}</Text>
        {revoke.error && <Alert color="red" mb="md" icon={<IconAlertCircle />}>{message(revoke.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={() => setRevoking(undefined)}>{t("Keep it")}</Button>
          <Button color="red" loading={revoke.isPending} onClick={() => revoking && revoke.mutate({ id: revoking.id })}>{t("Revoke")}</Button>
        </Group>
      </Modal>
    </Page>
  );
}

function KeyModal({ opened, onClose, maxRole, userAllModels, onCreated }: { opened: boolean; onClose: () => void; maxRole: number; userAllModels: boolean; onCreated: (secret: string) => Promise<void> }) {
  const [name, setName] = useState("");
  const [access, setAccess] = useState<AccessValue>({ role: 1, allModels: userAllModels, modelIds: [] });
  const create = useMutation(ApiKeyService.method.createApiKey, { onSuccess: (res) => onCreated(res.secret) });
  return (
    <Modal opened={opened} onClose={onClose} title={t("Make a key")} centered size="lg">
      <form onSubmit={(e) => { e.preventDefault(); create.mutate({ name, access }); }}>
        <Stack>
          <TextInput label={t("What is this key for?")} placeholder={t("e.g. Shop checkout")} required maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} data-autofocus />
          <AccessPicker value={access} onChange={setAccess} maxRole={Math.min(maxRole, 2)} subject={t("this key")} />
          {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
            <Button type="submit" loading={create.isPending}>{t("Make key")}</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}

// OpenAICard shows how apps made for OpenAI reach the language models.
function OpenAICard({ models }: { models: Model[] }) {
  const base = `${location.origin}/v1`;
  const name = models[0]?.language?.apiName ?? t("<model name>");
  const curl = `curl ${base}/chat/completions \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '{
    "model": "${name}",
    "stream": true,
    "messages": [{"role": "user", "content": "Hello!"}]
  }'`;
  const python = `from openai import OpenAI

client = OpenAI(base_url="${base}", api_key="mimir_...")

for part in client.chat.completions.create(
        model="${name}", stream=True,
        messages=[{"role": "user", "content": "Hello!"}]):
    print(part.choices[0].delta.content or "", end="")`;
  const js = `import OpenAI from "openai";

const client = new OpenAI({ baseURL: "${base}", apiKey: "mimir_..." });

const stream = await client.chat.completions.create({
  model: "${name}",
  stream: true,
  messages: [{ role: "user", content: "Hello!" }],
});
for await (const part of stream) process.stdout.write(part.choices[0]?.delta?.content ?? "");`;
  const [lang, setLang] = useState<"curl" | "python" | "js">("curl");
  return (
    <Side min={320}>
      <Pane title={t("Use it like OpenAI")} intro={t("Apps and tools built for OpenAI can talk to your language models. Give them this address and a mimir key instead of an OpenAI one. Nothing leaves your server.")}>
        <div>
          <Text fw={600} mb={6}>{t("Address (base URL)")}</Text>
          <Copyable value={base} />
        </div>
        <div>
          <Text fw={600} mb={6}>{t("Model names")}</Text>
          {models.length === 0 ? (
            <Says>{t("No language models yet. Add one from a GGUF file under Models, and its name shows up here.")}</Says>
          ) : (
            <Wide label={t("Model names")}>
              <Table verticalSpacing="xs">
                <Table.Thead><Table.Tr><Table.Th>{t("Model")}</Table.Th><Table.Th>{t("Name to send")}</Table.Th></Table.Tr></Table.Thead>
                <Table.Tbody>
                  {models.map((m) => (
                    <Table.Tr key={m.id}><Table.Td>{m.name}</Table.Td><Table.Td><Code>{m.language?.apiName}</Code></Table.Td></Table.Tr>
                  ))}
                </Table.Tbody>
              </Table>
            </Wide>
          )}
          <Says>{t("A key only sees the models it's allowed to use. The name follows the model's name, so renaming a model changes it.")}</Says>
        </div>
      </Pane>
      <Pane title={t("An example")} intro={<>{t("Works with")}{" "}<Code>/v1/chat/completions</Code>, <Code>/v1/completions</Code>{" "}{t("and")}{" "}<Code>/v1/models</Code>{t(". Add")}{" "}<Code>"stream": true</Code>{" "}{t("to get the answer word by word as it's written.")}</>}>
        <Switcher label={t("Language")} value={lang} onChange={setLang} data={[{ value: "curl", label: t("curl") }, { value: "python", label: t("Python") }, { value: "js", label: t("JavaScript") }]} />
        <CodeBlock code={lang === "curl" ? curl : lang === "python" ? python : js} />
      </Pane>
    </Side>
  );
}

// Copyable is a short text to copy, such as an address, with its button.
function Copyable({ value }: { value: string }) {
  return (
    <Group gap="xs" wrap="wrap">
      <Code block className="min-w-0 flex-[1_1_200px] break-all">{value}</Code>
      <CopyButton value={value}>
        {({ copied, copy }) => <Button variant="default" onClick={copy} leftSection={copied ? <IconCheck size={16} /> : <IconCopy size={16} />}>{copied ? t("Copied") : t("Copy")}</Button>}
      </CopyButton>
    </Group>
  );
}

// AskFromApp is the quickest way in: pick a model, make a key, copy a
// ready question in the language the app is made in.
function AskFromApp({ models, onKey, onKeys }: { models: Model[]; onKey: () => void; onKeys: () => void }) {
  const { model: asked } = Route.useSearch();
  const navigate = Route.useNavigate();
  const [lang, setLang] = useState<"curl" | "python" | "js" | "grpc">("curl");
  const picked = models.find((m) => m.id === asked) ?? models.find((m) => !m.language) ?? models[0];
  const { data } = useQuery({ ...getModel(picked?.id ?? ""), enabled: !!picked });
  const m = data?.model;
  // A question with a made-up value for each column the model reads.
  const fields: Record<string, string> = {};
  for (const c of m?.columns ?? []) if (c.kind !== "id" && c.kind !== "photo" && Object.keys(fields).length < 6) fields[c.name] = c.values[0] ?? (c.kind === "yesno" ? "yes" : c.kind === "number" ? "1" : "");
  const id = picked?.id ?? t("<model id>");
  const body = Object.keys(fields).length > 0 ? { modelId: id, fields } : { modelId: id, input: { values: [] } };
  const url = `${location.origin}/mimir.v1.PredictService/Predict`;
  const code = {
    curl: `curl ${url} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${JSON.stringify(body, null, 2)}'`,
    python: `import requests

answer = requests.post(
    "${url}",
    headers={"Authorization": "Bearer mimir_..."},
    json=${JSON.stringify(body, null, 4).replace(/\n/g, "\n    ")},
).json()
print(answer)`,
    js: `const answer = await fetch("${url}", {
  method: "POST",
  headers: { "Authorization": "Bearer mimir_...", "Content-Type": "application/json" },
  body: JSON.stringify(${JSON.stringify(body, null, 2).replace(/\n/g, "\n  ")}),
}).then((r) => r.json());
console.log(answer);`,
    grpc: `grpcurl -plaintext -H 'Authorization: Bearer mimir_...' \\
  -d '${JSON.stringify(Object.keys(fields).length > 0 ? { model_id: id, fields } : { model_id: id, input: { values: [] } })}' \\
  ${location.host} mimir.v1.PredictService/Predict`,
  }[lang];
  return (
    <Side min={320}>
      <Pane label={t("Ask from an app")}>
        <Small>{t("1. Pick what to ask")}</Small>
        {models.length === 0
          ? <Says>{t("Build or upload a model first, then come back to try it.")}</Says>
          : <NativeSelect label={t("Model")} value={picked?.id} data={models.map((x) => ({ value: x.id, label: x.name }))} onChange={(e) => void navigate({ search: (cur) => ({ ...cur, model: e.currentTarget.value }), replace: true })} />}
        <Small>{t("2. Make a key")}</Small>
        <Says>{t("You need one key for each app.")}</Says>
        <Acts>
          <Button variant="light" leftSection={<IconKey size={18} />} onClick={onKey}>{t("Make a key")}</Button>
          <Button variant="default" onClick={onKeys}>{t("See all keys")}</Button>
        </Acts>
        <Small>{t("3. Copy the question")}</Small>
        <Says>{t("Give it to the person who makes your app. Put your key in the Authorization header. Every model works over HTTP and gRPC.")}</Says>
      </Pane>
      <Pane label={t("The question")} end={picked && <ButtonLink to="/try" search={{ model: picked.id }}>{t("Try it here")}</ButtonLink>}>
        <Switcher label={t("Language")} value={lang} onChange={setLang} data={[{ value: "curl", label: t("curl") }, { value: "python", label: t("Python") }, { value: "js", label: t("JavaScript") }, { value: "grpc", label: t("gRPC") }]} />
        <CodeBlock code={code} />
        {Object.keys(fields).length === 0 && <Says>{t("One number for each input, in the order its page lists them.")}</Says>}
      </Pane>
    </Side>
  );
}

// Assistants says how Claude, ChatGPT, Cursor and other AI assistants use
// the models, over the Model Context Protocol.
function Assistants({ onKey }: { onKey: () => void }) {
  const url = `${location.origin}/mcp`;
  const claude = `claude mcp add --transport http mimir ${url} \\
  --header "Authorization: Bearer mimir_..."`;
  return (
    <Side min={320}>
      <Pane title={t("AI assistants")} intro={t("Claude, ChatGPT, Cursor and other assistants can ask your models and your documents. They use the same keys as apps, so a key's models and limits apply.")}
        end={<Button variant="light" leftSection={<IconKey size={18} />} onClick={onKey}>{t("Make a key")}</Button>}>
        <div>
          <Text fw={600} mb={6}>{t("Address")}</Text>
          <Copyable value={url} />
        </div>
        <Says>{t("In the assistant's settings, add a connector with this address, and send the key as Authorization: Bearer and the key.")}</Says>
        <ul className="m-0 flex flex-col gap-1 pl-5">
          <li className="k-says">{t("It can list the models and collections the key may use.")}</li>
          <li className="k-says">{t("It can ask a model about one case, or about up to 1,000 rows at once.")}</li>
          <li className="k-says">{t("It can find passages in your documents, and answer from them with the sources.")}</li>
        </ul>
      </Pane>
      <Pane title={t("For Claude Code")} intro={t("Run this once on the computer where you use it.")}>
        <CodeBlock code={claude} />
      </Pane>
    </Side>
  );
}
