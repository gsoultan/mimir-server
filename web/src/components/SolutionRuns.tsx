import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Group, Menu, Modal, Stack, Text, Title, type ButtonProps } from "@mantine/core";
import { IconAlertCircle, IconChevronDown, IconCloudUpload, IconCode, IconDownload, IconFileSpreadsheet, IconFileText, IconFileTypeCsv, IconHistory, IconListDetails, IconUpload } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import { SolutionService, type SolutionRun } from "../api/gen/mimir/v1/solution_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import { listSolutionRuns } from "../api/queries";
import { ago, bytes, duration } from "../lib/format";
import { runStatus, runWaiting } from "../lib/solutions";
import { t } from "../i18n";
import { CsvDrop, type CsvFile } from "./CsvDrop";
import { Row, RowList, toneColor } from "./ui";

export const resultsURL = (solutionId: string) => `/api/solutions/${solutionId}/results`;
export const runResultsURL = (solutionId: string, runId: string) => `/api/solutions/${solutionId}/runs/${runId}/results`;

// DownloadMenu downloads a result: as a CSV, Excel or JSON file or a PDF
// report, or every row with all its answers before the result was shaped.
export function DownloadMenu({ url, shaped, ...props }: { url: string; shaped: boolean } & ButtonProps) {
  const item = (format: string, label: string, Icon: typeof IconDownload, all = false) => (
    <Menu.Item component="a" href={`${url}?format=${format}${all ? "&rows=all" : ""}`} download leftSection={<Icon size={16} />}>{label}</Menu.Item>
  );
  return (
    <Menu position="bottom-end" withinPortal>
      <Menu.Target>
        <Button leftSection={<IconDownload size={18} />} rightSection={<IconChevronDown size={14} />} {...props}>{t("Download")}</Button>
      </Menu.Target>
      <Menu.Dropdown>
        <Menu.Label>{t("The result")}</Menu.Label>
        {item("xlsx", t("Excel workbook"), IconFileSpreadsheet)}
        {item("csv", t("CSV file"), IconFileTypeCsv)}
        {item("json", t("JSON for apps"), IconCode)}
        {item("pdf", t("PDF report"), IconFileText)}
        {shaped && <>
          <Menu.Divider />
          <Menu.Label>{t("Every row, with all its answers")}</Menu.Label>
          {item("xlsx", t("Excel workbook"), IconListDetails, true)}
          {item("csv", t("CSV file"), IconListDetails, true)}
        </>}
      </Menu.Dropdown>
    </Menu>
  );
}

const sourceWord = (r: SolutionRun) => r.source === "upload" ? t("A list sent to it") : t("Its saved list");

// SolutionRuns lists a solution's last runs, newest first, each with how
// it went and its result to download.
export function SolutionRuns({ solutionId, shaped, latest }: { solutionId: string; shaped: boolean; latest?: SolutionRun }) {
  const { data } = useQuery({ ...listSolutionRuns(solutionId), refetchInterval: (q) => (q.state.data?.runs.some(runWaiting) ? 2000 : false) });
  const runs = data?.runs ?? [];
  // The newest run comes with the solution too; it is fresher while running.
  const list = latest ? runs.map((r) => (r.id === latest.id ? latest : r)) : runs;
  return (
    <Stack gap="sm">
      <Group justify="space-between">
        <Group gap="xs"><IconHistory size={20} /><Title order={3} fz="lg">{t("Runs")}</Title></Group>
        <Text size="sm" c="dimmed">{t("The last 20 are kept.")}</Text>
      </Group>
      {list.length === 0 ? <Card withBorder padding="lg"><Text c="dimmed" size="sm">{t("It hasn't run yet.")}</Text></Card> : (
        <RowList>
          {list.map((r) => {
            const st = runStatus(r);
            const took = r.startTime && r.endTime ? Number(r.endTime.seconds - r.startTime.seconds) : undefined;
            return (
              <Row key={r.id} tone={st.tone} icon={r.source === "upload" ? <IconCloudUpload size={20} /> : <IconHistory size={20} />}
                title={<Group gap="xs"><span>{sourceWord(r)}</span><Badge size="sm" variant="light" color={toneColor[st.tone]}>{st.text}</Badge></Group>}
                detail={[
                  t("{who}, {when}", { who: r.createdBy || t("an app"), when: ago(r.createTime) }),
                  took !== undefined && r.status === JobStatus.SUCCEEDED ? t("took {time}", { time: duration(took) }) : "",
                  r.results > 0n ? (r.results === 1n ? t("1 result row") : t("{n} result rows", { n: r.results.toLocaleString() })) : "",
                  r.resultBytes > 0n ? bytes(r.resultBytes) : "",
                ].filter(Boolean).join(" · ")}
                extra={r.error ? <Text size="sm" c="red" mt={2}>{r.error}</Text> : undefined}>
                {r.status === JobStatus.SUCCEEDED && r.resultBytes > 0n && <DownloadMenu url={runResultsURL(solutionId, r.id)} shaped={shaped} variant="default" size="xs" />}
              </Row>
            );
          })}
        </RowList>
      )}
    </Stack>
  );
}

// RunOnList is a button and dialog that runs a solution on another list,
// as an app does through the whole-list API. The saved list stays as it
// is.
export function RunOnList({ solutionId, onStarted }: { solutionId: string; onStarted: () => void }) {
  const [open, setOpen] = useState(false);
  const [file, setFile] = useState<CsvFile>();
  const start = useMutation(SolutionService.method.startSolutionRun, {
    onSuccess: () => { setOpen(false); setFile(undefined); onStarted(); },
  });
  return (
    <>
      <Button variant="default" leftSection={<IconUpload size={18} />} onClick={() => setOpen(true)}>{t("Run on another list")}</Button>
      <Modal opened={open} onClose={() => setOpen(false)} title={<Text fw={650}>{t("Run on another list")}</Text>} size="lg">
        <Stack gap="sm">
          <Text size="sm" c="dimmed">{t("Answers every row of a file with the same columns, and keeps the result with the other runs. The saved list stays as it is.")}</Text>
          <CsvDrop file={file} onFile={setFile} sheets hint={t("A .csv or .xlsx file with a header row.")} />
          {start.error && <Alert color="red" icon={<IconAlertCircle />}>{message(start.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setOpen(false)}>{t("Cancel")}</Button>
            <Button disabled={!file} loading={start.isPending} onClick={() => file && start.mutate({ id: solutionId, file: file.csv })}>{t("Run it")}</Button>
          </Group>
        </Stack>
      </Modal>
    </>
  );
}
