import { useMutation } from "@connectrpc/connect-query";
import { ActionIcon, Alert, Badge, Button, Group, List, Progress, Select, SimpleGrid, Stack, Switch, Table, Text, TextInput, Title, Tooltip } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconAlertTriangle, IconPin, IconPinFilled, IconRoute, IconSchool, IconSparkles, IconTrash, IconUpload } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import { SolutionService, type TrySolutionResponse } from "../../../../api/gen/mimir/v1/solution_pb";
import { VisitService, type VisitForecast } from "../../../../api/gen/mimir/v1/visit_pb";
import { allVisitQueries, getVisitForecast, whoAmI } from "../../../../api/queries";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { andList, DaysOffPreview } from "../../../../components/DaysOff";
import { ForecastProof } from "../../../../components/ForecastProof";
import { ForecastQueries } from "../../../../components/ForecastQueries";
import { ListsBehind, ListsHelped } from "../../../../components/HistoryLists";
import { HowItWorks } from "../../../../components/HowItWorks";
import { AnchorLink, ButtonLink } from "../../../../components/links";
import { Acts, Pane, Pills } from "../../../../components/kit";
import { Page } from "../../../../components/Page";
import { UsedBy } from "../../../../components/UsedBy";
import { StatTile, StatusPill } from "../../../../components/ui";
import { ago, percent } from "../../../../lib/format";
import { forecastState, forecastTeaching, forecastTone, fromOrders } from "../../../../lib/forecasts";
import { columnWords, fromHistory, joined, questionWords, whoOf } from "../../../../lib/history";
import { forecastKey, useUsedBy } from "../../../../lib/usedby";
import { usePins } from "../../../../lib/solutions";
import { historyChoices } from "../../../../lib/visits";
import { locale, t } from "../../../../i18n";

// ?view= is the part of the page shown: what it found, how well it works,
// where and when it learns, and what uses it.
const views = ["found", "check", "source", "used"] as const;
type View = (typeof views)[number];

export const Route = createFileRoute("/_app/visits/forecasts/$id")({
  validateSearch: z.object({ view: z.enum(views).optional() }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(getVisitForecast(params.id)),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/visits">{t("Back to visit plans")}</Link>
    </Alert>
  ),
  component: ForecastPage,
});

const week = 7n * 24n * 3600n;
const days = (n: number) => (n === 1 ? t("1 day") : t("{n} days", { n }));

