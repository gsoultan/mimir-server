import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Card, CopyButton, Drawer, Group, Progress, SegmentedControl, Stack, Table, Tabs, Text, TextInput, Textarea, ThemeIcon } from "@mantine/core";
import { IconAlertCircle, IconCopy, IconFileSpreadsheet, IconId, IconList, IconRowInsertBottom, IconSend } from "@tabler/icons-react";
import { useEffect, useRef, useState, type ReactNode } from "react";

import { SolutionService, type Solution } from "../api/gen/mimir/v1/solution_pb";
import { t } from "../i18n";
import { CodeBlock } from "./CodeBlock";
import { CsvDrop, type CsvFile } from "./CsvDrop";
import { SolutionAPIFields } from "./SolutionAPIFields";
import { numeric, shownValue, v2, type APIField, type APIRows } from "../lib/apifields";
import { AnchorLink } from "./links";

type Answer = { status: number; ms: number; body: string; json?: unknown };
type Mode = "row" | "id" | "list";

const key = "Bearer mimir_...";

// call sends a request as the signed-in person and reads the answer.
async function call(url: string, init: RequestInit): Promise<Answer> {
  const start = performance.now();
  try {
    const res = await fetch(url, { ...init, credentials: "same-origin" });
    const text = await res.text();
    let json: unknown;
    try { json = JSON.parse(text); } catch { json = undefined; }
    return { status: res.status, ms: Math.round(performance.now() - start), body: json ? JSON.stringify(json, null, 2) : text, json };
  } catch {
    return { status: 0, ms: Math.round(performance.now() - start), body: t("Can't reach the server. Check that mimir-server is running.") };
  }
}

const errorOf = (a?: Answer) => a && (a.status < 200 || a.status > 299) ? ((a.json as { message?: string } | undefined)?.message ?? a.body) : undefined;

// TrySolutionAPI is a drawer that calls a solution the three ways an app
// can: answer a few rows now, look up one id in the newest result, or
// send a whole list to run on. Here it runs as the signed-in person, and
// shows the code an app would send with its own key.
export function TrySolutionAPI({ solution: s, sample, opened, onClose }: { solution: Solution; sample?: string[]; opened: boolean; onClose: () => void }) {
  // Any finished result can be looked up: by its id column, or else by
  // the columns that name ids (customer_id).
  const hasKeys = !!s.result?.columns?.length;
  const [mode, setMode] = useState<Mode>("row");
  useEffect(() => { if (opened) setMode("row"); }, [opened]);
  const modes: { value: Mode; label: ReactNode }[] = [
    { value: "row", label: <ModeLabel icon={<IconRowInsertBottom size={16} />} text={t("Per row")} /> },
    { value: "id", label: <ModeLabel icon={<IconId size={16} />} text={t("Per id")} /> },
    { value: "list", label: <ModeLabel icon={<IconList size={16} />} text={t("Whole list")} /> },
  ];
  return (
    <Drawer opened={opened} onClose={onClose} position="right" size="xl" title={<Text fw={650}>{t("Try the API")}</Text>}>
      <Stack gap="md">
        <Text size="sm" c="dimmed">{t("Apps can use this solution in three ways. Here it runs as you, so you can see what comes back before you write any code.")}</Text>
        <SegmentedControl fullWidth value={mode} onChange={(v) => setMode(v as Mode)} data={modes} />
        {mode === "row" && <PerRow s={s} sample={sample} opened={opened} />}
        {mode === "id" && <PerId s={s} hasKeys={hasKeys} sample={sample} />}
        {mode === "list" && <WholeList s={s} />}
        <Alert color="gray" variant="light">
          {t("An app sends the same requests with an API key that can ask models, in place of your sign-in.")}{" "}
          <AnchorLink to="/apps" search={{ tab: "keys" }}>{t("Make an API key")}</AnchorLink>
        </Alert>
      </Stack>
    </Drawer>
  );
}

function ModeLabel({ icon, text }: { icon: ReactNode; text: string }) {
  return <Group gap={6} wrap="nowrap" justify="center">{icon}<span>{text}</span></Group>;
}

