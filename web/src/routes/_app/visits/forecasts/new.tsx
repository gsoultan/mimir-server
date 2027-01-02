import { useMutation } from "@connectrpc/connect-query";
import { Anchor, Button, Group, NumberInput, Select, Stack, Switch, Textarea, TextInput } from "@mantine/core";
import { IconChartLine, IconDownload, IconSparkles } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import { VisitService } from "../../../../api/gen/mimir/v1/visit_pb";
import { allVisitQueries, whoAmI } from "../../../../api/queries";
import { ConnectionPicker } from "../../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { DaysOffPreview } from "../../../../components/DaysOff";
import { Acts, Fold, Grid, Line, Note, Pane, Pills, Says, Small, Unfold } from "../../../../components/kit";
import { Page } from "../../../../components/Page";
import { QueryEditor } from "../../../../components/QueryBuilder";
import { download } from "../../../../lib/templates";
import { historyChoices } from "../../../../lib/visits";
import { t } from "../../../../i18n";

// ?question=chance or amount teaches one model from the orders, a model
// of its own ("Will they order?" or "How much?"), in place of an order
// forecast, which is a ready-made solution of both.
export const Route = createFileRoute("/_app/visits/forecasts/new")({
  validateSearch: z.object({ question: z.enum(["chance", "amount"]).optional() }),
  component: NewForecast,
});

type File = CsvFile;

// NewForecast reads a team's orders and visits, from files or a
// database, and says what they show before anything is taught.
// An example orders query, shown before and after a connection is picked.
const ordersPlaceholder = "SELECT customer_id, order_date, total AS amount\nFROM orders\nWHERE order_date >= current_date - interval '2 years' AND status <> 'cancelled'";