function ForecastPage() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const usedBy = useUsedBy();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canChange = me.permissions.includes("models.write");
  const { data } = useSuspenseQuery({ ...getVisitForecast(id), refetchInterval: (q) => (q.state.data?.forecast && forecastTeaching(q.state.data.forecast) ? 2000 : false) });
  const f = data.forecast!;
  const found = f.findings!;
  const refresh = () => queryClient.invalidateQueries({ queryKey: allVisitQueries });
  const teach = useMutation(VisitService.method.teachVisitForecast, { onSuccess: refresh });
  const repeat = useMutation(VisitService.method.setVisitForecastRepeat, { onSuccess: refresh });
  const history = useMutation(VisitService.method.setVisitForecastHistory, { onSuccess: refresh });
  const remove = useMutation(VisitService.method.deleteVisitForecast, {
    onSuccess: async () => {
      await navigate({ to: one ? "/models" : "/solutions" });
      queryClient.removeQueries({ queryKey: getVisitForecast(id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: f.name }) });
    },
  });
  const pins = usePins();
  const pinned = pins.pinned("forecast", f.id);
  const busy = forecastTeaching(f);
  const error = teach.error ?? repeat.error ?? history.error ?? remove.error;
  const fromDB = f.source === "database";
  // A model taught from orders is a model, not an order forecast: no
  // pin, plan or proof, and it lives under Models.
  const one = fromOrders(f);
  // A model from a history is taught from any raw records, as its spec says.
  const general = fromHistory(f);
  const goTo = Route.useNavigate();
  const checks = (general && f.ready && canChange) || (f.ready && !one);
  const shown = views.filter((v) => v !== "check" || checks);
  const asked = Route.useSearch().view ?? "found";
  const view: View = shown.includes(asked) ? asked : "found";
  const viewNames: Record<View, string> = { found: t("What it found"), check: t("How well it works"), source: t("Where and when it learns"), used: t("What uses it") };
  const teachButton = canChange && (
    <Button variant={f.ready ? "default" : "filled"} leftSection={<IconSchool size={18} />} disabled={busy || !!found.problem} loading={teach.isPending}
      onClick={() => teach.mutate({ id })}>{f.teaches > 0 ? t("Teach again") : t("Teach it")}</Button>
  );
  const main = canChange && f.ready
    ? (one ? <ButtonLink to="/solutions/build" leftSection={<IconSparkles size={18} />}>{t("Use it in a solution")}</ButtonLink>
      : <ButtonLink to="/visits/new" search={{ forecast: f.id }} leftSection={<IconRoute size={18} />}>{t("Plan visits with it")}</ButtonLink>)
    : teachButton;

  return (
    <Page
      title={f.name}
      crumbs={one ? [{ label: t("Models"), to: "/models" }, { label: f.name }] : [{ label: t("Solutions"), to: "/solutions" }, { label: f.name }]}
      badge={<StatusPill tone={forecastTone(f)}>{f.ready && !busy ? t("Ready") : busy ? t("Learning") : t("Not taught")}</StatusPill>}
      intro={<>{general ? t("A model taught from a history in {source}", { source: fromDB ? f.sourceDetail : t("uploaded files") }) : one ? t("A model taught from orders in {source}", { source: fromDB ? f.sourceDetail : t("uploaded files") }) : t("Order forecast from {source}", { source: fromDB ? f.sourceDetail : t("uploaded files") })}{found.from ? (general ? t(" · rows from {from} to {to}", { from: found.from, to: found.to }) : t(" · orders from {from} to {to}", { from: found.from, to: found.to })) : ""}</>}
      actions={main || undefined}
    >
      <Acts>
        {!one && <>
          <Tooltip label={pinned ? t("Unpin from the menu") : t("Pin to the menu")}>
            <ActionIcon size={36} variant={pinned ? "light" : "default"} aria-pressed={pinned} loading={pins.busy}
              aria-label={pinned ? t("Unpin {name} from the menu", { name: f.name }) : t("Pin {name} to the menu", { name: f.name })}
              onClick={() => pins.toggle("forecast", f.id)}>{pinned ? <IconPinFilled size={18} /> : <IconPin size={18} />}</ActionIcon>
          </Tooltip>
          <HowItWorks kind="forecast" />
        </>}
        {f.ready && teachButton}
        {canChange && <Button variant="subtle" color="red" leftSection={<IconTrash size={16} />} loading={remove.isPending}
          onClick={() => window.confirm(one ? t("Delete {name}? Solutions that ask it will stop answering it until you pick another.", { name: f.name }) : t("Delete {name}? Plans ranked by it will stop until you pick another.", { name: f.name })) && remove.mutate({ id })}>{t("Delete")}</Button>}
      </Acts>
      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      <Pills label={t("Parts of this page")} value={view} onChange={(v) => void goTo({ search: (cur) => ({ ...cur, view: v === "found" ? undefined : v }), replace: true })}
        data={shown.map((v) => ({ value: v, label: viewNames[v] }))} />
      {view === "found" && <>
        {general && <ListsBehind forecast={f} />}
        {general ? <HistoryFound f={f} /> : <Found f={f} />}
        <Teaching f={f} busy={busy} />
      </>}
      {view === "check" && <>
        {general && f.ready && canChange && <TryIt f={f} />}
        {f.ready && !one && <ForecastProof key={f.chanceModelId} id={f.id} />}
        {general && f.ready && <ListsHelped modelId={f.chanceModelId || f.amountModelId} />}
      </>}
      {view === "source" && <ForecastQueries f={f} canWrite={canChange} />}
      {view === "source" && canChange && (
        <Pane title={t("How far back, and when")}>
          <Stack gap="lg">
            <Select label={t("Learn from")} data={historyChoices} value={String(f.historyMonths)} allowDeselect={false} disabled={history.isPending || busy} className="max-w-xs"
              description={general ? (f.teaches > 0 ? t("Older rows can mislead when things have changed. A change is used from the next teaching.") : t("Older rows can mislead when things have changed.")) : f.teaches > 0 ? t("Older orders can mislead when customers or prices have changed. A change is used from the next teaching.") : t("Older orders can mislead when customers or prices have changed.")}
              onChange={(v) => v !== null && history.mutate({ id, historyMonths: Number(v) })} />
            {fromDB && (
              <Switch label={t("Learn again every week from fresh rows")} checked={f.repeatSeconds > 0n} disabled={repeat.isPending}
                description={f.repeatSeconds > 0n && f.nextRunTime ? t("Next {when}. The models plans use change only once both new ones are made.", { when: ago(f.nextRunTime) }) : general ? t("So it learns from new rows and from those that change.") : t("So it keeps up with new orders and with customers who change.")}
                onChange={(e) => repeat.mutate({ id, repeatSeconds: e.currentTarget.checked ? week : 0n })} />
            )}
          </Stack>
        </Pane>
      )}
      {view === "source" && canChange && !general && (!fromDB || !f.promosQuery || !f.daysOffQuery) && <NewerOrders f={f} busy={busy} files={!fromDB} onDone={refresh} />}
      {view === "used" && <UsedBy uses={usedBy.get(forecastKey(f.id)) ?? []} />}
    </Page>
  );
}

