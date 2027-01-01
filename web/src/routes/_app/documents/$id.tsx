import { Code, ConnectError, createClient } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Badge, Button, Card, Group, Loader, Modal, Popover, ScrollArea, Select, Stack, Text, Textarea, TextInput, Tooltip,
} from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconArrowUp, IconFileText, IconMessagePlus, IconMicrophone, IconPlayerStopFilled, IconSettings, IconTrash } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";

import { message, transport } from "../../../api/client";
import { DocumentService, type Collection, type Document, type Passage } from "../../../api/gen/mimir/v1/document_pb";
import { JobStatus } from "../../../api/gen/mimir/v1/training_pb";
import { allDocumentQueries, getCollection, listModels, whoAmI } from "../../../api/queries";
import { HowItWorks } from "../../../components/HowItWorks";
import { Page } from "../../../components/Page";
import { PhotoCollection } from "../../../components/PhotoCollection";
import { ago, bytes } from "../../../lib/format";
import {
  at, cited, convertedRecordingTypes, documentStatus, documentTypes, isRecording, maxDocumentBytes, needsConverting, readable, reading, recordingTypes,
} from "../../../lib/documents";
import { clock, toSpeech } from "../../../lib/media";
import { t } from "../../../i18n";

const documents = createClient(DocumentService, transport);

export const Route = createFileRoute("/_app/documents/$id")({
  loader: ({ context, params }) => Promise.all([
    context.queryClient.ensureQueryData(getCollection(params.id)),
    context.queryClient.ensureQueryData(listModels),
  ]),
  errorComponent: ({ error }) => (
    <Alert color="red" icon={<IconAlertCircle />} className="mx-auto max-w-5xl">
      {message(error)} <Link to="/documents">{t("Back to your documents")}</Link>
    </Alert>
  ),
  component: CollectionPage,
});

