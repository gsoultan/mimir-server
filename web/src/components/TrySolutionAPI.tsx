import { Alert, Badge, Button, CopyButton, Drawer, Group, Stack, Table, Tabs, Text, Textarea } from "@mantine/core";
import { IconAlertCircle, IconCopy, IconSend } from "@tabler/icons-react";
import { useEffect, useState } from "react";

import type { Solution } from "../api/gen/mimir/v1/solution_pb";
import { isAdded } from "../lib/builtSteps";
import { t } from "../i18n";
import { CodeBlock } from "./CodeBlock";
import { AnchorLink } from "./links";

type Answer = { status: number; ms: number; body: string; json?: unknown };
type JAnswers = { columns?: string[]; answers?: { values?: Record<string, string>; problem?: string }[] };

// requestFor is an AnswerSolution request with one row: the first result
// row's own columns, or the list's column names with empty values.
function requestFor(s: Solution, sample?: string[]): string {
  const fields: Record<string, string> = {};
  s.columns.forEach((c, i) => { if (!isAdded(s.steps, c)) fields[c] = sample?.[i] ?? ""; });
  return JSON.stringify({ id: s.id, rows: [{ fields }] }, null, 2);
}

// TrySolutionAPI is a drawer that sends rows to a solution as an app
// would, as the signed-in person, and shows the answers: as records, as
// JSON, and as the curl and JavaScript an app would send with its own key.
export function TrySolutionAPI({ solution: s, sample, opened, onClose }: { solution: Solution; sample?: string[]; opened: boolean; onClose: () => void }) {
  const [body, setBody] = useState(() => requestFor(s, sample));
  const [answer, setAnswer] = useState<Answer>();
  const [sending, setSending] = useState(false);
  const [tab, setTab] = useState<string | null>("records");
  useEffect(() => {
    if (opened) { setBody(requestFor(s, sample)); setAnswer(undefined); }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opened, s.id]);

  const path = "/mimir.v1.SolutionService/AnswerSolution";
  const url = `${location.origin}${path}`;
  let valid = true;
  try { JSON.parse(body); } catch { valid = false; }

  const send = async () => {
    setSending(true);
    const start = performance.now();
    try {
      const res = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, body, credentials: "same-origin" });
      const text = await res.text();
      let json: unknown;
      try { json = JSON.parse(text); } catch { json = undefined; }
      setAnswer({ status: res.status, ms: Math.round(performance.now() - start), body: json ? JSON.stringify(json, null, 2) : text, json });
      setTab(res.ok ? "records" : "json");
    } catch {
      setAnswer({ status: 0, ms: Math.round(performance.now() - start), body: t("Can't reach the server. Check that mimir-server is running.") });
      setTab("json");
    } finally {
      setSending(false);
    }
  };

  const oneLine = body.replace(/\s*\n\s*/g, " ");
  const curl = `curl ${url} \\\n  -H 'Authorization: Bearer mimir_...' \\\n  -H 'Content-Type: application/json' \\\n  -d '${oneLine}'`;
  const js = `const res = await fetch("${url}", {\n  method: "POST",\n  headers: { Authorization: "Bearer mimir_...", "Content-Type": "application/json" },\n  body: JSON.stringify(${body.replace(/\n/g, "\n  ")}),\n});\nconst { columns, answers } = await res.json();`;
  const csvCurl = `curl -o results.csv '${location.origin}/api/solutions/${s.id}/results' \\\n  -H 'Authorization: Bearer mimir_...'`;
  const err = answer && answer.status !== 200 ? (answer.json as { message?: string } | undefined)?.message : undefined;
  const got = answer?.json as JAnswers | undefined;

  return (
    <Drawer opened={opened} onClose={onClose} position="right" size="xl" title={<Text fw={650}>{t("Try the API")}</Text>}>
      <Stack gap="md">
        <Text size="sm" c="dimmed">{t("Apps send rows and get every answer back, as here. Here it runs as you, so you can see what comes back before you write any code. Nothing is kept.")}</Text>
        <Group gap="xs">
          <Badge variant="light" color="violet">POST</Badge>
          <Text size="sm" ff="monospace" className="min-w-0 break-all">{path}</Text>
        </Group>
        <Textarea label={t("Request")} description={t("Up to 100 rows at once, each by column name.")} autosize minRows={4} maxRows={14} value={body} onChange={(e) => setBody(e.currentTarget.value)}
          error={valid ? undefined : t("This isn't valid JSON yet.")} styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }} />
        <Group justify="space-between">
          <CopyButton value={curl}>
            {({ copied, copy }) => <Button variant="subtle" leftSection={<IconCopy size={16} />} onClick={copy}>{copied ? t("Copied") : t("Copy as curl")}</Button>}
          </CopyButton>
          <Button leftSection={<IconSend size={16} />} loading={sending} disabled={!valid} onClick={send}>{t("Send")}</Button>
        </Group>
        <Tabs value={tab} onChange={setTab}>
          <Tabs.List>
            <Tabs.Tab value="records">{t("Records")}</Tabs.Tab>
            <Tabs.Tab value="json">JSON</Tabs.Tab>
            <Tabs.Tab value="app">{t("For your app")}</Tabs.Tab>
            {answer && (
              <Group gap={6} ml="auto" pr={4}>
                <Badge color={answer.status === 200 ? "teal" : "red"} variant="light">{answer.status || t("No answer")}</Badge>
                <Text size="xs" c="dimmed">{t("{ms} ms", { ms: answer.ms })}</Text>
              </Group>
            )}
          </Tabs.List>
          <Tabs.Panel value="records" pt="md">
            {!answer ? <Text size="sm" c="dimmed">{t("Press Send to see the answers.")}</Text>
              : err ? <Alert color="red" icon={<IconAlertCircle />}>{err}</Alert>
              : (
                <Table.ScrollContainer minWidth={420}>
                  <Table fz="sm" striped>
                    <Table.Thead><Table.Tr><Table.Th>#</Table.Th>{(got?.columns ?? []).map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
                    <Table.Tbody>
                      {(got?.answers ?? []).map((a, i) => (
                        <Table.Tr key={i}>
                          <Table.Td>{i + 1}</Table.Td>
                          {(got?.columns ?? []).map((c) => <Table.Td key={c} className={c === "problem" ? "text-[var(--mantine-color-red-7)]" : "font-semibold"}>{c === "problem" ? a.problem : a.values?.[c]}</Table.Td>)}
                        </Table.Tr>
                      ))}
                    </Table.Tbody>
                  </Table>
                </Table.ScrollContainer>
              )}
          </Tabs.Panel>
          <Tabs.Panel value="json" pt="md">
            {answer ? <CodeBlock code={answer.body} /> : <Text size="sm" c="dimmed">{t("Press Send to see the answer.")}</Text>}
          </Tabs.Panel>
          <Tabs.Panel value="app" pt="md">
            <Stack gap="sm">
              <Text size="sm">{t("Your app sends the same request with an API key in place of your sign-in:")}</Text>
              <CodeBlock code={curl} />
              <Text size="sm">{t("Or from JavaScript:")}</Text>
              <CodeBlock code={js} />
              <Text size="sm">{t("The last run's results for every row, as a CSV file:")}</Text>
              <CodeBlock code={csvCurl} />
              <Alert color="gray" variant="light">
                {t("The key needs to be able to ask models.")}{" "}
                <AnchorLink to="/apps" search={{ tab: "keys" }}>{t("Make an API key")}</AnchorLink>
              </Alert>
            </Stack>
          </Tabs.Panel>
        </Tabs>
      </Stack>
    </Drawer>
  );
}