// NewerOrders gives a forecast made from files newer ones, and can teach
// it again on them; its plans keep using it.
function NewerOrders({ f, busy, files, onDone }: { f: VisitForecast; busy: boolean; files: boolean; onDone: () => Promise<void> }) {
  const [orders, setOrders] = useState<CsvFile>();
  const [visits, setVisits] = useState<CsvFile>();
  const [promos, setPromos] = useState<CsvFile>();
  const [daysOff, setDaysOff] = useState<CsvFile>();
  const [teach, setTeach] = useState(true);
  // A forecast that reads promos or days off from its database changes
  // them there.
  const promoFile = files || !f.promosQuery, daysOffFile = files || !f.daysOffQuery;
  const renew = useMutation(VisitService.method.renewVisitForecast, {
    onSuccess: async () => {
      setOrders(undefined);
      setVisits(undefined);
      setPromos(undefined);
      setDaysOff(undefined);
      await onDone();
      notifications.show({ message: teach ? t("Read the newer files. It is learning from them now.") : t("Read the newer files. Teach it again to use them.") });
    },
  });
  return (
    <Pane title={files ? t("Newer orders") : promoFile && daysOffFile ? t("Promo list and days off") : promoFile ? t("Promo list") : t("Days off")}>
        <Text size="sm" c="dimmed">{files
          ? t("This forecast learned from files you uploaded. When you have newer ones, upload them here: it reads them, learns again, and its plans keep using it. To learn every week on its own, read the orders from a database instead.")
          : promoFile ? t("Upload a promo list to learn who joins promos and to offer the next one. Each new list replaces the last.")
            : t("Upload the days off: holidays for everyone, and salesperson_id for one person's leave. Each new list replaces the last.")}</Text>
        <SimpleGrid cols={{ base: 1, sm: (files ? 2 : 0) + (promoFile ? 1 : 0) + (daysOffFile ? 1 : 0) }} spacing="sm">
          {files && (
            <Stack gap={4}>
              <Text size="sm" fw={500}>{t("Orders")}</Text>
              <CsvDrop file={orders} onFile={setOrders} hint={t("customer_id, order_date, amount")} />
            </Stack>
          )}
          {files && (
            <Stack gap={4}>
              <Text size="sm" fw={500}>{t("Visits (optional; the old ones stay if left out)")}</Text>
              <CsvDrop file={visits} onFile={setVisits} hint={t("customer_id, visit_date, outcome")} />
            </Stack>
          )}
          {promoFile && (
            <Stack gap={4}>
              <Text size="sm" fw={500}>{f.promos ? t("Promos (optional; the old list stays if left out)") : t("Promos (optional)")}</Text>
              <CsvDrop file={promos} onFile={setPromos} hint={t("promo, start_date, end_date")} />
            </Stack>
          )}
          {daysOffFile && (
            <Stack gap={4}>
              <Text size="sm" fw={500}>{f.daysOff ? t("Days off (optional; the old list stays if left out)") : t("Days off (optional)")}</Text>
              <CsvDrop file={daysOff} onFile={setDaysOff} hint={t("date, end_date, salesperson_id, name")} />
            </Stack>
          )}
        </SimpleGrid>
        {daysOff && <DaysOffPreview csv={daysOff.csv} />}
        <Switch label={t("Teach it again on them")} checked={teach} onChange={(e) => setTeach(e.currentTarget.checked)} />
        {renew.error && <Alert color="red" icon={<IconAlertCircle />}>{message(renew.error)}</Alert>}
        <Group justify="flex-end">
          <Button leftSection={<IconUpload size={18} />} disabled={(!orders && !promos && !daysOff) || busy} loading={renew.isPending}
            onClick={() => renew.mutate({ id: f.id, ordersCsv: orders?.csv, visitsCsv: visits?.csv, promosCsv: promos?.csv, daysOffCsv: daysOff?.csv, teach })}>{files ? t("Upload newer files") : promoFile && daysOffFile ? t("Upload them") : promoFile ? t("Upload the promo list") : t("Upload the days off")}</Button>
        </Group>
    </Pane>
  );
}

