import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Stack, Text, Textarea, TextInput } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconCode, IconFileUpload } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { ModelService } from "../../../api/gen/mimir/v1/model_pb";
import { allModelQueries, listArchitectures } from "../../../api/queries";
import { Acts, GoLine, More, Note, Page, Pane, Pick, Side, Tag } from "../../../components/kit";
import { Sending, useSending } from "../../../components/Sending";
import { bytes } from "../../../lib/format";
import type { Format } from "../../../lib/inspect";
import { readFile } from "../../../lib/read-file";
import { discard } from "../../../lib/upload";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/models/new")({
  // kind picks the model type to start on, such as "mim" or "language-model".
  validateSearch: z.object({ kind: z.string().optional() }),
  loader: ({ context }) => context.queryClient.ensureQueryData(listArchitectures),
  component: AddModel,
});

// A custom model's file is whatever its own code reads, so it is taken as
// it is (format "own"). The file is sent from disk when it is added.
type Picked = { file: File; format: Format | "own"; tensors?: number; parameters?: number };

// shapeOf reads "28" or "3 x 64 x 64" as a shape.
const shapeOf = (s: string) => {
  const parts = s.split(/[\s,x×*]+/).filter(Boolean).map(Number);
  return parts.length > 0 && parts.every((n) => Number.isInteger(n) && n > 0) ? parts.map(BigInt) : undefined;
};

// Model types that take a whole model, rather than the weights of one the
// server builds, also take ONNX and GGUF files, and ZIPs of Hugging Face
// model folders, and convert them.
const takes = (whole: boolean) => whole ? t(".mim, ONNX, GGUF or ZIP") : ".mim";

// first is the first sentence of a description, for the short list.
const first = (s: string) => { const i = s.search(/[.!?](\s|$)/); return i < 0 ? s : s.slice(0, i + 1); };