// When explains when a way of calling fits, and what it costs.
function When({ title, children }: { title: string; children: ReactNode }) {
  return (
    <Card withBorder padding="sm" radius="md" bg="var(--mantine-color-default-hover)">
      <Text size="sm" fw={650}>{title}</Text>
      <Text size="sm" c="dimmed">{children}</Text>
    </Card>
  );
}

function Endpoint({ method, path }: { method: string; path: string }) {
  return (
    <Group gap="xs" wrap="nowrap">
      <Badge variant="light" color={method === "GET" ? "teal" : "violet"} className="shrink-0">{method}</Badge>
      <Text size="sm" ff="monospace" className="min-w-0 break-all">{path}</Text>
    </Group>
  );
}

function Status({ answer }: { answer?: Answer }) {
  if (!answer) return null;
  return (
    <Group gap={6} ml="auto" pr={4}>
      <Badge color={answer.status >= 200 && answer.status < 300 ? "teal" : "red"} variant="light">{answer.status || t("No answer")}</Badge>
      <Text size="xs" c="dimmed">{t("{ms} ms", { ms: answer.ms })}</Text>
    </Group>
  );
}

function Copy({ code }: { code: string }) {
  return (
    <CopyButton value={code}>
      {({ copied, copy }) => <Button variant="subtle" leftSection={<IconCopy size={16} />} onClick={copy}>{copied ? t("Copied") : t("Copy as curl")}</Button>}
    </CopyButton>
  );
}

// Records is a table of answers: one record for each row, field by
// field, as people read them: numbers with separators, yes or no, dates.
function Records({ fields, rows }: { fields: APIField[]; rows: Record<string, unknown>[] }) {
  const cols = rows.some((r) => "problem" in r) && !fields.some((f) => f.key === "problem") ? [...fields, { key: "problem", label: t("Problem"), from: "mimir", type: "text" } as APIField] : fields;
  return (
    <Table.ScrollContainer minWidth={420}>
      <Table fz="sm" striped>
        <Table.Thead><Table.Tr><Table.Th>#</Table.Th>{cols.map((c) => <Table.Th key={c.key} className={`whitespace-nowrap ${numeric(c.type) ? "text-right" : ""}`}>{c.label}</Table.Th>)}</Table.Tr></Table.Thead>
        <Table.Tbody>
          {rows.map((a, i) => (
            <Table.Tr key={i}>
              <Table.Td>{i + 1}</Table.Td>
              {cols.map((c) => (
                <Table.Td key={c.key} className={[
                  c.key === "problem" ? "text-[var(--mantine-color-red-7)]" : "",
                  c.main ? "font-semibold" : "",
                  numeric(c.type) ? "text-right tabular-nums whitespace-nowrap" : "",
                ].join(" ")}>
                  {c.key === "problem" ? String(a[c.key] ?? "") : c.type === "boolean" && typeof a[c.key] === "boolean"
                    ? <Badge variant="light" color={a[c.key] ? "teal" : "gray"}>{shownValue(a[c.key], c.type)}</Badge>
                    : shownValue(a[c.key], c.type)}
                </Table.Td>
              ))}
            </Table.Tr>
          ))}
        </Table.Tbody>
      </Table>
    </Table.ScrollContainer>
  );
}

// Answered shows an answer as records, as JSON, and as the code for an app.
function Answered({ answer, records, app, fields }: { answer?: Answer; records: ReactNode; app: ReactNode; fields: ReactNode }) {
  const [tab, setTab] = useState<string | null>("records");
  const err = errorOf(answer);
  useEffect(() => { if (answer) setTab(err ? "json" : "records"); }, [answer, err]);
  return (
    <Tabs value={tab} onChange={setTab}>
      <Tabs.List>
        <Tabs.Tab value="records">{t("Records")}</Tabs.Tab>
        <Tabs.Tab value="json">JSON</Tabs.Tab>
        <Tabs.Tab value="fields">{t("Fields")}</Tabs.Tab>
        <Tabs.Tab value="app">{t("For your app")}</Tabs.Tab>
        <Status answer={answer} />
      </Tabs.List>
      <Tabs.Panel value="records" pt="md">
        {!answer ? <Text size="sm" c="dimmed">{t("Press Send to see the answer.")}</Text> : err ? <Alert color="red" icon={<IconAlertCircle />}>{err}</Alert> : records}
      </Tabs.Panel>
      <Tabs.Panel value="json" pt="md">
        {answer ? <CodeBlock code={answer.body} /> : <Text size="sm" c="dimmed">{t("Press Send to see the answer.")}</Text>}
      </Tabs.Panel>
      <Tabs.Panel value="fields" pt="md">{fields}</Tabs.Panel>
      <Tabs.Panel value="app" pt="md"><Stack gap="sm">{app}</Stack></Tabs.Panel>
    </Tabs>
  );
}