// Found is what the orders and visits show.
function Found({ f }: { f: VisitForecast }) {
  const found = f.findings!;
  return (
    <Pane title={t("What we found")}>
        {found.problem && <Alert color="orange" icon={<IconAlertCircle />}>{found.problem}</Alert>}
        <SimpleGrid cols={{ base: 2, sm: 4 }} spacing={{ base: "xs", sm: "md" }}>
          <StatTile value={found.customers.toLocaleString()} label={t("customers")} hint={t("{orders} orders, {visits} visits", { orders: found.orders.toLocaleString(), visits: found.visits.toLocaleString() })} />
          <StatTile value={days(found.days)} label={t("of history")} hint={found.from ? `${found.from} – ${found.to}` : undefined} />
          <StatTile value={found.medianGapDays ? t("{n} days", { n: Math.round(found.medianGapDays) }) : "–"} label={t("between orders, usually")} />
          <StatTile value={found.visits > 0 ? days(found.orderDelayDays) : "–"} label={t("from a visit to its order")} hint={found.visits > 0 ? t("{pct} on the same day", { pct: percent(found.sameDay) }) : t("No visits given")} />
        </SimpleGrid>
        <SimpleGrid cols={{ base: 1, sm: 3 }} spacing={{ base: "xs", sm: "md" }}>
          <StatTile value={found.growing.toLocaleString()} label={t("customers ordering more")} hint={t("30% or more up on the 3 months before")} />
          <StatTile value={found.dropping.toLocaleString()} label={t("customers ordering less")} hint={t("30% or more down; visited sooner (×1.4)")} />
          <StatTile value={found.stopped.toLocaleString()} label={t("customers who stopped")} hint={t("Past twice their usual gap; visited sooner (×1.6)")} />
        </SimpleGrid>
        <List size="sm" c="dimmed" spacing={4}>
          {found.visits > 0 && <List.Item>{t("Orders often come in {n} after a visit, so the last {n} aren't used to learn from: their orders may not be in yet.", { n: days(found.orderDelayDays) })}</List.Item>}
          {found.visits > 0 && <List.Item>{t("{pct} of orders had a visit in the week before.", { pct: percent(found.visited) })}</List.Item>}
          {found.seasonal > 0 && <List.Item>{found.seasonal === 1 ? t("1 customer ordered more than usual in the coming four weeks a year ago; plans say so.") : t("{n} customers ordered more than usual in the coming four weeks a year ago; plans say so.", { n: found.seasonal.toLocaleString() })}</List.Item>}
          {found.products > 0
            ? <List.Item>{t("The orders name {n} products, so each visit suggests up to three that customers like them buy and they don't yet.", { n: found.products.toLocaleString() })}</List.Item>
            : <List.Item>{t("Add a product column to the orders, one row per product, and each visit will suggest products the customer doesn't buy yet.")}</List.Item>}
          {found.kinds > 0 && <List.Item>{t("The {column} column names {n} kinds of customer, so a plan can compare each customer with their own kind.", { column: found.kindColumn, n: found.kinds.toLocaleString() })}</List.Item>}
          {found.kindIgnored && <List.Item>{t("The {column} column has a different value for most customers, so it looks like names or ids, not kinds, and was left out.", { column: found.kindColumn })}</List.Item>}
          {found.promoList > 0 && <List.Item>{t("The promo list has {n} promos. The forecast learns who joins them, and plans offer the next one to customers who haven't joined.", { n: found.promoList.toLocaleString() })}</List.Item>}
          {found.promoList > 0 && found.promosSoon > 0 && <List.Item>{found.promosSoon === 1 ? t("1 promo runs in the coming 4 weeks.") : t("{n} promos run in the coming 4 weeks.", { n: found.promosSoon })}</List.Item>}
          {found.promoLift > 0 && <List.Item>{t("During promos, customers order about {x} times their usual amount.", { x: found.promoLift.toLocaleString() })}</List.Item>}
          {found.promoList === 0 && found.promoNames > 0 && <List.Item>{t("The orders name {n} promos. Add a promo list with start and end dates, and the forecast learns from them too.", { n: found.promoNames.toLocaleString() })}</List.Item>}
          {found.sampleSeen > 0n && <List.Item>{found.sampleFrom
            ? t("The queries gave {seen} rows, more than a forecast learns from at once, so it keeps the newest {kept}, from {from} on, for every customer.", { seen: found.sampleSeen.toLocaleString(), kept: found.sampleKept.toLocaleString(), from: found.sampleFrom })
            : t("The queries gave {seen} rows, more than a forecast learns from at once, so it keeps {kept} of them.", { seen: found.sampleSeen.toLocaleString(), kept: found.sampleKept.toLocaleString() })}
            {found.sampleCapped && <>{" "}{t("A query gave more rows than mimir reads, so it stopped reading early. Narrow the query to the months you need.")}</>}</List.Item>}
          {found.skipped > 0 && <List.Item>{t("{n} rows couldn't be read (no customer or no date) and were left out.", { n: found.skipped.toLocaleString() })}</List.Item>}
          {!f.daysOff && <List.Item>{t("Add days off, such as holidays and leave, and the forecast learns what the days around them do; plans leave them out.")}</List.Item>}
        </List>
        {f.daysOff && <DaysOffFound found={found} />}
    </Pane>
  );
}

