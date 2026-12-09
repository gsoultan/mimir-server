import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Modal, SegmentedControl, Select, Stack, Text, Textarea, TextInput } from "@mantine/core";
import { IconAlertCircle, IconFolder, IconPhoto, IconPlus } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { DocumentService } from "../../../api/gen/mimir/v1/document_pb";
import { allDocumentQueries, listCollections, listModels, whoAmI } from "../../../api/queries";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Row, RowList } from "../../../components/ui";
import { HowItWorks } from "../../../components/HowItWorks";
import { Page } from "../../../components/Page";
import { bytes } from "../../../lib/format";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/documents/")({
  // new opens the New collection dialog, as New solution does.
  validateSearch: z.object({ new: z.boolean().optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listCollections),
    context.queryClient.ensureQueryData(listModels),
  ]),
  component: Collections,
});

function Collections() {
  const { data } = useSuspenseQuery(listCollections);
  const { data: models } = useSuspenseQuery(listModels);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  const language = models.models.filter((m) => m.language).map((m) => ({ value: m.id, label: m.name }));
  const choice = (m: { id: string; name: string }) => ({ value: m.id, label: m.name });
  const embedders = models.models.filter((m) => m.architecture === "text-embedding").map(choice);
  const rerankers = models.models.filter((m) => m.architecture === "reranker").map(choice);
  const speech = models.models.filter((m) => m.architecture === "speech-to-text").map(choice);
  const photo = models.models.filter((m) => m.architecture === "photo-search").map(choice);
  const canMake = language.length > 0 || photo.length > 0;
  const [adding, setAdding] = useState(Route.useSearch().new === true && canWrite && canMake);

  return (
    <Page
      title={t("Ask your documents")}
      crumbs={[{ label: t("Solutions"), to: "/solutions" }, { label: t("Ask your documents") }]}
      intro={t("Put handbooks, policies, notes and call recordings in a collection, then ask questions in plain words. Answers show which passages they came from, and nothing leaves this server. A photo collection finds photos by describing them.")}
      actions={<Group gap="xs"><HowItWorks kind="documents" />{canWrite && data.collections.length > 0 && <Button leftSection={<IconPlus size={18} />} onClick={() => setAdding(true)}>{t("New collection")}</Button>}</Group>}
    >
      {data.collections.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <Text fw={650}>{t("No collections yet")}</Text>
          <Text c="dimmed" mb="md">
            {!canMake
              ? t("Add a language model first, such as a Llama, Qwen or Gemma file. It reads your documents and writes the answers.")
              : canWrite ? t("Make a collection, add your files, and ask away.") : t("Someone who can add models makes collections; you can ask them here.")}
          </Text>
          {canWrite && (canMake
            ? <Group justify="center"><Button leftSection={<IconPlus size={18} />} onClick={() => setAdding(true)}>{t("New collection")}</Button></Group>
            : <Group justify="center"><ButtonLink variant="default" to="/models/new">{t("Upload a language model")}</ButtonLink></Group>)}
        </Card>
      ) : (
        <RowList>
          {data.collections.map((c) => c.kind === "photos" ? (
            <Row
              key={c.id}
              icon={<IconPhoto size={20} />}
              title={<AnchorLink to="/documents/$id" params={{ id: c.id }} c="inherit" fw={650}>{c.name}</AnchorLink>}
              detail={t("{photos} · {bytes} · found by {model}", { photos: c.documents === 1 ? t("1 photo") : t("{n} photos", { n: c.documents }), bytes: bytes(c.bytes), model: c.embeddingModelName || t("a deleted model") })}
            >
              <ButtonLink size="xs" variant="default" to="/documents/$id" params={{ id: c.id }}>{t("Search")}</ButtonLink>
            </Row>
          ) : (
            <Row
              key={c.id}
              icon={<IconFolder size={20} />}
              title={<AnchorLink to="/documents/$id" params={{ id: c.id }} c="inherit" fw={650}>{c.name}</AnchorLink>}
              detail={t("{documents} · {bytes} · answered by {model}", { documents: c.documents === 1 ? t("1 document") : t("{n} documents", { n: c.documents }), bytes: bytes(c.bytes), model: c.languageModelName || t("a deleted model") })}
            >
              <ButtonLink size="xs" variant="default" to="/documents/$id" params={{ id: c.id }}>{t("Ask")}</ButtonLink>
            </Row>
          ))}
        </RowList>
      )}
      <NewCollection open={adding} onClose={() => setAdding(false)} models={language} embedders={embedders} rerankers={rerankers} speech={speech} photo={photo} />
    </Page>
  );
}

type Choice = { value: string; label: string };