// PerRow answers up to 100 rows straight away; nothing is kept.
function PerRow({ s, sample, opened }: { s: Solution; sample?: string[]; opened: boolean }) {
  const check = useMutation(SolutionService.method.checkSolution);
  const [body, setBody] = useState("");
  const [answer, setAnswer] = useState<Answer>();
  const [sending, setSending] = useState(false);
  // A request with one row: the list's own columns, filled from its
  // first row.
  useEffect(() => {
    if (!opened) return;
    setAnswer(undefined);
    check.mutate({ solutionId: s.id }, {
      onSuccess: (r) => {
        const cols = s.result?.columns ?? [];
        const fields = Object.fromEntries(r.columns.map((c, i) => [c, r.first[i] ?? sample?.[cols.indexOf(c)] ?? ""]));
        setBody(JSON.stringify({ rows: [fields] }, null, 2));
      },
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, s.id]);
  const path = `${v2(s.id)}/answers`;
  const url = `${location.origin}${path}`;
  let valid = true;
  try { JSON.parse(body); } catch { valid = false; }
  const send = async () => {
    setSending(true);
    setAnswer(await call(url, { method: "POST", headers: { "Content-Type": "application/json" }, body }));
    setSending(false);
  };
  const oneLine = body.replace(/\s*\n\s*/g, " ");
  const curl = `curl ${url} \\\n  -H 'Authorization: ${key}' \\\n  -H 'Content-Type: application/json' \\\n  -d '${oneLine}'`;
  const js = `const res = await fetch("${url}", {\n  method: "POST",\n  headers: { Authorization: "${key}", "Content-Type": "application/json" },\n  body: JSON.stringify(${body.replace(/\n/g, "\n  ")}),\n});\nconst { data, fields } = await res.json();`;
  const got = answer?.json as APIRows | undefined;
  return (
    <Stack gap="md">
      <When title={t("For a form or a screen in your app")}>{t("Send one row, or up to 100, and get every answer back in a moment. Nothing is kept, and each call runs your models again.")}</When>
      <Endpoint method="POST" path={path} />
      <Textarea label={t("Request")} description={t("Each row by the list's column names. Numbers can be sent as numbers.")} autosize minRows={4} maxRows={14} value={body} onChange={(e) => setBody(e.currentTarget.value)}
        error={valid || !body ? undefined : t("This isn't valid JSON yet.")} styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }}
        placeholder={check.isPending ? t("Reading the list's columns…") : undefined} />
      <Group justify="space-between">
        <Copy code={curl} />
        <Button leftSection={<IconSend size={16} />} loading={sending} disabled={!valid} onClick={send}>{t("Send")}</Button>
      </Group>
      <Answered answer={answer}
        records={<Records fields={got?.fields ?? []} rows={got?.data ?? []} />}
        fields={<SolutionAPIFields solutionId={s.id} />}
        app={<>
          <Text size="sm">{t("With curl:")}</Text>
          <CodeBlock code={curl} />
          <Text size="sm">{t("Or from JavaScript:")}</Text>
          <CodeBlock code={js} />
          <Text size="sm" c="dimmed">{t("Every key is camelCase, like the rest of mimir's APIs, and every value typed. fields names each key for people and marks the solution's answer with main, so an app can show it first. problem says why a row couldn't be answered, or is null.")}</Text>
        </>} />
    </Stack>
  );
}