// DaysOffFound is what the days-off list shows: how many days off the
// history has, how orders move around the biggest one, and what's coming.
function DaysOffFound({ found }: { found: NonNullable<VisitForecast["findings"]> }) {
  const soon = found.daysOffSoonDates.map((d) => new Date(d + "T00:00:00").toLocaleDateString(locale, { day: "numeric", month: "short" }));
  const pct = (x: number) => `${x >= 1 ? "+" : "−"}${Math.round(Math.abs(x - 1) * 100)}%`;
  return (
    <Stack gap="sm">
      <Title order={3}>{t("Days off")}</Title>
      <SimpleGrid cols={{ base: 1, sm: 3 }} spacing={{ base: "xs", sm: "md" }}>
        <StatTile value={found.daysOff.toLocaleString()} label={found.daysOff === 1 ? t("day off in the history") : t("days off in the history")}
          hint={found.leaveDays > 0 ? t("for everyone; {n} more for one person", { n: found.leaveDays.toLocaleString() }) : t("for everyone")} />
        {found.dayOffName && found.dayOffBefore > 0
          ? <StatTile value={pct(found.dayOffBefore)} label={t("orders in the 2 weeks before {name}", { name: found.dayOffName })} hint={found.dayOffAfter > 0 ? t("then {pct} the week after", { pct: pct(found.dayOffAfter) }) : undefined} />
          : <StatTile value="–" label={t("orders around the days off")} hint={t("Not enough history around a named day off to tell yet")} />}
        <StatTile value={found.daysOffSoon.toLocaleString()} label={found.daysOffSoon === 1 ? t("day off in the next 31 days") : t("days off in the next 31 days")}
          hint={soon.length > 0 ? andList(soon) : undefined} />
      </SimpleGrid>
      <List size="sm" c="dimmed" spacing={4}>
        <List.Item>{t("The forecast counts the working days in each window and the days to and from the nearest day off, so it learns what holidays do to orders.")}</List.Item>
        <List.Item>{t("A window with fewer working days expects fewer orders, and plans don't visit anyone on a day off.")}</List.Item>
        {found.leaveDays > 0 && <List.Item>{t("One person's leave doesn't change what customers order, so it's used only when visits are planned.")}</List.Item>}
      </List>
    </Stack>
  );
}

