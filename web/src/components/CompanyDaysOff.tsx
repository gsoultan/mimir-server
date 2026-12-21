import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, SegmentedControl, Stack, Table, Text, Title } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import { SettingsService } from "../api/gen/mimir/v1/settings_pb";
import type { DayOff } from "../api/gen/mimir/v1/training_pb";
import { allSettingsQueries, companyDaysOff } from "../api/queries";
import { t } from "../i18n";
import { bytes } from "../lib/format";
import { ConnectionPicker } from "./Connections";
import { DaysOffPreview, localToday, offDates } from "./DaysOff";
import { QueryEditor } from "./QueryBuilder";

type Source = "" | "upload" | "query";

// CompanyDaysOff is the company's calendar of days off in Settings: public
// holidays and leave that every plan and forecast uses unless it has its
// own.
export function CompanyDaysOff() {
  const { data } = useSuspenseQuery(companyDaysOff);
  const queryClient = useQueryClient();
  const kept = data.daysOff;
  const [source, setSource] = useState<Source>((kept?.source ?? "") as Source);
  const [file, setFile] = useState<{ name: string; csv: Uint8Array } | undefined>(kept?.source === "upload" && kept.csv.length > 0 ? { name: t("The saved file"), csv: kept.csv } : undefined);
  const [conn, setConn] = useState(kept?.connectionId ?? "");
  const [query, setQuery] = useState(kept?.query ?? "");
  const save = useMutation(SettingsService.method.updateCompanyDaysOff, {
    onSuccess: async () => { await queryClient.invalidateQueries({ queryKey: allSettingsQueries }); notifications.show({ color: "teal", message: t("Days off saved.") }); },
  });
  const ready = source === "" || (source === "upload" && !!file) || (source === "query" && !!conn && !!query.trim());
  return (
    <Stack>
      <Text c="dimmed">{t("Public holidays and leave, kept once for the whole company. Every plan and sales forecast leaves these days out, unless it has days off of its own or is set to ignore them.")}</Text>
      <Card withBorder radius="lg" padding="lg" className="max-w-3xl">
        <form onSubmit={(e) => { e.preventDefault(); save.mutate({ daysOff: { source, csv: source === "upload" ? file?.csv : undefined, connectionId: source === "query" ? conn : "", query: source === "query" ? query.trim() : "" } }); }}>
          <Stack>
            <Title order={2} fz="lg">{t("Where the days off come from")}</Title>
            <SegmentedControl className="self-start" value={source} onChange={(v) => setSource(v as Source)} data={[
              { value: "", label: t("None") },
              { value: "upload", label: t("A file") },
              { value: "query", label: t("A database") },
            ]} />
            {source === "upload" && <>
              <Dropzone accept={["text/csv", ".csv"]} multiple={false} maxSize={512 << 10}
                onDrop={async ([f]) => f && setFile({ name: f.name, csv: new Uint8Array(await f.arrayBuffer()) })}
                onReject={() => notifications.show({ color: "red", message: t("Choose a .csv file of up to 512 KB.") })}>
                <Stack align="center" gap={2} py="md" className="pointer-events-none">
                  <Text fw={600}>{file ? file.name : t("Drop your .csv file here")}</Text>
                  <Text size="sm" c="dimmed" ta="center">{file ? bytes(file.csv.length) : t("date, end_date, salesperson_id, name")}</Text>
                </Stack>
              </Dropzone>
              {file && <DaysOffPreview csv={file.csv} />}
            </>}
            {source === "query" && <>
              <ConnectionPicker only={["database"]} value={conn} onChange={(id) => setConn(id)} label={t("Database")} />
              {conn && <QueryEditor connectionId={conn} label={t("Days off query")} query={query} onQuery={setQuery} compact
                names={["date", "end_date", "salesperson_id", "name"]}
                description={t("date, and optionally end_date, salesperson_id and name. It is read again each time a plan or forecast runs.")} />}
            </>}
            <Text size="xs" c="dimmed">{t("A row without a salesperson is a day off for everyone, such as a holiday. A salesperson is matched by their id or their name.")}</Text>
            {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
            <Button type="submit" loading={save.isPending} disabled={!ready} className="self-start">{t("Save days off")}</Button>
          </Stack>
        </form>
      </Card>
      <Coming days={data.days} problem={data.problem} source={kept?.source ?? ""} />
    </Stack>
  );
}

// Coming lists the saved days off from today on.
function Coming({ days, problem, source }: { days: DayOff[]; problem: string; source: string }) {
  if (problem) return <Alert color="orange" icon={<IconAlertCircle />} className="max-w-3xl">{t("The saved days off can't be read: {problem}", { problem })}</Alert>;
  if (!source) return null;
  const today = localToday();
  const coming = days.filter((d) => (d.endDate || d.date) >= today);
  return (
    <Card withBorder radius="lg" padding="lg" className="max-w-3xl">
      <Title order={2} fz="lg" mb="xs">{t("Coming days off")}</Title>
      {coming.length === 0 ? <Text size="sm" c="dimmed">{t("None from today on.")}</Text> : (
        <Table.ScrollContainer minWidth={420}>
          <Table fz="sm">
            <Table.Thead><Table.Tr><Table.Th>{t("When")}</Table.Th><Table.Th>{t("Who")}</Table.Th><Table.Th>{t("What")}</Table.Th></Table.Tr></Table.Thead>
            <Table.Tbody>
              {coming.slice(0, 30).map((d, i) => (
                <Table.Tr key={i}>
                  <Table.Td>{offDates({ date: d.date, endDate: d.endDate, salespersonId: d.salespersonId, name: d.name })}</Table.Td>
                  <Table.Td c={d.salespersonId ? undefined : "dimmed"}>{d.salespersonId || t("everyone")}</Table.Td>
                  <Table.Td>{d.name}</Table.Td>
                </Table.Tr>
              ))}
            </Table.Tbody>
          </Table>
        </Table.ScrollContainer>
      )}
      {coming.length > 30 && <Text size="xs" c="dimmed" mt="xs">{t("The first 30 of {n}.", { n: coming.length.toLocaleString() })}</Text>}
    </Card>
  );
}