function CollectionPage() {
  const { id } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  const { data } = useSuspenseQuery({
    ...getCollection(id),
    // The longer the list, the more there is to send, so it is asked less often.
    refetchInterval: ({ state: { data } }) => (data?.documents.some(reading) ? Math.max(1500, 3 * data.documents.length) : false),
  });
  const c = data.collection!;
  const photos = c.kind === "photos";
  const listens = c.speechModelId !== "";
  const [editing, setEditing] = useState(false);
  const [transcript, setTranscript] = useState<Document>();
  const [uploading, setUploading] = useState(0);
  const refresh = () => queryClient.invalidateQueries({ queryKey: allDocumentQueries });
  const remove = useMutation(DocumentService.method.deleteCollection, {
    onSuccess: async () => {
      await navigate({ to: "/documents" });
      queryClient.removeQueries({ queryKey: getCollection(id).queryKey });
      await refresh();
      notifications.show({ message: t("{name} was deleted.", { name: c.name }) });
    },
  });
  const removeDoc = useMutation(DocumentService.method.deleteDocument, { onSuccess: refresh });

  const add = async (files: File[]) => {
    setUploading((n) => n + files.length);
    for (const f of files) {
      try {
        // A recording the server can't read is turned into a WAV file
        // here, by the browser, at the 16 kHz the speech models hear.
        if (needsConverting(f.name)) {
          const rec = await toSpeech(f).catch(() => { throw new Error(t("This browser can't play {name}, so it can't be written down.", { name: f.name })); });
          await documents.addDocument({ collectionId: id, name: f.name.replace(/\.[^.]+$/, ".wav"), data: rec.wav });
          continue;
        }
        await documents.addDocument({ collectionId: id, name: f.name, data: new Uint8Array(await f.arrayBuffer()) });
      } catch (err) {
        notifications.show({ color: "red", message: `${f.name}: ${message(err)}` });
      } finally {
        setUploading((n) => n - 1);
        await refresh();
      }
    }
  };

  return (
    <Page
      title={c.name}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Ask your documents"), to: "/documents" }, { label: c.name }]}
      intro={photos
        ? t("{photos} · found by {model}", { photos: c.documents === 1 ? t("1 photo") : t("{n} photos", { n: c.documents }), model: c.embeddingModelName || t("a deleted model") })
        : <>{c.documents} {c.documents === 1 ? "document" : "documents"}{" "}{t("· answered by")}{" "}{c.languageModelName || t("a deleted model")}{listens && <>{" "}{t("· recordings written down by {model}", { model: c.speechModelName || t("a deleted model") })}</>}{" "}{t("· apps ask it as")}{" "}<Text span ff="monospace" fz="inherit">{c.apiName}</Text></>}
      actions={(
        <Group gap="xs">
          <HowItWorks kind="documents" />
          {canWrite && <>
          <Button variant="default" leftSection={<IconSettings size={18} />} onClick={() => setEditing(true)}>{t("Settings")}</Button>
          <Button variant="subtle" color="red" leftSection={<IconTrash size={16} />} loading={remove.isPending}
            onClick={() => window.confirm(t("Delete {name} and its {n} documents?", { name: c.name, n: c.documents })) && remove.mutate({ id })}>{t("Delete")}</Button>
          </>}
        </Group>
      )}
    >
      {(remove.error ?? removeDoc.error) && <Alert color="red" icon={<IconAlertCircle />}>{message(remove.error ?? removeDoc.error)}</Alert>}
      {photos ? <PhotoCollection collection={c} documents={data.documents} canWrite={canWrite} /> : (
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,1.5fr)_minmax(0,1fr)]">
        <Ask collection={c} empty={c.passages === 0n} />
        <Card withBorder padding="lg">
            <Group justify="space-between" mb="xs">
              <Text fw={650}>{t("Documents")}</Text>
              <Text size="sm" c="dimmed">{data.documents.length}</Text>
            </Group>
            {canWrite && (
              <Dropzone mb="sm" maxSize={maxDocumentBytes} loading={uploading > 0}
                accept={{
                  "text/plain": documentTypes, "text/markdown": [".md"], "text/html": [".html", ".htm"], "application/pdf": [".pdf"], "application/vnd.openxmlformats-officedocument.wordprocessingml.document": [".docx"],
                  ...(listens ? { "audio/*": [...recordingTypes, ...convertedRecordingTypes] } : {}),
                }}
                onDrop={(files) => void add(files.filter((f) => readable(f.name) || (listens && isRecording(f.name))))}
                onReject={(rs) => notifications.show({ color: "red", message: listens
                  ? t("{n1}: add PDF, Word, Markdown, web page, text or recording files of up to 64 MB.", { n1: rs.map((r) => r.file.name).join(", ") })
                  : t("{n1}: add PDF, Word, Markdown, web page or text files of up to 64 MB.", { n1: rs.map((r) => r.file.name).join(", ") }) })}>
                <Stack align="center" gap={2} py="sm" className="pointer-events-none">
                  <IconFileText size={28} stroke={1.5} />
                  <Text fw={600} size="sm">{t("Drop files here, or click to choose")}</Text>
                  <Text size="xs" c="dimmed">{listens ? t("PDF, Word, Markdown, web pages, text or recordings, up to 64 MB each") : t("PDF, Word, Markdown, web pages or text, up to 64 MB each")}</Text>
                </Stack>
              </Dropzone>
            )}
            {data.documents.length === 0 ? (
              <Text size="sm" c="dimmed">{t("No documents yet.")}</Text>
            ) : (
              <div className="row-list">
                {data.documents.map((d) => (
                  <Group key={d.id} justify="space-between" wrap="nowrap" gap="sm" py={8}>
                    {d.kind === "audio"
                      ? <IconMicrophone size={18} stroke={1.6} className="shrink-0 opacity-60" />
                      : <IconFileText size={18} stroke={1.6} className="shrink-0 opacity-60" />}
                    <div className="min-w-0 flex-1">
                      {d.kind === "audio" && d.status === JobStatus.SUCCEEDED
                        ? <Text size="sm" fw={500} truncate component="button" className="block max-w-full cursor-pointer text-left hover:underline" onClick={() => setTranscript(d)}>{d.name}</Text>
                        : <Text size="sm" fw={500} truncate>{d.name}</Text>}
                      <Text size="xs" c={d.error ? "red" : "dimmed"} lineClamp={2}>
                        {d.error || t("{d} · {bytes} · added {createTime}", { d: documentStatus(d), bytes: bytes(d.bytes), createTime: ago(d.createTime) })}
                      </Text>
                    </div>
                    {reading(d)
                      ? <Loader size="xs" />
                      : canWrite && (
                        <ActionIcon variant="subtle" color="gray" aria-label={t("Delete {name}", { name: d.name })} onClick={() => removeDoc.mutate({ id: d.id })}>
                          <IconTrash size={16} />
                        </ActionIcon>
                      )}
                  </Group>
                ))}
              </div>
            )}
        </Card>
      </div>
      )}
      <Settings collection={c} open={editing} onClose={() => setEditing(false)} />
      {transcript && <Transcript document={transcript} onClose={() => setTranscript(undefined)} />}
    </Page>
  );
}

