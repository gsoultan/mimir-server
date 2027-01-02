import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Button, Card, Checkbox, Group, Modal, Stack, Text, Textarea, TextInput, Title } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPencil, IconRefresh } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../api/client";
import { ModelService, type Model } from "../api/gen/mimir/v1/model_pb";
import type { ListExampleFilesResponse } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, allModelQueries, allTrainingQueries, exampleFiles, getJob, listVisitForecasts } from "../api/queries";
import { t } from "../i18n";
import { forecastOf, taughtThrough } from "../lib/runGroups";
import { ButtonLink } from "./links";
import { RenewDialog } from "./NewerFile";
import { ForecastQueries } from "./ForecastQueries";
import { QueryEditor } from "./QueryBuilder";
import { QueryText } from "./QueryText";

// TeachAgain is the model page's button to teach a model again with newer
// examples. A model taught from an uploaded file asks for the newer file;
// one that reads a database or storage fetches its rows again now. Either
// way the pass carries on from the model and becomes a new version, live
// only if it does at least as well, unless it is asked to start from
// scratch because the rows were wrong. Models that learn again some other
// way, or not at all, get no button.
export function TeachAgain({ model: m }: { model: Model }) {
  const { data } = useQuery(exampleFiles(m.id));
  const [open, setOpen] = useState(false);
  if (!data) return null;
  const fetches = !data.renewable && (data.source === "database" || data.source === "storage");
  if (!data.renewable && !fetches) return null;
  const close = () => setOpen(false);

  return (
    <>
      <Button variant="default" leftSection={<IconRefresh size={18} />} onClick={() => setOpen(true)}>{t("Teach again")}</Button>
      {data.renewable && open && <RenewDialog model={m} kind={data.kind} opened={open} onClose={close} />}
      {fetches && open && <TeachAgainDialog model={m} data={data} opened={open} onClose={close} />}
    </>
  );
}

