import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, Card, Checkbox, Group, Loader, Modal, Radio, Stack, Text, Title } from "@mantine/core";
import { Dropzone, type FileWithPath } from "@mantine/dropzone";
import { useMediaQuery } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconAlertTriangle, IconBell, IconCircleCheck, IconFileSpreadsheet, IconFileUpload, IconInfoCircle, IconShieldCheck, IconUpload } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { type ReactNode, useState } from "react";

import { message } from "../api/client";
import { FileUse, type Model, type Renewal } from "../api/gen/mimir/v1/model_pb";
import { DatasetKind, DatasetService, JobStatus, type ExampleFile, type RenewCheck } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, allModelQueries, allTrainingQueries, exampleFiles } from "../api/queries";
import { ago } from "../lib/format";
import { count } from "../lib/templates";
import { score } from "../lib/training";
import { discard } from "../lib/upload";
import { Switcher } from "./kit";
import { t } from "../i18n";
import { CodeBlock } from "./CodeBlock";
import { DataCheck } from "./DataCheck";
import { ButtonLink } from "./links";
import { Sending, useSending } from "./Sending";
import { Shrinking, usePacking } from "./Shrinking";

const archive = (k: DatasetKind) => k === DatasetKind.PHOTOS || k === DatasetKind.PHOTO_TABLE || k === DatasetKind.SOUNDS || k === DatasetKind.BOXES;

// examples counts examples of a kind with their word: rows, photos or sounds.
const examples = (n: bigint, k: DatasetKind) => (k === DatasetKind.SOUNDS ? count(n, "sound") : archive(k) ? count(n, "photo") : count(n, "row"));

const useWords: Record<FileUse, string> = {
  [FileUse.UNSPECIFIED]: "",
  [FileUse.REPLACE]: t("Replaced the examples"),
  [FileUse.ADD]: t("Added to the examples"),
};

// renewChoices are how often a newer file can be expected.
export const renewChoices = [
  { value: "0", label: t("No set time") },
  { value: String(7 * 86400), label: t("Every week") },
  { value: String(30 * 86400), label: t("Every month") },
  { value: String(91 * 86400), label: t("Every 3 months") },
];

// renewWord says how often a newer file comes, in words.
function renewWord(seconds: bigint) {
  const c = renewChoices.find((c) => c.value === String(seconds));
  if (c && seconds > 0n) return c.label.toLowerCase();
  const days = Math.round(Number(seconds) / 86400);
  return t("every {days} days", { days });
}

// Mark is a line of the "what changed" list.
function Mark({ tone, children }: { tone: "ok" | "warn" | "info"; children: ReactNode }) {
  const icon = tone === "ok" ? <IconCircleCheck size={20} color="var(--mantine-color-teal-7)" /> : tone === "warn" ? <IconAlertTriangle size={20} color="var(--mantine-color-orange-7)" /> : <IconInfoCircle size={20} color="var(--mantine-color-blue-7)" />;
  return (
    <Group wrap="nowrap" align="flex-start" gap="sm">
      <span className="mt-0.5 shrink-0" aria-hidden="true">{icon}</span>
      <div className="min-w-0 text-sm">{children}</div>
    </Group>
  );
}

