import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Button, Card, Group, PasswordInput, SegmentedControl, Select, Stack, Switch, Text, Textarea, TextInput, Title } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconChartLine, IconDownload, IconSparkles } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../../api/client";
import { VisitService } from "../../../../api/gen/mimir/v1/visit_pb";
import { allVisitQueries, whoAmI } from "../../../../api/queries";
import { Page } from "../../../../components/Page";
import { bytes } from "../../../../lib/format";
import { download } from "../../../../lib/templates";
import { historyChoices } from "../../../../lib/visits";
import { t } from "../../../../i18n";

export const Route = createFileRoute("/_app/visits/forecasts/new")({
  component: NewForecast,
});

const drivers = [
  { value: "postgres", label: "PostgreSQL", example: "postgres://user:password@db.example.com:5432/shop" },
  { value: "mysql", label: "MySQL", example: "user:password@tcp(db.example.com:3306)/shop" },
  { value: "sqlite", label: "SQLite", example: "/srv/data/shop.db" },
];

type File = { name: string; csv: Uint8Array };

function Upload({ file, onFile, hint }: { file?: File; onFile: (f: File) => void; hint: string }) {
  return (
    <Dropzone accept={["text/csv", ".csv"]} multiple={false} maxSize={64 << 20}
      onDrop={async ([f]) => f && onFile({ name: f.name, csv: new Uint8Array(await f.arrayBuffer()) })}
      onReject={() => notifications.show({ color: "red", message: t("Choose a .csv file of up to 64 MB.") })}>
      <Stack align="center" gap={2} py="md" className="pointer-events-none">
        <Text fw={600}>{file ? file.name : t("Drop your .csv file here")}</Text>
        <Text size="sm" c="dimmed" ta="center">{file ? bytes(file.csv.length) : hint}</Text>
      </Stack>
    </Dropzone>
  );
}