// TeachAgainDialog teaches a model that reads a database or storage again
// now. People who may change it can fix the query, or the path in the
// bucket, first, and have it start from scratch when the rows it learned
// from were wrong. change opens with the query ready to change.
export function TeachAgainDialog({ model: m, data, opened, onClose, change = false }: { model: Model; data: ListExampleFilesResponse; opened: boolean; onClose: () => void; change?: boolean }) {
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const storage = data.source === "storage";
  const canChange = data.query !== "";
  // A saved database connection gets the query builder, as when the model
  // was first taught: it starts empty, with the query now one click away.
  const builder = !storage && data.connectionId !== "";
  const [editing, setEditing] = useState(change && canChange);
  const [query, setQuery] = useState(editing && builder ? "" : data.query);
  const [fresh, setFresh] = useState(false);
  // Once someone ticks or unticks it, a changed query leaves it as they set it.
  const [freshSet, setFreshSet] = useState(false);
  const changed = canChange && query.trim() !== "" && query.trim() !== data.query.trim();
  const teach = useMutation(ModelService.method.teachAgain, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ color: "teal", message: t("It's learning from the newest rows now.") });
      onClose();
      await navigate({ to: "/training/$id", params: { id: res.jobId } });
    },
  });
  const edit = (q: string) => {
    setQuery(q);
    teach.reset();
    // A wrong query usually means the model learned wrong things too.
    if (!freshSet) setFresh(q.trim() !== "" && q.trim() !== data.query.trim());
  };

  const startEditing = () => { setEditing(true); if (builder) setQuery(""); };
  // choosing is before there is a new query: only the ways to make one show.
  const choosing = editing && builder && query.trim() === "";

  const intro = storage
    ? fresh
      ? t("It reads its files in storage now and learns from the newest rows from scratch, forgetting what it learned before.")
      : t("It reads its files in storage now and learns from the newest rows, carrying on from the model as it is.")
    : fresh
      ? t("It runs its database query now and learns from the newest rows from scratch, forgetting what it learned before.")
      : t("It runs its database query now and learns from the newest rows, carrying on from the model as it is.");

  return (
    <Modal opened={opened} onClose={onClose} title={<Text fw={700} size="lg">{editing ? (storage ? t("Change the path") : t("Change the query")) : t("Teach {name} again?", { name: m.name })}</Text>} size={editing && builder ? "xl" : "lg"} fullScreen={phone} centered radius="lg">
      <Stack gap="md">
        {!choosing && <Text size="sm">{intro}</Text>}
        {canChange && !editing && (
          <Text size="sm" c="dimmed">
            {storage ? t("Were the files it read the wrong ones?") : t("Was the query wrong?")}{" "}
            <Anchor component="button" type="button" size="sm" onClick={startEditing}>{storage ? t("Change the path") : t("Change the query")}</Anchor>
          </Text>
        )}
        {editing && builder && (
          <Stack gap="md">
            <QueryEditor
              connectionId={data.connectionId}
              label={t("Where its rows come from")}
              description={t("Build a new query, or write SQL starting from the one it reads now. The rows need the answer column {column}.", { column: data.answerColumn })}
              query={query}
              onQuery={edit}
              target={data.answerColumn}
              startSql={data.query}
              stacked
            />
            <Text size="xs" c="dimmed">{t("The rows it learned from before stay as they were. It reads the new query from now on, also when it keeps learning by itself.")}</Text>
          </Stack>
        )}
        {editing && !builder && (
          <Stack gap={6}>
            {storage ? (
              <TextInput
                label={t("Path in the bucket")}
                description={t("A CSV file, or a folder of them.")}
                value={query}
                onChange={(e) => edit(e.currentTarget.value)}
                ff="monospace"
              />
            ) : data.connectionId ? (
              <QueryEditor connectionId={data.connectionId} label={t("Where its rows come from")} query={query} onQuery={edit} target={data.answerColumn} compact />
            ) : (
              <Textarea
                label={t("Where its rows come from")}
                value={query}
                onChange={(e) => edit(e.currentTarget.value)}
                autosize
                minRows={4}
                maxRows={14}
                ff="monospace"
              />
            )}
            <Text size="xs" c="dimmed">
              {t("The rows need the answer column {column}. The rows it learned from before stay as they were, and it reads the new ones from now on, also when it keeps learning by itself.", { column: data.answerColumn })}
            </Text>
          </Stack>
        )}
        {!choosing && <Checkbox
          checked={fresh}
          onChange={(e) => { setFresh(e.currentTarget.checked); setFreshSet(true); }}
          label={t("Start from scratch")}
          description={t("For when the rows it learned from were wrong: it forgets what it learned instead of carrying on.")}
        />}
        {!choosing && <Text size="sm" c="dimmed">
          {fresh
            ? t("The result is a new version. It doesn't have to score as well as the version answering now, as that score came from the old rows. Earlier versions stay under Versions, where you can switch back or delete them. Apps keep using the same model.")
            : t("The result is a new version. It goes live only if it does at least as well as the version answering now; otherwise it's kept under Versions for you to choose. Apps keep using the same model.")}
        </Text>}
        {teach.error && <Alert color="red" icon={<IconAlertCircle />}>{message(teach.error)}</Alert>}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button
            leftSection={<IconRefresh size={18} />}
            loading={teach.isPending}
            disabled={query.trim() === ""}
            onClick={() => teach.mutate({ modelId: m.id, query: changed ? query.trim() : "", fresh })}
          >
            {changed ? (storage ? t("Teach from the new path") : t("Teach from the new query")) : t("Teach again")}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// WhereItReads is the model page's card for a model that reads a database
// or storage: the query or path it reads, for people who may change it,
// and a way to change it when it was wrong. A model taught from a history
// or orders shows the queries behind those, and one whose rows can't be
// changed says why.
export function WhereItReads({ model: m, canWrite }: { model: Model; canWrite: boolean }) {
  const { data } = useQuery(exampleFiles(m.id));
  const [open, setOpen] = useState(false);
  const { data: forecasts } = useQuery(listVisitForecasts);
  const run = useQuery({ ...getJob(m.jobId), enabled: m.jobId !== "" });
  if (!data || !forecasts || (m.jobId !== "" && run.isPending)) return null;
  // The run says what taught the model even when the model was renamed.
  const job = run.data?.job;
  const by = { id: m.jobId, name: job?.name || m.name, description: job?.description || m.description, forecastId: job?.forecastId ?? "" };
  const f = forecasts.forecasts.find((x) => x.chanceModelId === m.id || x.amountModelId === m.id) ?? (m.jobId ? forecastOf(by, forecasts.forecasts) : undefined);
  if (f) return <ForecastQueries f={f} canWrite={canWrite} modelId={m.id} />;
  if (data.renewable) return null;
  const through = taughtThrough(by.description);
  if (through) return (
    <Card withBorder padding="lg">
      <Group justify="space-between" align="flex-start" wrap="wrap" gap="sm">
        <div className="min-w-0 flex-1 basis-72">
          <Text fw={700} mb={4}>{t("Where it learns from")}</Text>
          <Text size="sm" c="dimmed">{through === "history"
            ? t("The history that taught this model was deleted, and its queries went with it. The model still answers, but it can't learn again. To use a new query, build the model again, then pick the new one in your solutions.")
            : t("The orders or forecast that taught this model were deleted, and their queries went with them. The model still answers, but it can't learn again.")}</Text>
        </div>
        {canWrite && through === "history" && <ButtonLink to="/models/build/history" leftSection={<IconRefresh size={18} />}>{t("Build it again")}</ButtonLink>}
      </Group>
    </Card>
  );
  if (data.source !== "database" && data.source !== "storage") return data.reason ? (
    <Card withBorder padding="lg">
      <Title order={2} mb={4}>{t("Where it learns from")}</Title>
      <Text size="sm" c="dimmed">{data.reason}</Text>
    </Card>
  ) : null;
  const storage = data.source === "storage";
  return (
    <Card withBorder padding="lg">
      <Group justify="space-between" align="flex-start" wrap="wrap" gap="sm" mb={data.query ? "sm" : 0}>
        <div className="min-w-0">
          <Text fw={700} mb={4}>{t("Where it learns from")}</Text>
          <Text size="sm" c="dimmed">
            {storage ? t("Files in storage. It reads them again by itself when keep learning is on.") : t("A database query. It fetches new rows by itself when keep learning is on.")}{" "}
            {m.jobId && <Link to="/training/$id" params={{ id: m.jobId }}>{t("Change how often")}</Link>}
          </Text>
        </div>
        {canWrite && data.query && (
          <Button variant="default" leftSection={<IconPencil size={18} />} onClick={() => setOpen(true)}>
            {storage ? t("Change the path") : t("Change the query")}
          </Button>
        )}
      </Group>
      {data.query && <QueryText text={data.query} connectionId={data.connectionId} storage={storage} />}
      {open && <TeachAgainDialog model={m} data={data} opened={open} onClose={() => setOpen(false)} change />}
    </Card>
  );
}
