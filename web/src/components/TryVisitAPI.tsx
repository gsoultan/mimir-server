import { Alert, Badge, Button, CopyButton, Drawer, Group, SegmentedControl, Select, Stack, Table, Tabs, Text, Textarea } from "@mantine/core";
import { IconAlertCircle, IconCopy, IconDownload, IconSend } from "@tabler/icons-react";
import { useDebouncedValue } from "@mantine/hooks";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";

import { planSalespeople } from "../api/queries";
import { CodeBlock } from "./CodeBlock";
import { AnchorLink } from "./links";
import { clock, visitsURL } from "../lib/visits";
import { percent } from "../lib/format";
import { reasonText, type ReasonPartLike } from "../lib/reasons";
import { lang, locale, t } from "../i18n";

// The calls the panel can try, each one POST to the visit service.
type Call = "plan" | "people" | "one";
const methods: Record<Call, string> = { plan: "GetVisitPlan", people: "ListPlanSalespeople", one: "GetSalespersonPlan" };

// Shapes of the JSON answers the records tab reads. Connect's JSON leaves
// out empty fields, so every field may be missing.
type JCustomer = { id?: string; name?: string; latitude?: number; longitude?: number; chance?: number; mustVisit?: boolean; orderValue?: number; expectedSales?: number; reason?: string; reasonParts?: ReasonPartLike[]; suggestProducts?: string[]; suggestPromos?: string[]; offerParts?: ReasonPartLike[] };
type JVisit = { customer?: JCustomer; arriveMinute?: number; leaveMinute?: number; kmFromPrevious?: number };
type JDay = { day?: number; date?: string; visits?: JVisit[] };
type JPerson = { id?: string; name?: string; area?: string; customers?: number; visits?: number; km?: number; covered?: number; problem?: string };
type Answer = { status: number; ms: number; body: string; json?: unknown };

function requestFor(call: Call, planId: string, who: string, newest: boolean): string {
  // language words each reason in the app's language; English is the default.
  const said = lang === "en" ? {} : { language: lang };
  const body = call === "plan" ? { id: planId }
    : call === "people" ? { planId, pageSize: 20 }
    : newest ? { salespersonId: who, ...said } : { planId, salespersonId: who, ...said };
  return JSON.stringify(body, null, 2);
}