// Teaching is how the two models are coming along, and how they did.
function Teaching({ f, busy }: { f: VisitForecast; busy: boolean }) {
  const found = f.findings!;
  return (
    <Pane title={t("What it learns")} actions={<StatusPill tone={forecastTone(f)}>{forecastState(f)}</StatusPill>}>
        {f.history ? (
          <Text size="sm" c="dimmed">{t("It answers one question: {question} It learned from every {who} on past dates, a week apart. A solution asks it by {who}, and it answers with why.", { who: joined(whoOf(f.history)), question: questionWords(f.history) })}</Text>
        ) : <Text size="sm" c="dimmed">{f.question === "chance"
          ? t("One model, from snapshots of every customer each week: will they order within the next 1 to 31 days. A solution asks it by customer_id, and it answers the chance, from 0 to 1, and why.")
          : f.question === "amount"
            ? t("One model, from snapshots of every customer each week: how much they order within the next 1 to 31 days, when they do. A solution asks it by customer_id, and it answers the amount and why.")
            : t("Two models, from snapshots of every customer each week: will they order within the next 1 to 31 days, and how much when they do. A plan asks both for its own days, from tomorrow, and visits first the customers worth the most: chance times amount, more for customers ordering less or who stopped.")}</Text>}
        {fromOrders(f) && !f.history && <Text size="sm" c="dimmed">{t("For each customer it looks at orders in the last {recent} days, orders and money spent in the last {longer} days, and their usual order over {average} days: the short and the longer stretch side by side show whether they are ordering more lately or going quiet. A solution asks it about the next {ahead} days.", { recent: f.recentDays || 30, longer: f.longerDays || 90, average: f.averageDays || 365, ahead: f.aheadDays || 30 })}</Text>}
        {f.daysOff && <Text size="sm" c="dimmed">{fromOrders(f) ? t("It also reads the days off around each window.") : t("Both also read the days off around each window.")}</Text>}
        {busy && <Progress value={100} color="violet" animated aria-label={t("Learning")} />}
        {f.teaches > 0 && (
          <SimpleGrid cols={{ base: 1, sm: 3 }} spacing={{ base: "xs", sm: "md" }}>
            <StatTile value={found.examples.toLocaleString()} label={t("examples learned from")} hint={f.history ? (f.question === "chance" ? t("{pct} of them answered yes", { pct: percent(found.bought) }) : t("{pct} of them had any {rows}", { pct: percent(found.bought), rows: (f.history.logs[f.history.question?.log ?? 0]?.name || t("rows")).replaceAll("_", " ") })) : t("{pct} of them ordered", { pct: percent(found.bought) })} />
            {f.question !== "amount" && <StatTile value={f.chanceScore ? percent(f.chanceScore) : "–"} label={f.history ? t("of its yes or no answers right") : t("of its order or not answers right")} hint={f.chanceScore ? t("on the latest weeks; always giving the most common answer gets {pct}", { pct: percent(f.chanceBaseline) }) : undefined} />}
            {f.question !== "chance" && <StatTile value={f.amountMae ? Math.round(f.amountMae).toLocaleString() : "–"} label={f.history ? t("off by, on average") : t("amount off by, on average")} hint={f.amountMae ? (f.amountBaselineMae ? t("on the latest weeks; always guessing the average is off by {n}", { n: Math.round(f.amountBaselineMae).toLocaleString() }) : t("on the latest weeks")) : undefined} />}
          </SimpleGrid>
        )}
        {f.teaches > 0 && (
          <Group gap="md">
            {f.chanceJobId && <AnchorLink size="sm" to="/training/$id" params={{ id: f.chanceJobId }}>{f.history ? t("The run") : t("Chance run")}</AnchorLink>}
            {f.amountJobId && <AnchorLink size="sm" to="/training/$id" params={{ id: f.amountJobId }}>{f.history ? t("The run") : t("Amount run")}</AnchorLink>}
            {f.chanceModelId && <AnchorLink size="sm" to="/models/$id" params={{ id: f.chanceModelId }}>{fromOrders(f) ? t("The model") : t("Will they order: the model")}</AnchorLink>}
            {f.amountModelId && <AnchorLink size="sm" to="/models/$id" params={{ id: f.amountModelId }}>{fromOrders(f) ? t("The model") : t("How much: the model")}</AnchorLink>}
            {f.taughtTime && <Text size="sm" c="dimmed">{t("Taught {when}", { when: ago(f.taughtTime) })}</Text>}
          </Group>
        )}
    </Pane>
  );
}