// Changes lists what a newer file changes, in plain words.
function Changes({ check: c, kind }: { check: RenewCheck; kind: DatasetKind }) {
  const more = c.rows - c.previousRows;
  return (
    <Stack gap="xs">
      <Mark tone="ok">
        <b>{examples(c.rows, kind)}</b>{" "}
        {more > 0n ? t("in this file, {n} more than the examples have now.", { n: more.toLocaleString() }) : more < 0n ? t("in this file, {n} fewer than the examples have now.", { n: (-more).toLocaleString() }) : t("in this file, as many as the examples have now.")}
        {c.overlapRows > 0n && <>{" "}<Text span c="dimmed" size="sm">{t("{n} of them are already in the examples.", { n: c.overlapRows.toLocaleString() })}</Text></>}
      </Mark>
      {!archive(kind) && c.addedColumns.length === 0 && c.removedColumns.length === 0 && (
        <Mark tone="ok">{t("The same {n} columns, and the answer column {column} is there.", { n: c.columns, column: c.answerColumn })}</Mark>
      )}
      {(c.addedColumns.length > 0 || c.removedColumns.length > 0) && (
        <Mark tone="warn">
          {c.addedColumns.length > 0 && <>{t("New columns: {names}.", { names: c.addedColumns.join(", ") })}{" "}</>}
          {c.removedColumns.length > 0 && <>{t("Gone: {names}.", { names: c.removedColumns.join(", ") })}{" "}</>}
          {t("It learns from scratch on these columns rather than carrying on, and apps that ask the model need to send the new columns from now on.")}
        </Mark>
      )}
      {c.newAnswers.length > 0 && (
        <Mark tone="warn">{t("New answers: {names}. It learns from scratch so it can give them too.", { names: c.newAnswers.join(", ") })}</Mark>
      )}
      {c.fewerRows && (
        <Mark tone="warn">{archive(kind)
          ? t("Replacing keeps {n} examples where it had {was}. If this ZIP only has the newest ones, upload one with all of them, old and new.", { n: c.learnRows.toLocaleString(), was: c.previousRows.toLocaleString() })
          : t("Replacing keeps {n} examples where it had {was}. If this file only has the newest rows, choose Add instead.", { n: c.learnRows.toLocaleString(), was: c.previousRows.toLocaleString() })}</Mark>
      )}
      {c.duplicates > 0n && (
        <Mark tone="info">{t("{n} rows are exactly the same as rows already in the examples, so they're added once.", { n: c.duplicates.toLocaleString() })}</Mark>
      )}
    </Stack>
  );
}

// Picked is a newer file, as it is sent, and its id on the server, which is
// empty while it isn't there.
type Picked = { name: string; file: Blob; upload: string };