// PerId reads one id's rows from the newest result, which is already
// made: fast and costs nothing.
function PerId({ s, hasKeys, sample }: { s: Solution; hasKeys: boolean; sample?: string[] }) {
  const cols = s.result?.columns ?? [];
  const keyCol = s.steps?.result?.key || cols.find((c) => /(^id$|[_ -]id$)/i.test(c.trim())) || "";
  const first = sample?.[cols.findIndex((c) => c.toLowerCase() === keyCol.toLowerCase())] ?? "";
  const [id, setId] = useState(first);
  const [answer, setAnswer] = useState<Answer>();
  const [sending, setSending] = useState(false);
  const path = `${v2(s.id)}/results/${encodeURIComponent(id || "{id}")}`;
  const url = `${location.origin}${path}`;
  const send = async () => {
    setSending(true);
    setAnswer(await call(url, { method: "GET" }));
    setSending(false);
  };
  const curl = `curl '${url}' \\\n  -H 'Authorization: ${key}'`;
  const js = `const res = await fetch("${url}", {\n  headers: { Authorization: "${key}" },\n});\nconst { data, fields, meta } = await res.json();`;
  const got = answer?.json as APIRows | undefined;
  return (
    <Stack gap="md">
      <When title={t("For a screen about one customer, machine or order")}>{t("Get one id's rows from the newest result in a moment. Nothing runs again, so it costs nothing, and it is as fresh as the last run.")}</When>
      {!hasKeys ? (
        <Alert color="orange" icon={<IconAlertCircle />}>
          {t("Run the solution once, then look its rows up by id here.")}
        </Alert>
      ) : (
        <>
          <Endpoint method="GET" path={path} />
          <Group gap="xs" align="flex-end" wrap="nowrap">
            <TextInput label={t("{column} to look up", { column: keyCol || t("Id") })} value={id} onChange={(e) => setId(e.currentTarget.value)} className="flex-1" />
            <Button leftSection={<IconSend size={16} />} loading={sending} disabled={!id.trim()} onClick={send}>{t("Send")}</Button>
          </Group>
          <Answered answer={answer}
            records={<Records fields={got?.fields ?? []} rows={got?.data ?? []} />}
            fields={<SolutionAPIFields solutionId={s.id} />}
            app={<>
              <Group justify="space-between"><Text size="sm">{t("With curl:")}</Text><Copy code={curl} /></Group>
              <CodeBlock code={curl} />
              <Text size="sm">{t("Or from JavaScript:")}</Text>
              <CodeBlock code={js} />
              <Text size="sm" c="dimmed">{t("An id that isn't in the newest result answers 404, with the reason under error.message.")}</Text>
            </>} />
        </>
      )}
    </Stack>
  );
}

type RunJSON = { id?: string; status?: string; rows?: string; done?: string; failed?: string; results?: string; error?: string };

const runWord = (status?: string) => {
  switch (status) {
    case "JOB_STATUS_QUEUED": return t("Waiting to run");
    case "JOB_STATUS_RUNNING": return t("Running");
    case "JOB_STATUS_SUCCEEDED": return t("Done");
    case "JOB_STATUS_FAILED": return t("Failed");
    case "JOB_STATUS_CANCELLED": return t("Stopped");
  }
  return status ?? "";
};