type Turn = { role: "user" | "assistant"; content: string; sources?: Passage[]; note?: string };

// Ask is a chat with the collection, kept until the page is left.
function Ask({ collection, empty }: { collection: Collection; empty: boolean }) {
  const [turns, setTurns] = useState<Turn[]>([]);
  const [draft, setDraft] = useState("");
  const [writing, setWriting] = useState(false);
  const [error, setError] = useState<string>();
  const stop = useRef<AbortController | null>(null);
  const bottom = useRef<HTMLDivElement>(null);
  useEffect(() => { bottom.current?.scrollIntoView({ block: "end" }); }, [turns]);
  useEffect(() => () => stop.current?.abort(), []);

  const send = async () => {
    const q = draft.trim();
    if (!q || writing) return;
    const asked: Turn[] = [...turns, { role: "user", content: q }];
    setDraft("");
    setError(undefined);
    setWriting(true);
    const ctl = new AbortController();
    stop.current = ctl;
    let answer: Turn = { role: "assistant", content: "" };
    setTurns([...asked, answer]);
    try {
      for await (const res of documents.ask({
        collectionId: collection.id,
        messages: asked.map((t) => ({ role: t.role, content: t.content })),
      }, { signal: ctl.signal })) {
        answer = { ...answer, content: answer.content + res.text, sources: res.sources.length > 0 ? res.sources : answer.sources };
        if (res.done && !res.finished) answer.note = t("Cut off before the end");
        setTurns([...asked, answer]);
      }
    } catch (err) {
      if (ConnectError.from(err).code === Code.Canceled) {
        setTurns([...asked, { ...answer, note: t("Stopped") }]);
      } else {
        setError(message(err));
        setTurns(turns);
        setDraft(q);
      }
    } finally {
      setWriting(false);
      stop.current = null;
    }
  };

  return (
    <Card withBorder padding={0} className="flex flex-col" h="min(640px, calc(100dvh - 260px))" mih={420}>
      <Group justify="space-between" px="lg" py="sm" className="border-b" style={{ borderColor: "var(--mimir-line)" }}>
        <Text fw={650}>{t("Ask")}</Text>
        {turns.length > 0 && (
          <Button variant="subtle" size="xs" leftSection={<IconMessagePlus size={16} />} onClick={() => { stop.current?.abort(); setTurns([]); setError(undefined); }}>{t("New chat")}</Button>
        )}
      </Group>
      <ScrollArea className="flex-1" px="lg" py="md">
        {turns.length === 0 && (
          <Stack align="center" gap={6} mt={48} c="dimmed">
            <IconMessagePlus size={28} stroke={1.5} />
            <Text c="dimmed" ta="center" maw={360}>
            {empty ? t("Add documents, then ask about them here.") : t("Ask anything your documents answer. Each answer shows the passages it came from.")}
            </Text>
          </Stack>
        )}
        <Stack gap="md">
          {turns.map((t, i) => t.role === "user"
            ? <Card key={i} radius="lg" padding="sm" bg="var(--mantine-primary-color-light)" ml="auto" maw="85%"><Text style={{ whiteSpace: "pre-wrap" }}>{t.content}</Text></Card>
            : <AnswerView key={i} turn={t} writing={writing && i === turns.length - 1} />)}
        </Stack>
        <div ref={bottom} />
      </ScrollArea>
      <Stack gap="xs" p="md" className="border-t" style={{ borderColor: "var(--mimir-line)" }}>
        {error && <Alert color="red" icon={<IconAlertCircle />} py="xs">{error}</Alert>}
        <Group gap="xs" wrap="nowrap" align="flex-end">
          <Textarea className="flex-1" placeholder={t("Ask a question, like “How many days of leave do we get?”")} autosize minRows={1} maxRows={6} value={draft} disabled={empty}
            onChange={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); void send(); } }} />
          {writing
            ? <ActionIcon size={36} variant="default" aria-label={t("Stop")} onClick={() => stop.current?.abort()}><IconPlayerStopFilled size={16} /></ActionIcon>
            : <ActionIcon size={36} aria-label={t("Send")} disabled={!draft.trim() || empty} onClick={() => void send()}><IconArrowUp size={18} /></ActionIcon>}
        </Group>
      </Stack>
    </Card>
  );
}