function NewForecast() {
  const { question } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canConnect = me.permissions.includes("databases.query");
  const [source, setSource] = useState(canConnect ? "database" : "upload");
  const [orders, setOrders] = useState<File>();
  const [visits, setVisits] = useState<File>();
  const [promos, setPromos] = useState<File>();
  const [promosQuery, setPromosQuery] = useState("");
  const [daysOff, setDaysOff] = useState<File>();
  const [daysOffQuery, setDaysOffQuery] = useState("");
  const [connId, setConnId] = useState("");
  const [ordersQuery, setOrdersQuery] = useState("");
  const [visitsQuery, setVisitsQuery] = useState("");
  const [weekly, setWeekly] = useState(true);
  const [months, setMonths] = useState("0");
  const [name, setName] = useState("");
  // How far back a model from orders looks at each customer, and the
  // coming days a solution asks it about.
  const [recent, setRecent] = useState<number | string>(30);
  const [longer, setLonger] = useState<number | string>(90);
  const [average, setAverage] = useState<number | string>(365);
  const [ahead, setAhead] = useState<number | string>(30);
  const look = question ? { recentDays: Number(recent) || 0, longerDays: Number(longer) || 0, averageDays: Number(average) || 0, aheadDays: Number(ahead) || 0 } : {};
  const [example, setExample] = useState(false);

  const exampleData = useMutation(VisitService.method.getVisitForecastExample);
  const create = useMutation(VisitService.method.createVisitForecast, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allVisitQueries });
      await navigate({ to: "/visits/forecasts/$id", params: { id: res.forecast!.id } });
    },
  });
  const fillExample = async () => {
    const res = await exampleData.mutateAsync({});
    setOrders({ name: res.ordersName, csv: res.ordersCsv });
    setVisits({ name: res.visitsName, csv: res.visitsCsv });
    setPromos(res.promosCsv.length > 0 ? { name: res.promosName, csv: res.promosCsv } : undefined);
    setDaysOff(res.daysOffCsv.length > 0 ? { name: res.daysOffName, csv: res.daysOffCsv } : undefined);
    setSource("upload");
    setExample(true);
  };
  const saveExample = async (which: "orders" | "visits" | "promos" | "daysOff") => {
    const res = await exampleData.mutateAsync({});
    if (which === "orders") download(res.ordersName, "text/csv", res.ordersCsv);
    else if (which === "promos") download(res.promosName, "text/csv", res.promosCsv);
    else if (which === "daysOff") download(res.daysOffName, "text/csv", res.daysOffCsv);
    else download(res.visitsName, "text/csv", res.visitsCsv);
  };
  const ready = source === "upload" ? !!orders : !!connId && !!ordersQuery.trim();
  const error = create.error ?? exampleData.error;
  const submit = () => create.mutate(source === "upload"
    ? { ...look, question: question ?? "", name: name.trim(), ordersCsv: orders?.csv, visitsCsv: visits?.csv, promosCsv: promos?.csv, daysOffCsv: daysOff?.csv, historyMonths: Number(months) }
    : { ...look, question: question ?? "", name: name.trim(), connection: { connectionId: connId }, ordersQuery: ordersQuery.trim(), visitsQuery: visitsQuery.trim(), promosQuery: promosQuery.trim(), daysOffQuery: daysOffQuery.trim(), repeatSeconds: weekly ? 7n * 24n * 3600n : 0n, historyMonths: Number(months) });

  return (
    <Page
      title={question === "chance" ? t("Will they order? From your orders") : question === "amount" ? t("How much? From your orders") : t("New order forecast")}
      crumbs={question
        ? [{ label: t("Models"), to: "/models" }, { label: t("Build a model"), to: "/models/build" }, { label: t("From your orders") }]
        : [{ label: t("Solutions"), to: "/solutions" }, { label: t("New solution"), to: "/solutions/new" }, { label: t("New order forecast") }]}
      intro={question === "chance"
        ? t("Bring your orders, and visits if you have them. mimir turns them into a weekly snapshot of every customer and teaches one model: will this customer order in the coming days? A solution asks it by customer_id and gets the chance, from 0 to 1.")
        : question === "amount"
          ? t("Bring your orders, and visits if you have them. mimir turns them into a weekly snapshot of every customer and teaches one model: how much will this customer order in the coming days, when they do? A solution asks it by customer_id.")
          : t("Bring your orders and visits. mimir finds how often each customer orders and how that is changing, then learns who will likely order in the coming days and how much, so plans visit those first.")}
    >
      <Pane>
        {example ? (
          <Line icon={<IconSparkles size={18} />} title={t("Using made-up example data")} text={t("A year of orders and visits for the 180 example customers around Jakarta. They go with the example customers of a visit plan.")}>
            <Button variant="default" onClick={() => { setOrders(undefined); setVisits(undefined); setPromos(undefined); setDaysOff(undefined); setExample(false); }}>{t("Clear the example")}</Button>
          </Line>
        ) : (
          <Line icon={<IconSparkles size={18} />} title={question ? t("Want to see it work first?") : t("New to order forecasts?")} text={t("Fill in a made-up year of orders and visits, and see what mimir finds before you bring your own.")}>
            <Button variant="light" leftSection={<IconSparkles size={18} />} loading={exampleData.isPending} onClick={() => void fillExample()}>{t("Use example data")}</Button>
          </Line>
        )}
      </Pane>

      <Pane title={t("Orders, visits and days off")} intro={t("Only the orders are needed. The rest makes the plans better.")}
        actions={canConnect && <Pills label={t("Where they are")} value={source} onChange={setSource} data={[{ value: "database", label: t("Database") }, { value: "upload", label: t("Files") }]} />}>
        <Unfold title={t("What each list needs")} names={t("Orders, visits, promos and days off")}>
          <Stack gap={6}>
            <Says>{t("Orders: one row per order, with customer_id, order_date and amount. At least three months; a year shows the seasons too.")}</Says>
            <Says>{t("Visits, if you have them: one row per visit, with customer_id, visit_date and outcome (ordered or not). They show how long after a visit the order comes in.")}</Says>
            <Says>{t("You don't need the salesperson: customers are matched to this month's salesperson when the plan is made.")}</Says>
            <Says>{t("Optional in the orders: product, so plans can suggest what to offer; customer_category (such as minimarket or warung) and branch, to compare customers with their own kind or branch; promo, the promo each line was bought in.")}</Says>
            <Says>{t("Promos, if you run them: one row per promo, with promo, start_date and end_date, and optionally product, customer_category and branch. The forecast learns who joins promos, and plans can offer the next one.")}</Says>
            <Says>{t("Days off, if you have them: holidays and other days nobody works, past and coming. One row per day off with date; add end_date for several days in a row, salesperson_id when it's only one person's leave, and a name such as Lebaran. Leave them out and the forecast works as it does now.")}</Says>
          </Stack>
        </Unfold>
        {source === "upload" ? (
          <Stack gap="sm">
            <Small>{t("Orders")}</Small>
            <CsvDrop file={orders} onFile={(f) => { setOrders(f); setExample(false); }} hint={t("customer_id, order_date, amount")} />
            <Small>{t("Visits (optional)")}</Small>
            <CsvDrop file={visits} onFile={(f) => { setVisits(f); setExample(false); }} hint={t("customer_id, visit_date, outcome")} />
            <Small>{t("Promos (optional)")}</Small>
            <CsvDrop file={promos} onFile={(f) => { setPromos(f); setExample(false); }} hint={t("promo, start_date, end_date")} />
            <Small>{t("Days off (optional)")}</Small>
            <CsvDrop file={daysOff} onFile={(f) => { setDaysOff(f); setExample(false); }} hint={t("date, end_date, salesperson_id, name")} />
            {daysOff && <DaysOffPreview csv={daysOff.csv} />}
            <Group gap="md">
              <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("orders")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example orders")}</Group></Anchor>
              <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("visits")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example visits")}</Group></Anchor>
              <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("promos")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example promos")}</Group></Anchor>
              <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("daysOff")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example days off")}</Group></Anchor>
            </Group>
          </Stack>
        ) : (
          <Stack gap="sm">
            <ConnectionPicker only={["database"]} value={connId} onChange={setConnId} />
            {connId
              ? <QueryEditor connectionId={connId} label={t("Orders query")} minRows={3} query={ordersQuery} onQuery={setOrdersQuery} keepLearning={weekly} stacked
                  names={["customer_id", "order_date", "amount", "salesperson_id", "product", "customer_category", "promo"]} description={t("customer_id, order_date and amount, one row per order.")} placeholder={ordersPlaceholder} />
              : <Textarea label={t("Orders query")} autosize minRows={3} classNames={{ input: "font-mono" }} disabled placeholder={ordersPlaceholder}
                  description={t("Pick a connection above first. Then you can pick the orders table or write the SQL.")} />}
            <OptionalQuery connId={connId} label={t("Visits query (optional)")} query={visitsQuery} onQuery={setVisitsQuery} names={["customer_id", "visit_date", "outcome"]}
              description={t("customer_id, visit_date and outcome, one row per visit.")}
              placeholder={"SELECT customer_id, visit_date, outcome FROM visits WHERE visit_date >= current_date - interval '2 years'"} />
            <OptionalQuery connId={connId} label={t("Promos query (optional)")} query={promosQuery} onQuery={setPromosQuery} names={["promo", "start_date", "end_date", "customer_category"]}
              description={t("promo, start_date and end_date, one row per promo.")}
              placeholder={"SELECT name AS promo, start_date, end_date, customer_category FROM promos WHERE end_date >= current_date - interval '2 years'"} />
            <OptionalQuery connId={connId} label={t("Days off query (optional)")} query={daysOffQuery} onQuery={setDaysOffQuery} names={["date", "end_date", "salesperson_id", "name"]}
              description={t("Read again each time it learns and each time a plan is made, so new holidays and leave count.")}
              placeholder={"SELECT off_date AS date, until_date AS end_date, salesperson_id, reason AS name\nFROM days_off WHERE off_date >= current_date - interval '2 years'"} />
          </Stack>
        )}
      </Pane>

      {question && (
        <Fold title={t("How far back it looks at each customer")} names={t("For each customer, mimir counts orders over a short recent stretch and a longer one. Side by side they show whether a customer is ordering more lately or going quiet. The days are yours to pick: shorter for customers who order every few days, longer for ones who order every month or two.")}>
          <Grid min={200}>
            <NumberInput label={t("Recent: the last … days")} description={t("Orders and visits lately. 7 to 180; usually 30.")} min={7} max={180} value={recent} onChange={setRecent} />
            <NumberInput label={t("Longer: the last … days")} description={t("Orders, money spent and the trend. Up to 365; usually 90.")} min={8} max={365} value={longer} onChange={setLonger} />
            <NumberInput label={t("Usual order: over … days")} description={t("Their usual order size and how often they order. 30 to 730; usually 365.")} min={30} max={730} value={average} onChange={setAverage} />
            <NumberInput label={t("It answers for the next … days")} description={t("What a solution asks it about. 1 to 31; usually 30.")} min={1} max={31} value={ahead} onChange={setAhead} />
          </Grid>
          {Number(recent) > 0 && Number(longer) > 0 && (
            <Says>{t("It will look at: orders in the last {recent} days, orders and money spent in the last {longer} days, their usual order over {average} days, and visits.", { recent: Number(recent), longer: Number(longer), average: Number(average) || 365 })}</Says>
          )}
        </Fold>
      )}

      <Pane title={t("Its name, and how much it learns from")}>
        <Grid min={260}>
          <TextInput label={t("Name")} placeholder={question === "chance" ? t("Will they order?") : question === "amount" ? t("How much?") : t("Order forecast")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
          <Select label={t("Learn from")} data={historyChoices} value={months} onChange={(v) => setMonths(v ?? "0")} allowDeselect={false}
            description={t("Older orders can mislead when customers or prices have changed. You can change this later.")} />
        </Grid>
        {source === "database" && (
          <Switch label={t("Learn again every week from fresh rows")} checked={weekly} onChange={(e) => setWeekly(e.currentTarget.checked)}
            description={t("So it keeps up with new orders and with customers who change.")} />
        )}
      </Pane>

      {error && <Note tone="look" title={t("That did not work.")}>{message(error)}</Note>}
      <Acts>
        <Button size="md" leftSection={<IconChartLine size={18} />} disabled={!ready} loading={create.isPending} onClick={submit}>{t("Read the history")}</Button>
        <Says>{t("Nothing is taught yet: you'll see what the history shows first.")}</Says>
      </Acts>
    </Page>
  );
}

// OptionalQuery is a query the forecast can do without: the builder is
// there once a connection is picked.
function OptionalQuery({ connId, label, query, onQuery, names, description, placeholder }: {
  connId: string; label: string; query: string; onQuery: (q: string) => void; names: string[]; description?: string; placeholder: string;
}) {
  if (!connId) {
    return <Textarea label={label} description={description} autosize minRows={2} classNames={{ input: "font-mono" }} value={query} onChange={(e) => onQuery(e.currentTarget.value)} placeholder={placeholder} />;
  }
  return <QueryEditor connectionId={connId} label={label} description={description} minRows={2} query={query} onQuery={onQuery} placeholder={placeholder} names={names} compact />;
}