// TryVisitAPI is a drawer that makes the visit calls an app would make, as
// the signed-in person, and shows what comes back: as records, as JSON, and
// as the curl an app would send with its own key.
export function TryVisitAPI({ planId, opened, onClose, salesperson }: { planId: string; opened: boolean; onClose: () => void; salesperson?: string }) {
  const [call, setCall] = useState<Call>(salesperson ? "one" : "plan");
  const [who, setWho] = useState(salesperson ?? "");
  const [newest, setNewest] = useState(false);
  const [body, setBody] = useState(() => requestFor(salesperson ? "one" : "plan", planId, salesperson ?? "", false));
  const [answer, setAnswer] = useState<Answer>();
  const [sending, setSending] = useState(false);
  const [tab, setTab] = useState<string | null>("records");

  // Opening from a salesperson's row starts on their call.
  useEffect(() => {
    if (!opened) return;
    const c: Call = salesperson ? "one" : "plan";
    setCall(c); setWho(salesperson ?? ""); setNewest(false); setAnswer(undefined);
    setBody(requestFor(c, planId, salesperson ?? "", false));
  }, [opened, salesperson, planId]);

  // The first 200 are listed; typing searches the rest on the server, but
  // the picked salesperson's own label in the box is not a search.
  const [search, setSearch] = useState("");
  const [typed] = useDebouncedValue(search, 250);
  const seen = useRef(new Set<string>());
  const people = useQuery({
    ...planSalespeople({ planId, area: "", search: seen.current.has(typed) ? "" : typed.trim(), needLook: false, order: "name", pageSize: 200, offset: 0 }),
    enabled: opened && call === "one",
    placeholderData: keepPreviousData,
  });
  const options = (people.data?.salespeople ?? []).map((sp) => ({ value: sp.id, label: sp.name ? `${sp.name} · ${sp.id}` : sp.id }));
  options.forEach((o) => seen.current.add(o.label));
  if (who && !options.some((o) => o.value === who)) options.unshift({ value: who, label: who });

  const pick = (c: Call, w = who, n = newest) => { setCall(c); setWho(w); setNewest(n); setBody(requestFor(c, planId, w, n)); setAnswer(undefined); };
  const url = `${location.origin}/mimir.v1.VisitService/${methods[call]}`;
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
      setTab(res.ok && call !== "plan" ? "records" : "json");
    } catch {
      setAnswer({ status: 0, ms: Math.round(performance.now() - start), body: t("Can't reach the server. Check that mimir-server is running.") });
      setTab("json");
    } finally {
      setSending(false);
    }
  };

  const oneLine = body.replace(/\s*\n\s*/g, " ");
  const curl = `curl ${url} \\\n  -H 'Authorization: Bearer mimir_...' \\\n  -H 'Content-Type: application/json' \\\n  -d '${oneLine}'`;
  const csvPath = visitsURL(planId, call === "one" && who ? who : undefined);
  const csvCurl = `curl -o visits.csv '${location.origin}${csvPath}' \\\n  -H 'Authorization: Bearer mimir_...'`;
  const err = answer && answer.status !== 200 ? (answer.json as { message?: string } | undefined)?.message : undefined;

  return (
    <Drawer opened={opened} onClose={onClose} position="right" size="xl" title={<Text fw={650}>{t("Try the API")}</Text>}>
      <Stack gap="md">
        <Text size="sm" c="dimmed">{t("These are the calls your apps make. Here they run as you, so you can see what comes back before you write any code.")}</Text>
        <SegmentedControl fullWidth value={call} onChange={(v) => pick(v as Call)} data={[
          { value: "plan", label: t("This plan") },
          { value: "people", label: t("Salespeople") },
          { value: "one", label: t("One salesperson") },
        ]} />
        {call === "one" && (
          <Group grow align="end">
            <Select label={t("Salesperson")} placeholder={t("Find a salesperson by name or id")} searchable data={options} value={who || null}
              searchValue={search} onSearchChange={setSearch}
              onChange={(v) => pick("one", v ?? "")} nothingFoundMessage={t("No salespeople match.")} />
            <Select label={t("Which plan")} allowDeselect={false} value={newest ? "newest" : "this"} onChange={(v) => pick("one", who, v === "newest")}
              data={[{ value: "this", label: t("This plan") }, { value: "newest", label: t("Their newest plan") }]} />
          </Group>
        )}
        <Group gap="xs">
          <Badge variant="light" color="violet">POST</Badge>
          <Text size="sm" ff="monospace" className="min-w-0 break-all">/mimir.v1.VisitService/{methods[call]}</Text>
        </Group>
        <Textarea label={t("Request")} autosize minRows={3} maxRows={10} ff="monospace" value={body} onChange={(e) => setBody(e.currentTarget.value)}
          error={valid ? undefined : t("This isn't valid JSON yet.")} styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }} />
        <Group justify="space-between">
          <Group gap="xs">
            {call === "one" && who && <Button variant="default" component="a" href={csvPath} download leftSection={<IconDownload size={16} />}>{t("Download CSV")}</Button>}
            <CopyButton value={curl}>
              {({ copied, copy }) => <Button variant="subtle" leftSection={<IconCopy size={16} />} onClick={copy}>{copied ? t("Copied") : t("Copy as curl")}</Button>}
            </CopyButton>
          </Group>
          <Button leftSection={<IconSend size={16} />} loading={sending} disabled={!valid || (call === "one" && !who)} onClick={send}>{t("Send")}</Button>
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
            {!answer ? <Text size="sm" c="dimmed">{t("Press Send to see the records.")}</Text>
              : err ? <Alert color="red" icon={<IconAlertCircle />}>{err}</Alert>
              : call === "one" ? <Visits json={answer.json} />
              : call === "people" ? <People json={answer.json} />
              : <Text size="sm" c="dimmed">{t("This call returns the plan's totals. See them in the JSON tab.")}</Text>}
          </Tabs.Panel>
          <Tabs.Panel value="json" pt="md">
            {answer ? <CodeBlock code={answer.body} /> : <Text size="sm" c="dimmed">{t("Press Send to see the answer.")}</Text>}
          </Tabs.Panel>
          <Tabs.Panel value="app" pt="md">
            <Stack gap="sm">
              <Text size="sm">{t("Your app sends the same request with an API key in place of your sign-in:")}</Text>
              <CodeBlock code={curl} />
              <Text size="sm">{call === "one" && who ? t("The same visits as a CSV file:") : t("Every visit in the plan as a CSV file. Add ?salesperson_id= for one salesperson:")}</Text>
              <CodeBlock code={csvCurl} />
              <Alert color="gray" variant="light">
                {t("The key needs to be able to see models (Viewer or above).")}{" "}
                <AnchorLink to="/apps" search={{ tab: "keys" }}>{t("Make an API key")}</AnchorLink>
              </Alert>
            </Stack>
          </Tabs.Panel>
        </Tabs>
      </Stack>
    </Drawer>
  );
}