function AnswerView({ turn, writing }: { turn: Turn; writing: boolean }) {
  const sources = turn.sources ?? [];
  return (
    <div>
      {turn.content === "" && writing
        ? <Group gap="xs"><Loader size="xs" type="dots" /><Text size="sm" c="dimmed">{t("Looking through your documents")}</Text></Group>
        : (
          <Text style={{ whiteSpace: "pre-wrap" }}>
            {cited(turn.content, sources.length).map((p, k) => "text" in p
              ? <span key={k}>{p.text}</span>
              : <Source key={k} n={p.source} passage={sources[p.source - 1]} />)}
          </Text>
        )}
      {turn.note && <Text size="xs" c="dimmed" mt={4}>{turn.note}</Text>}
      {sources.length > 0 && (
        <Group gap={6} mt="xs">
          <Text size="xs" c="dimmed">{t("From")}</Text>
          {sources.map((p, k) => <Source key={p.id} n={k + 1} passage={p} label={`${k + 1}. ${p.documentName}`} />)}
        </Group>
      )}
    </div>
  );
}

// Source is a citation that shows its passage when clicked.
function Source({ n, passage, label }: { n: number; passage?: Passage; label?: string }) {
  if (!passage) return <span>[{n}]</span>;
  return (
    <Popover width={420} position="top" withArrow shadow="md">
      <Popover.Target>
        <Tooltip label={passage.documentName} disabled={!!label}>
          <Badge component="button" variant="light" size="sm" radius="sm" mx={2} style={{ cursor: "pointer", textTransform: "none" }}>{label ?? n}</Badge>
        </Tooltip>
      </Popover.Target>
      <Popover.Dropdown>
        <Text size="xs" c="dimmed" mb={4}>{passage.documentName}{passage.endSeconds > 0 ? `, ${at(passage)}` : <>{t(", passage")}{" "}{passage.number}</>}</Text>
        <ScrollArea.Autosize mah={260}><Text size="sm" style={{ whiteSpace: "pre-wrap" }}>{passage.text}</Text></ScrollArea.Autosize>
      </Popover.Dropdown>
    </Popover>
  );
}