function NewCollection({ open, onClose, models, embedders, rerankers, speech, photo }: {
  open: boolean; onClose: () => void; models: Choice[]; embedders: Choice[]; rerankers: Choice[]; speech: Choice[]; photo: Choice[];
}) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [kind, setKind] = useState<"documents" | "photos">(models.length === 0 && photo.length > 0 ? "photos" : "documents");
  const [name, setName] = useState("");
  // Embedding models made for search come first: they find better
  // passages, and faster, than a language model does.
  const readers = [...embedders, ...models];
  const [embedding, setEmbedding] = useState<string | null>(readers.at(0)?.value ?? null);
  const [answering, setAnswering] = useState<string | null>(null);
  const [rerank, setRerank] = useState<string | null>(null);
  const answerer = answering ?? (models.some((m) => m.value === embedding) ? embedding : models.at(0)?.value ?? null);
  const [listening, setListening] = useState<string | null>(null);
  const [looking, setLooking] = useState<string | null>(photo.at(0)?.value ?? null);
  const [instructions, setInstructions] = useState("");
  const create = useMutation(DocumentService.method.createCollection, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allDocumentQueries });
      close();
      await navigate({ to: "/documents/$id", params: { id: res.collection!.id } });
    },
  });
  const close = () => {
    setName(""); setInstructions(""); setAnswering(null); setRerank(null); setListening(null); create.reset();
    onClose();
  };

  return (
    <Modal opened={open} onClose={close} title={t("New collection")} radius="lg" size="lg" centered>
      <Stack gap="md">
        {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
        <Stack gap={4}>
          <Text size="sm" fw={500}>{t("What it holds")}</Text>
          <SegmentedControl className="self-start" value={kind} onChange={(v) => { create.reset(); setKind(v === "photos" ? "photos" : "documents"); }}
            data={[{ value: "documents", label: t("Documents and recordings") }, { value: "photos", label: t("Photos") }]} />
        </Stack>
        {kind === "photos" ? (
          <>
            <TextInput label={t("Name")} placeholder={t("Product photos")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)} data-autofocus />
            {photo.length === 0
              ? <Alert color="blue" variant="light">{t("Add a photo search model first, such as openai/clip-vit-base-patch32 from Hugging Face. It finds photos by the words you type.")}</Alert>
              : <Select label={t("Model that looks at the photos")} data={photo} value={looking} onChange={setLooking} allowDeselect={false} searchable
                  description={t("It finds photos by words and sorts them into labels, without teaching it first. It can't be changed later.")} />}
          </>
        ) : (
        <>
        {models.length === 0 && <Alert color="blue" variant="light">{t("Add a language model first, such as a Llama, Qwen or Gemma file. It reads your documents and writes the answers.")}</Alert>}
        <TextInput label={t("Name")} placeholder={t("Shop handbook")} maxLength={100} value={name} onChange={(e) => setName(e.currentTarget.value)}
          description={t("Apps that speak the OpenAI API ask it by this name.")} data-autofocus />
        <Select label={t("Model that answers")} data={models} value={answerer} onChange={setAnswering} allowDeselect={false} searchable
          description={t("It writes the answers from the passages found. You can change it later.")} />
        <Select label={t("Model that reads the documents")} data={readers} value={embedding} onChange={setEmbedding} allowDeselect={false} searchable
          description={t("It turns each passage into numbers for finding it by meaning. It can't be changed later; a document search model is quicker and finds better passages than a language model.")} />
        {rerankers.length > 0 && <Select label={t("Re-ranker")} placeholder={t("None: keep the order found")} clearable data={rerankers} value={rerank} onChange={setRerank} searchable
          description={t("Optional: it reads the question with each passage found and keeps the ones that answer it, so answers rest on the right passages.")} />}
        <Select label={t("Model that writes down recordings")} data={speech} value={listening} onChange={setListening} clearable searchable
          placeholder={speech.length === 0 ? t("No speech to text model yet") : t("None: no recordings")} disabled={speech.length === 0}
          description={t("Optional: add calls and meetings (WAV, MP3 and more) and it writes them down, so you can ask about them too.")} />
        <Textarea label={t("Instructions")} placeholder={t("Answer our shop's customers in a friendly tone.")} autosize minRows={2} maxLength={8000}
          value={instructions} onChange={(e) => setInstructions(e.currentTarget.value)} description={t("Optional: who the answers are for, and how to write them.")} />
        </>
        )}
        <Group justify="flex-end">
          <Button variant="default" onClick={close}>{t("Cancel")}</Button>
          {kind === "photos"
            ? <Button loading={create.isPending} disabled={!name.trim() || !looking}
                onClick={() => create.mutate({ name: name.trim(), kind: "photos", embeddingModelId: looking! })}>{t("Make it")}</Button>
            : <Button loading={create.isPending} disabled={!name.trim() || !embedding || !answerer}
                onClick={() => create.mutate({ name: name.trim(), embeddingModelId: embedding!, languageModelId: answerer!, rerankModelId: rerank ?? "", speechModelId: listening ?? "", instructions })}>{t("Make it")}</Button>}
        </Group>
      </Stack>
    </Modal>
  );
}