// HistoryFound shows what mimir read from a model's history and the
// columns it makes for each id.
function HistoryFound({ f }: { f: VisitForecast }) {
  const h = f.historyFindings;
  const spec = f.history!;
  const who = whoOf(spec);
  if (!h) return null;
  return (
    <Pane title={t("What it read")}>
        <SimpleGrid cols={{ base: 2, md: 4 }} spacing={{ base: "xs", sm: "md" }}>
          <StatTile value={h.entities.toLocaleString()} label={t("ids, each with its own examples")} />
          <StatTile value={days(h.days)} label={t("of history")} hint={h.from ? t("{from} to {to}", { from: h.from, to: h.to }) : undefined} />
          <StatTile value={h.dates.toLocaleString()} label={h.stepDays === 7 ? t("past dates, a week apart") : t("past dates, {n} days apart", { n: h.stepDays })} />
          <StatTile value={Number(h.examples).toLocaleString()} label={t("examples to learn from")} />
        </SimpleGrid>
        {h.problem && (
          <Alert color="orange" variant="light" icon={<IconAlertTriangle />} title={t("There isn't enough history yet")}>
            <Text size="sm">{h.problem}</Text>
            {h.readyOn && <Text size="sm" mt={4}>{t("At this pace there will be enough around {date}.", { date: h.readyOn })}</Text>}
          </Alert>
        )}
        {h.leaks.length > 0 && (
          <Alert color="orange" variant="light" icon={<IconAlertTriangle />} title={t("This may give the answer away")}>
            <Text size="sm">{t("{columns} alone tells the answer almost every time. That usually means it is written after what you predict. Check it, and remove it if so.", { columns: h.leaks.join(", ") })}</Text>
          </Alert>
        )}
        <div>
          <Text size="sm" fw={600}>{t("The clues it learns from, for each {who}", { who: joined(who) })}</Text>
          <Text size="xs" c="dimmed" mb={6}>{t("Each one is worked out from rows before the date it answers for. Point at one to see what it means.")}</Text>
          <Group gap={6}>
            {h.columns.filter((c) => c !== "as_of_date" && !who.includes(c) && c !== h.answer).map((c) => (
              <Tooltip key={c} label={columnWords(c, spec, h.answer)}><Badge variant="light" color="gray" tt="none" ff="monospace" fw={500}>{c}</Badge></Tooltip>
            ))}
          </Group>
        </div>
    </Pane>
  );
}

