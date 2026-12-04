import { ConnectError, Code, createClient } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import {
  ActionIcon, Alert, Anchor, Badge, Button, Card, Group, Loader, Progress, SegmentedControl, SimpleGrid, Stack, TagsInput, Text, TextInput, Tooltip,
} from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconPhoto, IconPlayerStopFilled, IconSearch, IconTrash } from "@tabler/icons-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";

import { message, transport } from "../api/client";
import { DocumentService, type Collection, type Document, type SortedPhoto } from "../api/gen/mimir/v1/document_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import { allDocumentQueries } from "../api/queries";
import { t } from "../i18n";
import { isPhoto, maxPhotoBytes, reading } from "../lib/documents";

const documents = createClient(DocumentService, transport);

// How many photos a search shows, and how many of the collection's
// photos the page shows before "Show more".
const found = 24;
const page = 60;
const maxLabels = 64;

// thumbnails holds the thumbnails fetched so far, as links to show them
// by, so a photo's is fetched once while the page is open.
const thumbnails = new Map<string, string>();

// useThumbnails fetches the thumbnails of photos not fetched yet, a
// hundred at a time.
function useThumbnails(ids: string[]) {
  const missing = ids.filter((id) => !thumbnails.has(id)).sort();
  const { data } = useQuery({
    queryKey: ["thumbnails", missing.join(",")],
    staleTime: Infinity,
    queryFn: async () => {
      for (let i = 0; i < missing.length; i += 100) {
        const res = await documents.getThumbnails({ documentIds: missing.slice(i, i + 100) });
        for (const th of res.thumbnails) {
          if (!thumbnails.has(th.documentId)) thumbnails.set(th.documentId, URL.createObjectURL(new Blob([th.jpg as BlobPart], { type: "image/jpeg" })));
        }
      }
      return new Map(thumbnails);
    },
  });
  return data ?? thumbnails;
}

// Thumb shows a photo's thumbnail, or a placeholder until it has one.
function Thumb({ src, name }: { src?: string; name: string }) {
  return src
    ? <img src={src} alt={name} className="aspect-square w-full rounded-md object-cover" loading="lazy" />
    : <div className="flex aspect-square w-full items-center justify-center rounded-md" style={{ background: "var(--mantine-color-default-hover)" }}><IconPhoto size={24} stroke={1.4} className="opacity-50" /></div>;
}

type Hit = { id: string; name: string; score: number };

// fit shows how well a photo fits next to the others found, from 10 for
// the worst to 100 for the best.
function fit(score: number, all: Hit[]) {
  const lo = Math.min(...all.map((h) => h.score)), hi = Math.max(...all.map((h) => h.score));
  return hi > lo ? 10 + (90 * (score - lo)) / (hi - lo) : 100;
}

