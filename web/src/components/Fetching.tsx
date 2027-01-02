import { Code, ConnectError } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import { Button, Group, Progress, Stack, Text } from "@mantine/core";
import type { MessageInitShape } from "@bufbuild/protobuf";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { message } from "../api/client";
import { type CreateDatasetRequestSchema, DatasetKind, DatasetService, type Fetch, FetchState } from "../api/gen/mimir/v1/training_pb";
import { getFetch } from "../api/queries";
import { t } from "../i18n";
import { bytes } from "../lib/format";
import { Note, Says } from "./kit";

const goesOn = (f?: Fetch) => !!f && f.state !== FetchState.DONE && f.state !== FetchState.FAILED;

// useFetching has the server read photos or sounds of a kind from storage, and
// follows how far it is. The server goes on when the page is closed. A page that
// is opened meanwhile follows it again, and one that is opened later finds what
// came of it as ready. done gets that, once it is here or asked for.
export function useFetching(kind: DatasetKind, enabled: boolean, done: (f: Fetch) => void) {
  const [id, setId] = useState("");
  const [ready, setReady] = useState<Fetch>();
  const [error, setError] = useState("");
  const start = useMutation(DatasetService.method.fetchExamples);
  const stop = useMutation(DatasetService.method.stopFetch);
  // One that has ended can't be stopped any more, only forgotten.
  const forget = (id: string) => stop.mutateAsync({ id }).catch(() => {});

  // The last one, looked for when the page opens.
  const { data: last } = useQuery({ ...getFetch(""), enabled, staleTime: Infinity, gcTime: 0, refetchOnWindowFocus: false });
  const earlier = last?.fetch?.kind === kind ? last.fetch : undefined;
  useEffect(() => {
    if (!earlier) return;
    if (goesOn(earlier)) setId(earlier.id);
    else if (earlier.datasetId) setReady(earlier);
    else if (earlier.error) { setError(earlier.error); void forget(earlier.id); }
  }, [earlier]); // eslint-disable-line react-hooks/exhaustive-deps

  const { data, error: lost } = useQuery({ ...getFetch(id), enabled: enabled && !!id, gcTime: 0, refetchInterval: 1000 });
  const fetching = data?.fetch?.id === id ? data.fetch : undefined;
  const gone = !!lost && ConnectError.from(lost).code === Code.NotFound;
  useEffect(() => {
    if (fetching && !goesOn(fetching)) {
      setId("");
      void forget(fetching.id);
      if (fetching.state === FetchState.FAILED) setError(fetching.error);
      else done(fetching);
    } else if (gone) setId(""); // Stopped, or seen, on another page.
  }, [fetching, gone]); // eslint-disable-line react-hooks/exhaustive-deps

  return {
    busy: start.isPending || !!id,
    fetching: goesOn(fetching) ? fetching : undefined,
    ready, error,
    start: async (dataset: MessageInitShape<typeof CreateDatasetRequestSchema>) => {
      setReady(undefined);
      setError("");
      try {
        const res = await start.mutateAsync({ dataset });
        setId(res.fetch?.id ?? "");
      } catch (err) { setError(message(err)); }
    },
    stop: () => {
      setId("");
      void forget(id);
    },
    take: () => {
      if (!ready) return;
      setReady(undefined);
      void forget(ready.id);
      done(ready);
    },
    clear: () => setError(""),
  };
}

// Fetching shows how far that is, with a way to stop.
export function Fetching({ fetching: f, onStop }: { fetching?: Fetch; onStop: () => void }) {
  const sounds = f?.kind === DatasetKind.SOUNDS;
  const [done, all] = [f?.filesRead ?? 0n, f?.files ?? 0n];
  const far = { done: done.toLocaleString(), all: all.toLocaleString(), read: bytes(Number(f?.bytesRead ?? 0n)), size: bytes(Number(f?.sizeBytes ?? 0n)) };
  const words = f?.state === FetchState.CHECKING ? t("Everything is here. mimir checks it now.")
    : all === 0n ? t("Looking at what is there…")
    : sounds ? t("{done} of {all} sounds, {read} of {size}", far) : t("{done} of {all} photos, {read} of {size}", far);
  return (
    <Stack gap={6}>
      <Progress value={f && f.sizeBytes > 0n ? Number((f.bytesRead * 1000n) / f.sizeBytes) / 10 : 0} size="sm" radius="xl" aria-label={t("Read from storage")} />
      <Group justify="space-between" gap="sm" wrap="nowrap">
        <Text size="sm" c="dimmed">{words}</Text>
        <Button variant="subtle" size="compact-sm" className="shrink-0" onClick={onStop}>{t("Stop")}</Button>
      </Group>
      <Says>{sounds ? t("You can close this page. The server goes on by itself, and you find the sounds here later.") : t("You can close this page. The server goes on by itself, and you find the photos here later.")}</Says>
    </Stack>
  );
}

// Fetched says what the server did with what it read, where it isn't all there
// as it was.
export function Fetched({ fetch: f }: { fetch: Fetch }) {
  const sounds = f.kind === DatasetKind.SOUNDS;
  const n = (v: bigint) => v.toLocaleString();
  return (
    <>
      {f.leftOut > 0n && (
        <Note tone="look" title={sounds ? t("{n} sounds are left out", { n: n(f.leftOut) }) : t("{n} photos are left out", { n: n(f.leftOut) })}>
          {t("There is more than one model can learn from. Each folder keeps its share, so the model still sees every answer.")}
        </Note>
      )}
      {f.side > 0 && <Note>{t("The photos came to {size}, so mimir made them smaller. Their longer side is now at most {side} dots, which is plenty for most models.", { size: bytes(Number(f.sizeBytes)), side: f.side.toLocaleString() })}</Note>}
      {f.skipped > 0n && <Note>{f.skipped === 1n ? t("1 file was skipped. It is over 20 MB, or in no folder.") : t("{n} files were skipped. They are over 20 MB, or in no folder.", { n: n(f.skipped) })}</Note>}
    </>
  );
}