// RenewDialog takes a newer file of a model's examples, shows what
// changed, and starts a pass that carries on from the model.
export function RenewDialog({ model: m, kind, opened, onClose }: { model: Model; kind: DatasetKind; opened: boolean; onClose: () => void }) {
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [file, setFile] = useState<Picked>();
  const [use, setUse] = useState<FileUse>(FileUse.UNSPECIFIED);
  const [fresh, setFresh] = useState(false);
  const [pickError, setPickError] = useState("");
  const pack = usePacking();
  const way = useSending();
  const check = useMutation(DatasetService.method.renewExamples);
  const send = useMutation(DatasetService.method.renewExamples, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allTrainingQueries });
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({
        color: "teal",
        message: res.afterRunning ? t("Your file is saved. It learns from it right after the pass that's running now.") : t("It's learning from the newer file now."),
      });
      close();
      if (res.job) await navigate({ to: "/training/$id", params: { id: res.job.id } });
    },
    onError: (_, sent) => { if (sent.upload) discard(sent.upload); },
  });
  const drop = () => { pack.stop(); way.stop(); if (file?.upload) discard(file.upload); };
  const close = () => { drop(); setFile(undefined); setUse(FileUse.UNSPECIFIED); setFresh(false); setPickError(""); check.reset(); send.reset(); onClose(); };
  const zip = archive(kind);

  // there sends a file that isn't on the server, and does the rest with it.
  const there = async (f: Picked, rest: (f: Picked) => void) => {
    setPickError("");
    try {
      const upload = f.upload || await way.run(f.file);
      if (!upload) return;
      const sent = { ...f, upload };
      setFile(sent);
      rest(sent);
    } catch (err) { setPickError(message(err)); }
  };
  const look = (f: Picked, u: FileUse) => there(f, ({ name, upload }) => check.mutate({ modelId: m.id, upload, fileName: name, use: u, checkOnly: true }));
  const pick = async (files: FileWithPath[]) => {
    const f = files[0];
    if (!f) return;
    drop();
    setPickError("");
    setFile({ name: f.name, file: f, upload: "" });
    setUse(FileUse.UNSPECIFIED);
    check.reset();
    send.reset();
    try {
      const made = zip ? await pack.run([f], kind === DatasetKind.PHOTOS || kind === DatasetKind.PHOTO_TABLE) : { file: f };
      if (made) await look({ name: f.name, file: made.file, upload: "" }, FileUse.UNSPECIFIED);
    } catch (err) { setPickError(message(err)); }
  };
  const c = check.data?.check;
  const chosen = use === FileUse.UNSPECIFIED ? (c?.use ?? FileUse.REPLACE) : use;
  const choose = (v: string) => {
    const u = Number(v) as FileUse;
    setUse(u);
    if (file) void look(file, u);
  };
  const learn = (f: Picked) => there(f, ({ name, upload }) => {
    // It is used up now, whatever becomes of it.
    setFile({ ...f, upload: "" });
    send.mutate({ modelId: m.id, upload, fileName: name, use: chosen, fresh });
  });
  const error = send.error ?? check.error;

  return (
    <Modal opened={opened} onClose={close} title={<Text fw={700} size="lg">{t("Learn from a newer file")}</Text>} size="lg" fullScreen={phone} radius="lg">
      <Stack gap="md">
        <Text size="sm" c="dimmed">{t("{name} keeps learning from it. Apps keep using the same model.", { name: m.name })}</Text>
        <Dropzone
          onDrop={pick}
          onReject={() => setPickError(zip ? t("Pick a .zip file.") : t("Pick a single .csv file."))}
          maxFiles={1}
          multiple={false}
          accept={zip ? ["application/zip", ".zip"] : ["text/csv", ".csv", "text/plain"]}
          radius="md"
        >
          <Group gap="sm" py="xs" wrap="nowrap" className="pointer-events-none">
            <IconFileSpreadsheet size={26} className="shrink-0" />
            <div className="min-w-0">
              <Text fw={600} truncate>{file ? file.name : zip ? t("Drop the newer .zip file here") : t("Drop the newer .csv file here")}</Text>
              <Text size="sm" c="dimmed">{file ? t("Click to choose another") : t("or click to choose one")}</Text>
            </div>
          </Group>
        </Dropzone>
        {pickError && <Alert color="red" icon={<IconAlertCircle />}>{pickError}</Alert>}
        {pack.packing && <Shrinking packing={pack.packing} onStop={pack.stop} onKeep={pack.keep} />}
        {way.sending && <Sending sending={way.sending} onStop={way.stop} />}
        {check.isPending && <Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Checking what changed…")}</Text></Group>}
        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        {c && !check.isPending && (
          <>
            <div>
              <Text fw={650} mb="xs">{c.previousFileName ? t("What changed since {name}", { name: c.previousFileName }) : t("What changed since the last file")}</Text>
              <Changes check={c} kind={kind} />
            </div>
            <div>
              <Text fw={650} mb="xs">{t("How should it use this file?")}</Text>
              <Radio.Group value={String(chosen)} onChange={choose}>
                <Stack gap="xs">
                  <Radio.Card value={String(FileUse.REPLACE)} radius="md" p="md">
                    <Group wrap="nowrap" align="flex-start">
                      <Radio.Indicator />
                      <div>
                        <Group gap="xs"><Text fw={600}>{t("Replace the examples")}</Text>{c.suggested === FileUse.REPLACE && <Badge color="teal" variant="light">{t("Suggested")}</Badge>}</Group>
                        <Text size="sm" c="dimmed">{t("This file has everything. Rows that are gone from it are forgotten.")}</Text>
                      </div>
                    </Group>
                  </Radio.Card>
                  <Radio.Card value={String(FileUse.ADD)} radius="md" p="md" disabled={zip || !c.canAdd}>
                    <Group wrap="nowrap" align="flex-start">
                      <Radio.Indicator disabled={zip || !c.canAdd} />
                      <div>
                        <Group gap="xs"><Text fw={600}>{t("Add to the examples")}</Text>{c.suggested === FileUse.ADD && <Badge color="teal" variant="light">{t("Suggested")}</Badge>}</Group>
                        <Text size="sm" c="dimmed">
                          {zip ? t("Photos and sounds can only be replaced. Upload a ZIP with all of them, old and new.")
                            : !c.canAdd ? t("Adding needs the same columns as the examples.")
                            : t("This file only has the newest rows. It learns from the {n} it has plus these.", { n: c.previousRows.toLocaleString() })}
                        </Text>
                      </div>
                    </Group>
                  </Radio.Card>
                </Stack>
              </Radio.Group>
              {!zip && c.canAdd && (
                <Text size="xs" c="dimmed" mt={6}>
                  {c.suggested === FileUse.ADD ? t("Suggested because few of these rows were in the examples.") : t("Suggested because most rows were in the examples too.")}
                </Text>
              )}
            </div>
            {c.dataCheck && c.dataCheck.notes.some((n) => n.level !== "ok") && <DataCheck check={c.dataCheck} photos={zip && kind !== DatasetKind.SOUNDS} sounds={kind === DatasetKind.SOUNDS} />}
            <Checkbox
              checked={fresh}
              onChange={(e) => setFresh(e.currentTarget.checked)}
              label={t("Start from scratch")}
              description={t("For when the examples it learned from were wrong: it forgets what it learned instead of carrying on.")}
            />
            <Alert color="blue" variant="light" icon={<IconShieldCheck />}>
              {fresh
                ? t("It learns from {n} examples from scratch, on the same settings as before. It doesn't have to score as well as the version answering now, as that score came from the old examples. Earlier versions stay under Versions, where you can switch back or delete them.", { n: c.learnRows.toLocaleString() })
                : c.relearns
                ? t("It learns from {n} examples from scratch, on the same settings as before. It goes live only if it does at least as well as the version answering now; otherwise it's kept as a version you can choose.", { n: c.learnRows.toLocaleString() })
                : t("It carries on from the model as it is now, with {n} examples and the same settings. The new pass goes live only if it does at least as well as the version answering now, on examples kept aside. Otherwise it's kept as a version you can choose.", { n: c.learnRows.toLocaleString() })}
            </Alert>
          </>
        )}
        <Group justify="space-between" mt="xs">
          <Button variant="subtle" color="gray" onClick={close}>{t("Cancel")}</Button>
          <Button
            leftSection={<IconFileUpload size={18} />}
            disabled={!file || !c || check.isPending || !!way.sending}
            loading={send.isPending}
            onClick={() => file && void learn(file)}
          >
            {t("Keep learning from it")}
          </Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// due says when the next file is due, or that it is late.
function due(r: Renewal | undefined) {
  if (!r?.dueTime) return null;
  return r.late ? { tone: "orange", text: t("The newer file is late") } : { tone: "teal", text: t("A newer file is due {when}", { when: ago(r.dueTime) }) };
}

// RenewalPill is the header badge of a model that expects newer files.
export function RenewalPill({ modelId }: { modelId: string }) {
  const { data } = useQuery(exampleFiles(modelId));
  const d = due(data?.renewal);
  if (!data?.renewable || !d || !data.renewal?.late) return null;
  return <Badge color="orange" variant="light" radius="xl" leftSection={<IconBell size={12} />}>{d.text}</Badge>;
}

// outcome is what a renewed pass's note says beyond the file it learned
// from, which the card already names.
const outcome = (note?: string) => note?.replace(/^Learned from .+? \((replaced|added to) the examples\)\.\s*/, "") ?? "";

// fileLine sums up one file the model learned from.
function fileLine(f: ExampleFile, kind: DatasetKind) {
  const parts = [ago(f.createTime), f.id ? useWords[f.use] : t("First file"), examples(f.rows, kind)];
  if (f.createdBy) parts.push(f.createdBy);
  return parts.filter(Boolean).join(" · ");
}

// fileStatus is the badge of how a file's pass went.
function fileStatus(f: ExampleFile, number: boolean) {
  if (f.jobStatus === JobStatus.QUEUED || f.jobStatus === JobStatus.RUNNING) return <Badge color="violet" variant="light">{t("Learning")}</Badge>;
  if (f.jobStatus === JobStatus.FAILED) return <Badge color="red" variant="light">{t("Stopped")}</Badge>;
  if (f.jobStatus === JobStatus.CANCELLED) return <Badge color="gray" variant="light">{t("Skipped")}</Badge>;
  if (f.versionNumber === 0) return null;
  const s = f.accuracy > 0 ? ` · ${score(f.accuracy, number)}` : "";
  return f.live
    ? <Badge color="teal" variant="light">{t("Live, version {n}", { n: f.versionNumber })}{s}</Badge>
    : <Badge color="gray" variant="light">{t("Version {n}", { n: f.versionNumber })}{s}</Badge>;
}

// WhereItLearns is the model page's card on what it learns from: for a
// model taught from an uploaded file, every file so far and a way to give
// it a newer one.
export function WhereItLearns({ model: m, number, canWrite }: { model: Model; number: boolean; canWrite: boolean }) {
  const { data } = useQuery(exampleFiles(m.id));
  const [open, setOpen] = useState(false);
  if (!data) return null;
  // A database or storage has its own card, WhereItReads.
  if (!data.renewable) return null;
  const files = data.files;
  const d = due(data.renewal);
  const every = data.renewal?.everySeconds ?? 0n;
  return (
    <Card withBorder padding="lg">
      <Group justify="space-between" align="flex-start" wrap="wrap" gap="sm" mb="sm">
        <div>
          <Text fw={700}>{t("Where it learns from")}</Text>
          <Text size="sm" c="dimmed">{t("A file you upload. When a newer version comes, give it here and the same model keeps learning.")}</Text>
        </div>
        {canWrite && <Button leftSection={<IconUpload size={18} />} onClick={() => setOpen(true)}>{t("Upload a newer file")}</Button>}
      </Group>
      {d && (
        <Alert color={d.tone} variant="light" icon={<IconBell />} mb="sm">
          {d.text}.{" "}{t("A new file comes {every}.", { every: renewWord(every) })}{" "}
          {canWrite && <Link to="/models/$id" params={{ id: m.id }} search={{ tab: "settings" }}>{t("Change")}</Link>}
        </Alert>
      )}
      {!d && canWrite && (
        <Text size="sm" c="dimmed" mb="sm">
          {t("Does a newer file come every week or month?")}{" "}
          <Link to="/models/$id" params={{ id: m.id }} search={{ tab: "settings" }}>{t("Set a reminder, or send it from your systems")}</Link>
        </Text>
      )}
      <Text size="xs" fw={700} c="dimmed" tt="uppercase" mb={4}>{t("Files so far")}</Text>
      <Stack gap={0}>
        {files.map((f) => (
          <Group key={f.id || "first"} justify="space-between" wrap="wrap" gap="xs" className="border-t border-[var(--mantine-color-default-border)] py-2">
            <div className="min-w-0">
              <Text fw={600} truncate>{f.fileName || t("The first examples")}</Text>
              <Text size="xs" c="dimmed">
                {fileLine(f, data.kind)}
                {f.jobId && <> · <Link to="/training/$id" params={{ id: f.jobId }}>{t("how it learned")}</Link></>}
              </Text>
              {f.id && outcome(f.note) && f.jobStatus === JobStatus.SUCCEEDED && <Text size="xs" c="dimmed">{outcome(f.note)}</Text>}
            </div>
            {fileStatus(f, number)}
          </Group>
        ))}
      </Stack>
      {open && <RenewDialog model={m} kind={data.kind} opened={open} onClose={() => setOpen(false)} />}
    </Card>
  );
}

// RunNewerFile is the run page's card for a run that learned from an
// uploaded file: how it went, if it learned from a newer one, and a way to
// give the model the next.
export function RunNewerFile({ model: m, file, kind, canWrite, note, firstRun }: { model?: Model; file?: ExampleFile; kind: DatasetKind; canWrite: boolean; note?: string; firstRun?: string }) {
  const [open, setOpen] = useState(false);
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group gap="sm" wrap="nowrap" align="flex-start">
        <IconFileUpload size={22} className="mt-0.5 shrink-0" />
        <div className="min-w-0 flex-1">
          <Text fw={600}>{file ? t("Learned from a newer file: {name}", { name: file.fileName }) : t("Keep it learning from a newer file")}</Text>
          <Text size="sm" c="dimmed">
            {file
              ? t("{how}, with {n} examples. It carries on from the model, and goes live only if it does at least as well as the version answering then.", { how: useWords[file.use], n: file.rows.toLocaleString() })
              : t("This model learned from a file you uploaded. When a newer version of the file comes, upload it here: the same model carries on learning, and apps keep using it without any change. It goes live only if it scores at least as well as now.")}
          </Text>
          {file && outcome(note) && <Text size="sm" mt={4}>{outcome(note)}</Text>}
          {firstRun && <Text size="sm" mt={4}><Link to="/training/$id" params={{ id: firstRun }}>{t("See the first run")}</Link></Text>}
          {m && canWrite && (
            <Group gap="xs" mt="sm" wrap="wrap">
              <Button leftSection={<IconUpload size={18} />} onClick={() => setOpen(true)}>{file ? t("Upload another file") : t("Upload a newer file")}</Button>
              <ButtonLink variant="default" leftSection={<IconBell size={18} />} to="/models/$id" params={{ id: m.id }} search={{ tab: "settings" }}>{t("Remind me when it's due")}</ButtonLink>
            </Group>
          )}
        </div>
      </Group>
      {m && open && <RenewDialog model={m} kind={kind} opened={open} onClose={() => setOpen(false)} />}
    </Card>
  );
}

// RenewalSettings sets when a newer file is expected and how a file sent
// from another system uses its rows, and shows how to send one.
export function RenewalSettings({ model: m, canWrite }: { model: Model; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const { data } = useQuery(exampleFiles(m.id));
  const set = useMutation(DatasetService.method.setRenewal, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      notifications.show({ color: "teal", message: t("Saved.") });
    },
  });
  if (!data?.renewable) return null;
  const every = String(m.renewal?.everySeconds ?? 0n);
  const use = m.renewal?.use ?? FileUse.UNSPECIFIED;
  const zip = archive(data.kind);
  const curl = `curl ${location.origin}/api/models/${m.id}/examples \\
  -H "Authorization: Bearer $MIMIR_API_KEY" \\
  -F file=@${zip ? "examples.zip" : "examples.csv"}${zip ? "" : " -F use=replace"}`;
  return (
    <Card withBorder padding="lg">
      <Title order={2} mb={4}>{t("Newer files")}</Title>
      <Text size="sm" c="dimmed" mb="md">{t("How newer versions of the file it learned from reach this model.")}</Text>
      <Stack gap="md">
        <div>
          <Text size="sm" fw={600} mb={6}>{t("A new file comes")}</Text>
          {canWrite && !set.isPending
            ? <Switcher label={t("A new file comes")} value={renewChoices.some((c) => c.value === every) ? every : "0"} data={renewChoices} onChange={(v) => set.mutate({ modelId: m.id, everySeconds: BigInt(v), use })} />
            : <Text size="sm">{renewChoices.find((c) => c.value === every)?.label ?? renewChoices[0]?.label}</Text>}
          <Text size="xs" c="dimmed" mt={6}>{t("If no file comes within 2 days after it's due, the model's page says so, and webhooks get model.file_due once.")}</Text>
        </div>
        {!zip && (
          <div>
            <Text size="sm" fw={600} mb={6}>{t("How a file sent from your systems is used")}</Text>
            <Switcher label={t("How a file sent from your systems is used")}
              value={String(use === FileUse.UNSPECIFIED ? FileUse.REPLACE : use)}
              data={[{ value: String(FileUse.REPLACE), label: t("Replace the examples") }, { value: String(FileUse.ADD), label: t("Add to the examples") }]}
              onChange={(v) => canWrite && !set.isPending && set.mutate({ modelId: m.id, everySeconds: BigInt(every), use: Number(v) as FileUse })}
            />
            <Text size="xs" c="dimmed" mt={6}>{t("On this page you choose each time. A file sent with use=replace or use=add says for itself.")}</Text>
          </div>
        )}
        {set.error && <Alert color="red" icon={<IconAlertCircle />}>{message(set.error)}</Alert>}
        <div>
          <Text size="sm" fw={600} mb={4}>{t("Send it from your systems")}</Text>
          <Text size="sm" c="dimmed" mb="xs">{t("For exports that run on a schedule. Use an API key that can teach models. It answers with the run it started, or with the same plain message this page shows, such as when it's the same file as last time.")}</Text>
          <CodeBlock code={curl} />
          <Text size="xs" c="dimmed" mt={6}>{t("Already putting the file in Cloudflare R2 or S3? Teach a model from storage instead: it reads the file again on a schedule and keeps learning by itself.")}</Text>
        </div>
      </Stack>
    </Card>
  );
}