function AddModel() {
  const { data } = useSuspenseQuery(listArchitectures);
  const navigate = useNavigate();
  const { queryClient } = Route.useRouteContext();
  const { kind } = Route.useSearch();
  // Whole model files (Mimir Model, ONNX, GGUF) are what most people
  // upload; weights for a kind mimir teaches come after, folded away.
  // Search, speech to text and photo search models can be taught from
  // scratch, and uploaded whole too.
  const isWhole = (a: { trainable: boolean; input: string }) => !a.trainable || ["passages", "recording", "photos_words"].includes(a.input);
  const wholeKinds = data.architectures.filter(isWhole);
  const weightKinds = data.architectures.filter((a) => !isWhole(a));
  const [arch, setArch] = useState(data.architectures.find((a) => a.name === kind)?.name ?? wholeKinds[0]?.name ?? data.architectures[0]?.name ?? "");
  const [more, setMore] = useState(weightKinds.some((a) => a.name === kind));
  const [picked, setPicked] = useState<Picked>();
  const [fileError, setFileError] = useState<string>();
  const [reading, setReading] = useState(false);
  const send = useSending();
  const [sendError, setSendError] = useState<string>();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const picked0 = data.architectures.find((a) => a.name === arch);
  const custom = !!picked0?.custom;
  const whole = !picked0 || isWhole(picked0);
  const [shape, setShape] = useState("");
  const [labels, setLabels] = useState("");
  const labelList = labels.split("\n").map((l) => l.trim()).filter(Boolean);
  const specOk = !custom || (!!shapeOf(shape) && (picked0?.output === "number" || labelList.length >= 2));

  const create = useMutation(ModelService.method.createModel, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allModelQueries });
      notifications.show({ color: "teal", icon: <IconCheck size={18} />, message: t("{name} is ready.", { name: res.model?.name }) });
      await navigate({ to: "/try", search: { model: res.model?.id } });
    },
    onError: (_, sent) => { if (sent.upload) discard(sent.upload); },
  });

  async function pick(file: File) {
    setFileError(undefined);
    if (custom) {
      setPicked({ file, format: "own" });
      if (!name) setName(file.name.replace(/\.[^.]+$/, ""));
      return;
    }
    setReading(true);
    const r = await readFile(file);
    setReading(false);
    if ("error" in r) return setFileError(r.error);
    if (!r.inspection.ok) return setFileError(r.inspection.reason);
    if (r.inspection.format !== "mim" && !whole) {
      return setFileError(t("This model type takes a .mim file. To add {n1}.", { n1: r.inspection.format === "gguf" ? t("a GGUF language model, go back and pick Language model") : r.inspection.format === "zip" ? t("a Hugging Face model, go back and pick Speech to text or Photo search by words") : t("an ONNX model, go back and pick Mimir Model file") }));
    }
    setPicked({ file, ...r.inspection });
    if (!name) setName(file.name.replace(/\.(mim|onnx|gguf|zip)$/i, ""));
  }

  // add sends the file, then adds the model from it.
  async function add(p: Picked) {
    setSendError(undefined);
    let id: string | undefined;
    try {
      id = await send.run(p.file);
    } catch (err) {
      setSendError(message(err));
    }
    if (!id) return;
    create.mutate({ name, description, architecture: arch, upload: id, ...(custom ? { inputShape: shapeOf(shape), labels: labelList } : {}) });
  }
  const busy = !!send.sending || create.isPending;

  return (
    <Page title={t("Bring a model you already have")} crumbs={[{ label: t("Models"), to: "/models" }, { label: t("Upload a file") }]} intro={t("Three things: what it is, the file, and a name. Nothing is saved until the end.")}>
      <Side min={340}>
        <Pane grow={1} title={t("What does this model do?")} end={<Note tone="tip">{t("Not sure? Look at the end of the file name: .mim, .onnx, .gguf or .zip.")}</Note>}>
          <div role="radiogroup" aria-label={t("What does this model do?")} className="k-lines">
            {[...wholeKinds, ...(more ? weightKinds : [])].map((a) => (
              <Pick key={a.name} on={arch === a.name} onPick={() => { setArch(a.name); setPicked(undefined); setFileError(undefined); navigate({ to: "/models/new", search: { kind: a.name }, replace: true }); }}
                title={a.title} text={first(a.description)} right={a.custom ? <Tag>{t("Your own code")}</Tag> : undefined} />
            ))}
          </div>
          {weightKinds.length > 0 && (
            <More onClick={() => setMore(!more)}>
              {more ? t("Show fewer") : t("Only the weights of a model kind mimir teaches? Show {weightKinds} more", { weightKinds: weightKinds.length })}
            </More>
          )}
          <GoLine icon={<IconCode size={20} />} title={t("I will write it myself")} text={t("In Rust, for developers")} to={{ to: "/models/build/code" }} />
        </Pane>
        <Pane grow={1.2} title={picked0?.title ?? t("The file")} intro={picked0?.description ?? (whole || custom ? t("Upload the model") : t("Upload the weights"))}
>
          <Dropzone
            onDrop={(files) => files[0] && pick(files[0])}
            onReject={() => setFileError(t("Pick a single {whole} file.", { whole: takes(whole) }))}
            maxFiles={1}
            multiple={false}
            loading={reading}
            radius="lg"
          >
            <Stack align="center" gap={4} py="lg" className="pointer-events-none text-center">
              <IconFileUpload size={36} stroke={1.5} />
              <Text fw={600}>{t("Drop your {what} file here", { what: custom ? t("model's") : takes(whole) })}</Text>
              <Text size="sm" c="dimmed">{t("or click to choose one")}{custom ? t(". It is kept as it is, for your own code to read.") : whole && t(". ONNX and GGUF models become .mim files when you add them. For a Whisper or CLIP model from Hugging Face, ZIP its whole folder.")}</Text>
            </Stack>
          </Dropzone>
          {fileError && <Alert color="red" icon={<IconAlertCircle />}>{fileError}</Alert>}
          {picked && (
            <Alert color="teal" icon={<IconCheck />}>
              <span className="break-all">{picked.file.name}</span> · {bytes(picked.file.size)}
              {picked.parameters !== undefined
                ? t(" · {n1} numbers learned", { n1: picked.parameters.toLocaleString() })
                : picked.tensors !== undefined ? t(" · {n1} weight tables", { n1: picked.tensors.toLocaleString() }) : ""}
              {picked.format !== "mim" && picked.format !== "own" && t(" · becomes a .mim file when you add it")}
            </Alert>
          )}
          <TextInput label={t("Name")} required maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
          <Textarea label={t("Description")} description={t("Optional. What is it for?")} maxLength={500} autosize minRows={2} value={description} onChange={(e) => setDescription(e.currentTarget.value)} />
          {custom && (
            <>
              <TextInput label={t("How many numbers it reads")} description={t("One example, like 12, or 3 x 64 x 64 for a photo")} required value={shape} onChange={(e) => setShape(e.currentTarget.value)} error={shape && !shapeOf(shape) ? t("Whole numbers above 0, like 12 or 3 x 64 x 64") : undefined} />
              {picked0?.output !== "number" && (
                <Textarea label={picked0?.output === "ranked" ? t("The items it ranks") : t("The answers it picks from")} description={t("One per line, in the order your code scores them")} required autosize minRows={3} maxRows={10} value={labels} onChange={(e) => setLabels(e.currentTarget.value)} />
              )}
            </>
          )}
          {send.sending && <Sending sending={send.sending} onStop={send.stop} />}
          {create.isPending && <Text size="sm" c="dimmed">{picked && picked.format !== "mim" && picked.format !== "own" ? t("Converting and checking the model…") : t("Checking the model…")}</Text>}
          {(sendError ?? create.error) && <Alert color="red" icon={<IconAlertCircle />}>{sendError ?? message(create.error)}</Alert>}
          <div>
            <Acts>
              <Button loading={busy} disabled={!name.trim() || !picked || !specOk} onClick={() => picked && add(picked)}>{t("Add model")}</Button>
            </Acts>
            <Text size="sm" c="dimmed" mt="xs">{!picked ? t("Pick the file first.") : !name.trim() ? t("Give it a name first.") : t("mimir checks the file before it adds it.")}</Text>
          </div>
        </Pane>
      </Side>
    </Page>
  );
}