// NewForecast reads a team's orders and visits, from files or a
// database, and says what they show before anything is taught.
function NewForecast() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canConnect = me.permissions.includes("databases.query");
  const [source, setSource] = useState(canConnect ? "database" : "upload");
  const [orders, setOrders] = useState<File>();
  const [visits, setVisits] = useState<File>();
  const [driver, setDriver] = useState("postgres");
  const [dsn, setDsn] = useState("");
  const [ordersQuery, setOrdersQuery] = useState("");
  const [visitsQuery, setVisitsQuery] = useState("");
  const [weekly, setWeekly] = useState(true);
  const [months, setMonths] = useState("0");
  const [name, setName] = useState("");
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
    setSource("upload");
    setExample(true);
  };
  const saveExample = async (which: "orders" | "visits") => {
    const res = await exampleData.mutateAsync({});
    if (which === "orders") download(res.ordersName, "text/csv", res.ordersCsv);
    else download(res.visitsName, "text/csv", res.visitsCsv);
  };
  const ready = source === "upload" ? !!orders : !!dsn.trim() && !!ordersQuery.trim();
  const error = create.error ?? exampleData.error;
  const submit = () => create.mutate(source === "upload"
    ? { name: name.trim(), ordersCsv: orders?.csv, visitsCsv: visits?.csv, historyMonths: Number(months) }
    : { name: name.trim(), connection: { driver, dsn }, ordersQuery: ordersQuery.trim(), visitsQuery: visitsQuery.trim(), repeatSeconds: weekly ? 7n * 24n * 3600n : 0n, historyMonths: Number(months) });

  return (
    <Page
      title={t("New order forecast")}
      crumbs={[{ label: t("Models"), to: "/models" }, { label: t("Build a model"), to: "/models/build" }, { label: t("New order forecast") }]}
      intro={t("Bring your orders and visits. mimir finds how often each customer orders and how that is changing, then learns who will likely order in the coming days and how much, so plans visit those first.")}
    >
      {example ? (
        <Alert color="teal" icon={<IconSparkles />} title={t("Using made-up example data")}>
          <Stack gap="xs">
            <Text size="sm">{t("A year of orders and visits for the 180 example customers around Jakarta. They go with the example customers of a visit plan.")}</Text>
            <Group gap="xs"><Button size="xs" variant="default" onClick={() => { setOrders(undefined); setVisits(undefined); setExample(false); }}>{t("Clear the example")}</Button></Group>
          </Stack>
        </Alert>
      ) : (
        <Card withBorder padding="lg">
          <Group justify="space-between" gap="md" wrap="wrap">
            <Stack gap={2} className="min-w-0 flex-1 basis-72">
              <Text fw={650}>{t("New to order forecasts?")}</Text>
              <Text size="sm" c="dimmed">{t("Fill in a made-up year of orders and visits, and see what mimir finds before you bring your own.")}</Text>
            </Stack>
            <Button variant="light" leftSection={<IconSparkles size={18} />} loading={exampleData.isPending} onClick={() => void fillExample()}>{t("Use example data")}</Button>
          </Group>
        </Card>
      )}

      <Card withBorder padding="lg">
        <Stack gap="md">
          <Title order={2}>{t("Orders and visits")}</Title>
          <Stack gap={4}>
            <Text size="sm" c="dimmed">{t("Orders: one row per order, with customer_id, order_date and amount. At least three months; a year shows the seasons too.")}</Text>
            <Text size="sm" c="dimmed">{t("Visits, if you have them: one row per visit, with customer_id, visit_date and outcome (ordered or not). They show how long after a visit the order comes in.")}</Text>
            <Text size="sm" c="dimmed">{t("You don't need the salesperson: customers are matched to this month's salesperson when the plan is made.")}</Text>
          </Stack>
          <SegmentedControl value={source} onChange={setSource} data={[
            ...(canConnect ? [{ value: "database", label: t("Database") }] : []),
            { value: "upload", label: t("Files") },
          ]} />
          {source === "upload" ? (
            <Stack gap="sm">
              <Text size="sm" fw={500}>{t("Orders")}</Text>
              <Upload file={orders} onFile={(f) => { setOrders(f); setExample(false); }} hint={t("customer_id, order_date, amount")} />
              <Text size="sm" fw={500}>{t("Visits (optional)")}</Text>
              <Upload file={visits} onFile={(f) => { setVisits(f); setExample(false); }} hint={t("customer_id, visit_date, outcome")} />
              <Group gap="md">
                <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("orders")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example orders")}</Group></Anchor>
                <Anchor component="button" type="button" size="sm" onClick={() => void saveExample("visits")}><Group gap={4} component="span"><IconDownload size={14} />{t("Example visits")}</Group></Anchor>
              </Group>
            </Stack>
          ) : (
            <Stack gap="sm">
              <SegmentedControl value={driver} onChange={setDriver} data={drivers.map((d) => ({ value: d.value, label: d.label }))} />
              {driver === "sqlite"
                ? <TextInput label={t("Database file")} description={t("The path to the file on the server.")} value={dsn} onChange={(e) => setDsn(e.currentTarget.value)} />
                : <PasswordInput label={t("Connection")} description={t("For example {example}. Kept on the server; never shown again.", { example: drivers.find((d) => d.value === driver)!.example })} value={dsn} onChange={(e) => setDsn(e.currentTarget.value)} />}
              <Textarea label={t("Orders query")} autosize minRows={3} classNames={{ input: "font-mono" }} value={ordersQuery} onChange={(e) => setOrdersQuery(e.currentTarget.value)}
                placeholder={"SELECT customer_id, order_date, total AS amount\nFROM orders\nWHERE order_date >= current_date - interval '2 years' AND status <> 'cancelled'"} />
              <Textarea label={t("Visits query (optional)")} autosize minRows={2} classNames={{ input: "font-mono" }} value={visitsQuery} onChange={(e) => setVisitsQuery(e.currentTarget.value)}
                placeholder={"SELECT customer_id, visit_date, outcome FROM visits WHERE visit_date >= current_date - interval '2 years'"} />
              <Switch label={t("Learn again every week from fresh rows")} checked={weekly} onChange={(e) => setWeekly(e.currentTarget.checked)}
                description={t("So it keeps up with new orders and with customers who change.")} />
            </Stack>
          )}
          <Select label={t("Learn from")} data={historyChoices} value={months} onChange={(v) => setMonths(v ?? "0")} allowDeselect={false} className="max-w-xs"
            description={t("Older orders can mislead when customers or prices have changed. You can change this later.")} />
          <TextInput label={t("Name")} placeholder={t("Order forecast")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
        </Stack>
      </Card>

      {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
      <Group justify="flex-end">
        <Button leftSection={<IconChartLine size={18} />} disabled={!ready} loading={create.isPending} onClick={submit}>{t("Read the history")}</Button>
      </Group>
      <Text size="xs" c="dimmed" ta="right">{t("Nothing is taught yet: you'll see what the history shows first.")}</Text>
    </Page>
  );
}