// WholeList sends a file to run on and follows the run until its result
// is ready, as an app does for a big list.
function WholeList({ s }: { s: Solution }) {
  const [file, setFile] = useState<CsvFile>();
  const [answer, setAnswer] = useState<Answer>();
  const [run, setRun] = useState<RunJSON>();
  const [sending, setSending] = useState(false);
  const timer = useRef<number>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const runsPath = `/api/solutions/${s.id}/runs`;
  const runPath = (id: string) => `${runsPath}/${id}`;
  const follow = async (id: string) => {
    const a = await call(runPath(id), { method: "GET" });
    const r = a.json as RunJSON | undefined;
    if (r) setRun(r);
    if (r && (r.status === "JOB_STATUS_QUEUED" || r.status === "JOB_STATUS_RUNNING")) timer.current = window.setTimeout(() => void follow(id), 1500);
  };
  const send = async () => {
    if (!file) return;
    setSending(true); setRun(undefined);
    const form = new FormData();
    form.append("file", new Blob([file.csv.slice()]), file.name);
    const a = await call(runsPath, { method: "POST", body: form });
    setAnswer(a);
    setSending(false);
    const r = a.json as RunJSON | undefined;
    if (a.status === 202 && r?.id) { setRun(r); void follow(r.id); }
  };
  const origin = location.origin;
  const runId = run?.id ?? "{run}";
  const curl = `# 1. Send the list: a .csv or .xlsx file\ncurl ${origin}${runsPath} \\\n  -H 'Authorization: ${key}' \\\n  -F file=@customers.csv\n\n# 2. See how far it is\ncurl ${origin}${runPath(runId)} \\\n  -H 'Authorization: ${key}'\n\n# 3. Get the result once status is JOB_STATUS_SUCCEEDED\ncurl -o result.xlsx '${origin}${runPath(runId)}/results?format=xlsx' \\\n  -H 'Authorization: ${key}'\n\n# Or as standard JSON: data, fields and meta\ncurl '${origin}${v2(s.id)}/runs/${runId}/results' \\\n  -H 'Authorization: ${key}'`;
  const done = run?.status === "JOB_STATUS_SUCCEEDED";
  const rows = Number(run?.rows ?? 0), answered = Number(run?.done ?? 0);
  const err = errorOf(answer);
  return (
    <Stack gap="md">
      <When title={t("For a big list, every night or on demand")}>{t("Send a whole file, and the answers come back as a file when it's done. Your app can check how far it is, or get a webhook when it finishes.")}</When>
      <Endpoint method="POST" path={runsPath} />
      <CsvDrop file={file} onFile={setFile} sheets hint={t("A .csv or .xlsx file with the list's columns.")} />
      <Group justify="space-between">
        <Copy code={curl} />
        <Button leftSection={<IconSend size={16} />} loading={sending} disabled={!file} onClick={send}>{t("Send")}</Button>
      </Group>
      {err && <Alert color="red" icon={<IconAlertCircle />}>{err}</Alert>}
      {run && (
        <Card withBorder padding="md">
          <Group justify="space-between" mb={6}>
            <Group gap="xs"><ThemeIcon variant="light" size={28} radius="md"><IconFileSpreadsheet size={16} /></ThemeIcon><Text size="sm" fw={650}>{t("Run {id}", { id: run.id?.slice(0, 8) ?? "" })}</Text></Group>
            <Badge variant="light" color={done ? "teal" : run.status === "JOB_STATUS_FAILED" ? "red" : "violet"}>{runWord(run.status)}</Badge>
          </Group>
          {!done && rows > 0 && <Progress value={(answered / rows) * 100} animated aria-label={t("How far it is")} />}
          {run.error && <Text size="sm" c="red">{run.error}</Text>}
          {done && (
            <Group gap="xs" mt={4}>
              <Text size="sm">{t("{n} rows answered. Download the result:", { n: answered.toLocaleString() })}</Text>
              {(["xlsx", "csv", "pdf"] as const).map((f) => <Anchor key={f} size="sm" href={`${runPath(run.id!)}/results?format=${f}`} download>{f.toUpperCase()}</Anchor>)}
              <Anchor size="sm" href={`${v2(s.id)}/runs/${run.id}/results`} download={`${run.id}.json`}>JSON</Anchor>
            </Group>
          )}
        </Card>
      )}
      <Text size="sm">{t("The three calls an app makes:")}</Text>
      <CodeBlock code={curl} />
      <Text size="sm" c="dimmed">
        {t("Rather than checking, add a webhook for solution.finished and solution.failed. It tells your app the run's id and where to download the result.")}{" "}
        <AnchorLink size="sm" to="/apps" search={{ tab: "webhooks" }}>{t("Add a webhook")}</AnchorLink>
      </Text>
    </Stack>
  );
}