// TryIt asks a model from a history about one id, the way a solution does:
// one box for each column the answers are about.
function TryIt({ f }: { f: VisitForecast }) {
  const who = whoOf(f.history);
  const [ids, setIds] = useState<string[]>([]);
  const [tried, setTried] = useState<TrySolutionResponse>();
  const ask = useMutation(SolutionService.method.trySolution, { onSuccess: setTried });
  const values = who.map((_, i) => (ids[i] ?? "").trim());
  const ready = values.every(Boolean);
  const go = () => {
    if (!ready) return;
    const cell = (v: string) => (/[",\n]/.test(v) ? `"${v.replaceAll('"', '""')}"` : v);
    ask.mutate({ rows: { csv: new TextEncoder().encode(`${who.map(cell).join(",")}\n${values.map(cell).join(",")}\n`) }, steps: { questions: [{ forecastId: f.id, label: "answer" }] } });
  };
  const cols = tried?.columns ?? [];
  const row = tried?.rows[0]?.values ?? [];
  const answer = row[cols.indexOf("answer")];
  const why = row[cols.indexOf("answer why")];
  return (
    <Pane title={t("Try it")}>
        <Text size="sm" c="dimmed">{t("Type a {who} to see what the model answers today, and why.", { who: joined(who) })}</Text>
        <Group gap="xs" align="flex-end">
          {who.map((w, i) => (
            <TextInput key={w} label={w} placeholder={t("Type it here")} value={ids[i] ?? ""} onChange={(e) => { const v = e.currentTarget.value; setIds((xs) => who.map((_, j) => (j === i ? v : xs[j] ?? ""))); }}
              onKeyDown={(e) => e.key === "Enter" && go()} className="min-w-0 flex-1 basis-60" ff="monospace" />
          ))}
          <Button variant="light" loading={ask.isPending} disabled={!ready} onClick={go}>{t("Ask")}</Button>
        </Group>
        {ask.error && <Alert color="red" icon={<IconAlertCircle />}>{message(ask.error)}</Alert>}
        {answer !== undefined && (
          <Table withTableBorder fz="sm">
            <Table.Tbody>
              <Table.Tr><Table.Th w={140}>{t("Answer")}</Table.Th><Table.Td ff="monospace" fw={650}>{f.question === "chance" ? percent(Number(answer)) : Number(answer).toLocaleString(locale, { maximumFractionDigits: 2 })}</Table.Td></Table.Tr>
              {why && <Table.Tr><Table.Th>{t("Why")}</Table.Th><Table.Td>{why}</Table.Td></Table.Tr>}
            </Table.Tbody>
          </Table>
        )}
    </Pane>
  );
}