// PhotoCollection finds a collection's photos by words, sorts them into
// labels, and lists them.
export function PhotoCollection({ collection: c, documents: docs, canWrite }: { collection: Collection; documents: Document[]; canWrite: boolean }) {
  const queryClient = useQueryClient();
  const ready = docs.filter((d) => d.status === JobStatus.SUCCEEDED);
  const [mode, setMode] = useState<"find" | "sort">("find");
  const [query, setQuery] = useState("");
  const [labels, setLabels] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [hits, setHits] = useState<{ query: string; photos: Hit[] }>();
  const [sorted, setSorted] = useState<{ labels: string[]; photos: SortedPhoto[]; seconds: number }>();
  const [error, setError] = useState<string>();
  const [uploading, setUploading] = useState(0);
  const [shown, setShown] = useState(page);
  const cancel = useRef<AbortController | null>(null);
  useEffect(() => () => cancel.current?.abort(), []);
  const refresh = () => queryClient.invalidateQueries({ queryKey: allDocumentQueries });
  const remove = useMutation(DocumentService.method.deleteDocument, {
    onSuccess: async () => { setHits(undefined); setSorted(undefined); await refresh(); },
    onError: (err) => notifications.show({ color: "red", message: message(err) }),
  });

  const visible = docs.slice(0, shown);
  const wanted = [...new Set([...visible.map((d) => d.id), ...(hits?.photos.map((h) => h.id) ?? []), ...(sorted?.photos.map((p) => p.documentId) ?? [])])]
    .filter((id) => docs.some((d) => d.id === id && d.status === JobStatus.SUCCEEDED));
  const thumbs = useThumbnails(wanted);

  const add = async (files: File[]) => {
    setUploading((n) => n + files.length);
    for (const f of files) {
      try {
        await documents.addDocument({ collectionId: c.id, name: f.name, data: new Uint8Array(await f.arrayBuffer()) });
      } catch (err) {
        notifications.show({ color: "red", message: `${f.name}: ${message(err)}` });
      } finally {
        setUploading((n) => n - 1);
        await refresh();
      }
    }
  };

  const run = async () => {
    setError(undefined);
    setBusy(true);
    const ctl = new AbortController();
    cancel.current = ctl;
    try {
      if (mode === "find") {
        const q = query.trim();
        const res = await documents.search({ collectionId: c.id, query: q, limit: found }, { signal: ctl.signal });
        setHits({ query: q, photos: res.passages.map((p) => ({ id: p.documentId, name: p.documentName, score: p.score })) });
      } else {
        const start = performance.now();
        const res = await documents.sortPhotos({ collectionId: c.id, labels }, { signal: ctl.signal });
        setSorted({ labels, photos: res.photos, seconds: (performance.now() - start) / 1000 });
      }
    } catch (err) {
      if (ConnectError.from(err).code !== Code.Canceled) setError(message(err));
    } finally {
      cancel.current = null;
      setBusy(false);
    }
  };
  const can = ready.length > 0 && (mode === "find" ? query.trim() !== "" : labels.length >= 2);

  return (
    <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,1.5fr)_minmax(0,1fr)]">
      <Stack>
        <Card withBorder padding="lg">
          <Stack gap="sm">
            <SegmentedControl
              className="self-start"
              data={[{ value: "find", label: t("Find photos") }, { value: "sort", label: t("Sort into labels") }]}
              value={mode}
              onChange={(v) => { setError(undefined); setMode(v === "sort" ? "sort" : "find"); }}
            />
            {mode === "find" ? (
              <TextInput
                label={t("Describe the photo")}
                description={t("In English, the way you would caption it.")}
                placeholder={t("a dog playing on the beach")}
                maxLength={300}
                value={query}
                disabled={ready.length === 0}
                onChange={(e) => setQuery(e.currentTarget.value)}
                onKeyDown={(e) => { if (e.key === "Enter" && can && !busy) void run(); }}
              />
            ) : (
              <TagsInput
                label={t("Labels")}
                description={t("Two or more, in English. Press Enter after each. Every photo gets the label that fits it best, with no teaching first.")}
                placeholder={t("a cat, a dog, a car")}
                maxTags={maxLabels}
                value={labels}
                disabled={ready.length === 0}
                onChange={(v) => setLabels(v.map((l) => l.slice(0, 300)))}
                clearable
              />
            )}
            <Group>
              {busy
                ? <Button variant="default" leftSection={<IconPlayerStopFilled size={16} />} onClick={() => cancel.current?.abort()}>{t("Stop")}</Button>
                : <Button leftSection={mode === "find" ? <IconSearch size={16} /> : undefined} disabled={!can} onClick={() => void run()}>{mode === "find" ? t("Find") : t("Sort")}</Button>}
              {ready.length === 0 && <Text size="sm" c="dimmed">{t("Add photos first.")}</Text>}
            </Group>
          </Stack>
        </Card>
        {error && <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>}
        {busy ? (
          <Card withBorder padding="lg" aria-live="polite">
            <Group gap="sm"><Loader size="sm" /><Text>{t("Looking at the photos…")}</Text></Group>
          </Card>
        ) : mode === "find" && hits ? (
          <Card withBorder padding="lg" aria-live="polite">
            <Text fw={650} mb="sm">{t("Best match first for “{text}”", { text: hits.query })}</Text>
            {hits.photos.length === 0 ? <Text c="dimmed">{t("No photos to look through yet.")}</Text> : (
              <SimpleGrid cols={{ base: 2, sm: 3, md: 4 }} spacing="sm">
                {hits.photos.map((h, i) => (
                  <Stack key={h.id} gap={4}>
                    <Thumb src={thumbs?.get(h.id)} name={h.name} />
                    <Group gap={4} wrap="nowrap">
                      <Text size="xs" truncate className="flex-1">{h.name}</Text>
                      {i === 0 && <Badge size="xs" variant="light" color="teal">{t("Best match")}</Badge>}
                    </Group>
                    <Tooltip label={t("How well it fits: {score}", { score: h.score.toFixed(2) })}>
                      <Progress value={fit(h.score, hits.photos)} size="sm" color="teal" aria-label={t("How well it fits")} />
                    </Tooltip>
                  </Stack>
                ))}
              </SimpleGrid>
            )}
          </Card>
        ) : mode === "sort" && sorted ? (
          <Card withBorder padding="lg" aria-live="polite">
            <Stack gap="lg">
              {sorted.labels.map((label, j) => {
                const in_ = sorted.photos.filter((p) => p.label === j);
                return (
                  <div key={label}>
                    <Group gap="xs" mb="xs">
                      <Text fw={650}>{label}</Text>
                      <Text size="sm" c="dimmed">{in_.length === 1 ? t("1 photo") : t("{n} photos", { n: in_.length })}</Text>
                    </Group>
                    {in_.length > 0 && (
                      <SimpleGrid cols={{ base: 3, sm: 4, md: 6 }} spacing="xs">
                        {in_.map((p) => (
                          <Stack key={p.documentId} gap={2}>
                            <Thumb src={thumbs?.get(p.documentId)} name={p.documentName} />
                            <Text size="xs" c={p.chance < 0.5 ? "orange" : "dimmed"}>{t("{percent}% sure", { percent: Math.round(p.chance * 100) })}</Text>
                          </Stack>
                        ))}
                      </SimpleGrid>
                    )}
                  </div>
                );
              })}
              <Text size="xs" c="dimmed">{sorted.photos.length === 1 ? t("Sorted 1 photo in {seconds} s.", { seconds: sorted.seconds.toFixed(1) }) : t("Sorted {count} photos in {seconds} s.", { count: sorted.photos.length, seconds: sorted.seconds.toFixed(1) })}</Text>
            </Stack>
          </Card>
        ) : (
          <Card withBorder padding="lg" className="border-dashed">
            <Text c="dimmed">{mode === "find"
              ? t("Describe the photo you're looking for, such as “a red dress on a hanger”, to see the best matches first.")
              : t("Give labels, such as “a dress” and “a shirt”, to see which photos fit each one.")}</Text>
          </Card>
        )}
      </Stack>
      <Card withBorder padding="lg">
        <Group justify="space-between" mb="xs">
          <Text fw={650}>{t("Photos")}</Text>
          <Text size="sm" c="dimmed">{docs.length}</Text>
        </Group>
        {canWrite && (
          <Dropzone mb="sm" maxSize={maxPhotoBytes} loading={uploading > 0}
            accept={{ "image/jpeg": [".jpg", ".jpeg"], "image/png": [".png"], "image/gif": [".gif"] }}
            onDrop={(files) => void add(files.filter((f) => isPhoto(f.name)))}
            onReject={(rs) => notifications.show({ color: "red", message: t("{n1}: add JPG, PNG or GIF photos of up to 20 MB.", { n1: rs.map((r) => r.file.name).join(", ") }) })}>
            <Stack align="center" gap={2} py="sm" className="pointer-events-none">
              <IconPhoto size={28} stroke={1.5} />
              <Text fw={600} size="sm">{t("Drop photos here, or click to choose")}</Text>
              <Text size="xs" c="dimmed">{t("JPG, PNG or GIF, up to 20 MB each")}</Text>
            </Stack>
          </Dropzone>
        )}
        {docs.length === 0 ? (
          <Text size="sm" c="dimmed">{t("No photos yet.")}</Text>
        ) : (
          <>
            <SimpleGrid cols={3} spacing="xs">
              {visible.map((d) => (
                <div key={d.id} className="relative">
                  <Tooltip label={d.error || d.name} multiline maw={280}>
                    <div className={d.error ? "opacity-40" : undefined}><Thumb src={thumbs?.get(d.id)} name={d.name} /></div>
                  </Tooltip>
                  {reading(d) && <Loader size="xs" className="!absolute left-1.5 top-1.5" />}
                  {d.error && <IconAlertCircle size={18} color="var(--mantine-color-red-6)" className="absolute left-1.5 top-1.5" />}
                  {canWrite && !reading(d) && (
                    <ActionIcon size="sm" radius="xl" variant="default" className="!absolute right-1 top-1" aria-label={t("Delete {name}", { name: d.name })} onClick={() => remove.mutate({ id: d.id })}>
                      <IconTrash size={12} />
                    </ActionIcon>
                  )}
                </div>
              ))}
            </SimpleGrid>
            {docs.length > shown && <Anchor component="button" size="sm" mt="sm" onClick={() => setShown((n) => n + page)}>{t("Show more")}</Anchor>}
          </>
        )}
      </Card>
    </div>
  );
}