// Visits shows one salesperson's answer as a row per visit.
function Visits({ json }: { json: unknown }) {
  const days = ((json as { salesperson?: { days?: JDay[] } })?.salesperson?.days ?? []).filter((d) => (d.visits ?? []).length > 0);
  if (days.length === 0) return <Text size="sm" c="dimmed">{t("No visits for this salesperson in this plan.")}</Text>;
  const valued = days.some((d) => d.visits!.some((v) => (v.customer?.orderValue ?? 0) > 0));
  const reasoned = days.some((d) => d.visits!.some((v) => !!v.customer?.reason));
  const n = days.reduce((s, d) => s + d.visits!.length, 0);
  return (
    <Stack gap="xs">
      <Text size="sm" c="dimmed">{n === 1 ? t("1 visit") : t("{n} visits", { n })}</Text>
      <Table.ScrollContainer minWidth={640}>
        <Table fz="sm" striped>
          <Table.Thead>
            <Table.Tr>
              <Table.Th>{t("Day")}</Table.Th><Table.Th ta="right">#</Table.Th><Table.Th>{t("Time")}</Table.Th><Table.Th>{t("Customer")}</Table.Th>
              <Table.Th>{t("Location")}</Table.Th><Table.Th ta="right">{t("Km")}</Table.Th><Table.Th ta="right">{t("Chance")}</Table.Th>
              {valued && <Table.Th ta="right">{reasoned ? t("Likely amount") : t("Order value")}</Table.Th>}
              {reasoned && <Table.Th>{t("Why")}</Table.Th>}
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {days.flatMap((d) => d.visits!.map((v, i) => {
              const c = v.customer ?? {};
              return (
                <Table.Tr key={`${d.date}-${i}`}>
                  <Table.Td>{i === 0 && d.date ? new Date(d.date + "T00:00:00").toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short" }) : ""}</Table.Td>
                  <Table.Td ta="right">{i + 1}</Table.Td>
                  <Table.Td className="whitespace-nowrap">{clock(v.arriveMinute ?? 0)}–{clock(v.leaveMinute ?? 0)}</Table.Td>
                  <Table.Td>
                    <Text size="sm" fw={600}>{c.name || c.id}</Text>
                    {c.name && <Text size="xs" c="dimmed">{c.id}</Text>}
                    {c.mustVisit && <Badge size="xs" color="orange" variant="light" mt={2} styles={{ label: { overflow: "visible" } }}>{t("Must visit")}</Badge>}
                  </Table.Td>
                  <Table.Td><Text size="xs" ff="monospace">{(c.latitude ?? 0).toFixed(4)}, {(c.longitude ?? 0).toFixed(4)}</Text></Table.Td>
                  <Table.Td ta="right">{(v.kmFromPrevious ?? 0).toFixed(1)}</Table.Td>
                  <Table.Td ta="right">{percent(c.chance ?? 0)}</Table.Td>
                  {valued && <Table.Td ta="right">{(c.orderValue ?? 0).toLocaleString()}</Table.Td>}
                  {reasoned && (
                    <Table.Td miw={220}>
                      <Text size="xs">{reasonText(c.reasonParts, c.reason)}</Text>
                      {c.suggestProducts?.length ? <Text size="xs" c="teal">{t("Offer too: {products}", { products: c.suggestProducts.join(", ") })}</Text> : null}
                      {c.suggestPromos?.length ? <Text size="xs" c="yellow.8">{t("Promo to offer: {promos}", { promos: c.suggestPromos.join(", ") })}</Text> : null}
                      {c.offerParts?.length ? <Text size="xs" c="dimmed">{reasonText(c.offerParts)}</Text> : null}
                    </Table.Td>
                  )}
                </Table.Tr>
              );
            }))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Stack>
  );
}

// People shows a page of the plan's salespeople.
function People({ json }: { json: unknown }) {
  const answer = json as { salespeople?: JPerson[]; total?: number | string } | undefined;
  const rows = answer?.salespeople ?? [];
  if (rows.length === 0) return <Text size="sm" c="dimmed">{t("No salespeople match.")}</Text>;
  return (
    <Stack gap="xs">
      <Text size="sm" c="dimmed">{t("{shown} of {total} salespeople. Use offset to get the next page.", { shown: rows.length, total: Number(answer?.total ?? rows.length).toLocaleString() })}</Text>
      <Table.ScrollContainer minWidth={520}>
        <Table fz="sm" striped>
          <Table.Thead>
            <Table.Tr><Table.Th>{t("Salesperson")}</Table.Th><Table.Th>{t("Area")}</Table.Th><Table.Th ta="right">{t("Customers")}</Table.Th><Table.Th ta="right">{t("Visits")}</Table.Th><Table.Th ta="right">{t("Km")}</Table.Th><Table.Th ta="right">{t("Covered")}</Table.Th></Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {rows.map((sp) => (
              <Table.Tr key={sp.id}>
                <Table.Td><Text size="sm" fw={600}>{sp.name || sp.id}</Text>{sp.name && <Text size="xs" c="dimmed">{sp.id}</Text>}</Table.Td>
                <Table.Td>{sp.area}</Table.Td>
                <Table.Td ta="right">{(sp.customers ?? 0).toLocaleString()}</Table.Td>
                <Table.Td ta="right">{(sp.visits ?? 0).toLocaleString()}</Table.Td>
                <Table.Td ta="right">{Math.round(sp.km ?? 0).toLocaleString()}</Table.Td>
                <Table.Td ta="right">{(sp.customers ?? 0) > 0 ? percent(sp.covered ?? 0) : ""}</Table.Td>
              </Table.Tr>
            ))}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
    </Stack>
  );
}