function Settings({ collection: c, open, onClose }: { collection: Collection; open: boolean; onClose: () => void }) {
  const queryClient = useQueryClient();
  const { data: models } = useSuspenseQuery(listModels);
  const language = models.models.filter((m) => m.language).map((m) => ({ value: m.id, label: m.name }));
  const speech = models.models.filter((m) => m.architecture === "speech-to-text").map((m) => ({ value: m.id, label: m.name }));
  const rerankers = models.models.filter((m) => m.architecture === "reranker").map((m) => ({ value: m.id, label: m.name }));
  const [rerank, setRerank] = useState<string | null>(c.rerankModelId || null);
  const photos = c.kind === "photos";
  const [name, setName] = useState(c.name);
  const [model, setModel] = useState<string | null>(c.languageModelId || null);
  const [listening, setListening] = useState<string | null>(c.speechModelId || null);
  const [instructions, setInstructions] = useState(c.instructions);
  const save = useMutation(DocumentService.method.updateCollection, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allDocumentQueries });
      notifications.show({ message: t("Saved.") });
      onClose();
    },
  });
  return (
    <Modal opened={open} onClose={onClose} title={t("Settings")} radius="lg" size="lg" centered>
      <Stack gap="md">
        {save.error && <Alert color="red" icon={<IconAlertCircle />}>{message(save.error)}</Alert>}
        <TextInput label={t("Name")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} />
        {photos ? (
          <TextInput label={t("Model that looks at the photos")} value={c.embeddingModelName} disabled
            description={t("Fixed: the photos were looked at by it. Make a new collection to use another.")} />
        ) : (
          <>
            <Select label={t("Model that answers")} data={language} value={model} onChange={setModel} allowDeselect={false} searchable />
            <TextInput label={t("Model that reads the documents")} value={c.embeddingModelName} disabled
              description={t("Fixed: the passages were read by it. Make a new collection to use another.")} />
            {(rerankers.length > 0 || c.rerankModelId) && <Select label={t("Re-ranker")} placeholder={t("None: keep the order found")} clearable data={rerankers} value={rerank} onChange={setRerank} searchable
              description={t("Optional: it reads the question with each passage found and keeps the ones that answer it, so answers rest on the right passages.")} />}
            <Select label={t("Model that writes down recordings")} data={speech} value={listening} onChange={setListening} clearable searchable
              placeholder={speech.length === 0 ? t("No speech to text model yet") : t("None: no recordings")} disabled={speech.length === 0 && !listening}
              description={t("Recordings already added keep what was written down.")} />
            <Textarea label={t("Instructions")} autosize minRows={2} maxLength={8000} value={instructions} onChange={(e) => setInstructions(e.currentTarget.value)} />
          </>
        )}
        <Group justify="flex-end">
          <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
          <Button loading={save.isPending} disabled={!name.trim() || (!photos && !model)}
            onClick={() => save.mutate(photos
              ? { id: c.id, name: name.trim() }
              : { id: c.id, name: name.trim(), languageModelId: model!, rerankModelId: rerank ?? "", speechModelId: listening ?? "", instructions })}>{t("Save")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

// Transcript shows what was written down from a recording, by when it
// was said, with the recording to play from any passage.
function Transcript({ document: d, onClose }: { document: Document; onClose: () => void }) {
  const [passages, setPassages] = useState<Passage[]>();
  const [src, setSrc] = useState<string>();
  const [error, setError] = useState<string>();
  const player = useRef<HTMLAudioElement>(null);
  useEffect(() => {
    let url: string | undefined;
    let gone = false;
    void (async () => {
      try {
        const [doc, file] = await Promise.all([documents.getDocument({ id: d.id, passages: true }), documents.getDocumentFile({ id: d.id })]);
        if (gone) return;
        setPassages(doc.passages);
        url = URL.createObjectURL(new Blob([file.data as BlobPart], { type: file.contentType }));
        setSrc(url);
      } catch (err) {
        if (!gone) setError(message(err));
      }
    })();
    return () => { gone = true; if (url) URL.revokeObjectURL(url); };
  }, [d.id]);
  const play = (seconds: number) => {
    const a = player.current;
    if (!a) return;
    a.currentTime = seconds;
    void a.play();
  };
  return (
    <Modal opened onClose={onClose} title={d.name} radius="lg" size="lg" centered>
      {error ? <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert> : !passages ? <Group justify="center" py="lg"><Loader size="sm" /></Group> : (
        <Stack gap="sm">
          {src && <audio ref={player} src={src} controls className="w-full" />}
          <ScrollArea.Autosize mah="60vh">
            <Stack gap="sm">
              {passages.map((p) => (
                <Group key={p.id} align="flex-start" wrap="nowrap" gap="sm">
                  <Tooltip label={t("Play from here")}>
                    <Badge component="button" variant="light" radius="sm" style={{ cursor: "pointer", flexShrink: 0 }} onClick={() => play(p.startSeconds)}>{clock(p.startSeconds)}</Badge>
                  </Tooltip>
                  <Text size="sm" style={{ whiteSpace: "pre-wrap" }}>{p.text}</Text>
                </Group>
              ))}
            </Stack>
          </ScrollArea.Autosize>
        </Stack>
      )}
    </Modal>
  );
}
