import { createClient } from "@connectrpc/connect";
import {
  Alert, Anchor, Button, Card, Checkbox, Group, Loader, Pagination, ScrollArea, SimpleGrid, Stack, Text,
} from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconArrowBackUp, IconCheck, IconFolders, IconInfoCircle, IconPhotoSearch, IconPlus } from "@tabler/icons-react";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { message, transport } from "../api/client";
import { DatasetKind, DatasetService, MediaView, type Dataset } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, findAlike, findMisplaced, listMedia } from "../api/queries";
import { t } from "../i18n";
import { both, lopsided, undoing, type Step, type To } from "../lib/folders";
import { count } from "../lib/templates";
import { AddMedia } from "./AddMedia";
import { AlikePhotos } from "./AlikePhotos";
import { Photo, Sound } from "./MediaTiles";
import { asked, MisplacedPhotos } from "./MisplacedPhotos";
import { MoveTo } from "./MoveTo";
import { NewFolder } from "./NewFolder";
import { SortPhotos } from "./SortPhotos";

const datasets = createClient(DatasetService, transport);

// How many a page shows: a number that fills rows of 3, 4 and 6.
const perPage = 24;
// How many groups of photos that look the same a page shows.
const groupsPerPage = 12;

type Finds = "alike" | "misplaced" | "sort";

// MediaFolders shows the photos or sounds of a dataset by the folder they
// are in, which is the answer they teach. Those in the wrong one are picked
// and moved, or left out, and each move can be undone.
export function MediaFolders({ d }: { d: Dataset }) {
  const queryClient = useQueryClient();
  const photos = d.kind === DatasetKind.PHOTOS;
  const say = (n: number | bigint) => count(n, photos ? "photo" : "sound");
  const [at, setAt] = useState<{ view: MediaView; folder: string }>({ view: MediaView.FOLDER, folder: "" });
  // finds shows what was found about the photos, rather than a folder: those
  // that look almost the same, those that may be in the wrong folder, or
  // where those belong that are in none.
  const [finds, setFinds] = useState<Finds>();
  const alike = finds === "alike";
  const misplaced = finds === "misplaced";
  const sorting = finds === "sort";
  // checking is set once someone asked to look for misplaced photos, which
  // takes a while.
  const [checking, setChecking] = useState(false);
  // skipped is how many of their questions were passed over.
  const [skipped, setSkipped] = useState(0);
  const [page, setPage] = useState(1);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  // whole is the folder picked with everything on its other pages too.
  const [whole, setWhole] = useState(false);
  const [naming, setNaming] = useState(false);
  const [adding, setAdding] = useState(false);
  // made is what was added into folders that weren't there before.
  const [done, setDone] = useState<{ says: string; undo: Step[]; same?: boolean; made?: { folders: string[]; names: string[] } }>();
  const { data, error, isPlaceholderData, isFetching } = useQuery({ ...listMedia(d.id, at.view, at.folder, finds ? 0 : (page - 1) * perPage, finds ? 1 : perPage), placeholderData: keepPreviousData });
  // A version is what a run learned from, so it stays as it was.
  const fixed = Boolean(d.versionOf);
  const same = useQuery({ ...findAlike(d.id, alike ? (page - 1) * groupsPerPage : 0, groupsPerPage), enabled: photos && !fixed, placeholderData: keepPreviousData });
  const wrong = useQuery({
    ...findMisplaced(d.id, misplaced ? skipped : 0, asked),
    enabled: checking, placeholderData: keepPreviousData,
    // Each call looks at some more of them.
    refetchInterval: ({ state: { status, data: now } }) => status !== "success" || !now ? false : now.fetching ? 2000 : now.looked < now.photos ? 50 : false,
  });
  const clear = () => { setPicked(new Set()); setWhole(false); };
  const go = (view: MediaView, folder = "") => { setAt({ view, folder }); setFinds(undefined); setPage(1); clear(); };
  const open = (what: Finds) => { setFinds(what); setPage(1); setSkipped(0); setDone(undefined); clear(); };

  const move = useMutation({
    // One after the other, as each makes the file anew.
    scope: { id: `folders of ${d.id}` },
    mutationFn: async ({ steps, from = "", copies = false }: { steps: Step[]; from?: string; copies?: boolean; says?: string; stay?: string; view?: MediaView }) => {
      const now: { name: string; folder: string }[] = [];
      for (const step of steps) {
        const res = await datasets.moveMedia({ id: d.id, names: step.names, from, copies, to: step.to });
        res.names.forEach((name, i) => now.push({ name, folder: res.folders[i] ?? "" }));
      }
      return now;
    },
    onSuccess: async (now, { says, stay, view }) => {
      // The first folder is shown when none was picked, and a new one may
      // come before it.
      if (stay) setAt({ view: MediaView.FOLDER, folder: stay });
      setDone(says ? { says, undo: view === undefined ? [] : undoing(view, now) } : undefined);
      setNaming(false);
      clear();
      const read = queryClient.invalidateQueries({ queryKey: allDatasetQueries });
      // The next answer about a photo doesn't wait for what it changes.
      if (says) await read;
    },
    // Another person may have moved some, so what is there is read again.
    onError: () => queryClient.invalidateQueries({ queryKey: allDatasetQueries }),
  });

  // Photos that are all in no folder are there to be sorted. What was read
  // before they were moved doesn't say so, so it is waited for.
  const unsorted = photos && !fixed && at.view === MediaView.FOLDER && data?.folders.length === 0 && data.loose > 0n;
  const heap = unsorted && !isFetching;
  useEffect(() => { if (heap) setFinds((f) => f ?? "sort"); }, [heap]);

  // add puts more of them in, and says where these went.
  const add = async (upload: string) => {
    const res = await datasets.addMedia({ id: d.id, upload, newFolders: true });
    await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
    move.reset();
    clear();
    setAdding(false);
    const there = res.same === 0n ? "" : ` ${res.same === 1n ? t("1 was here already.") : t("{n} were here already.", { n: res.same.toLocaleString() })}`;
    if (res.names.length === 0) return setDone({ says: photos ? t("All of these photos are here already, so none was added.") : t("All of these sounds are here already, so none was added."), undo: [], same: true });
    const into = res.folders.length === 1 && res.folders[0] && res.loose === 0n ? t("{what} added to {folder}.", { what: say(res.names.length), folder: res.folders[0].name }) : t("{what} added.", { what: say(res.names.length) });
    const made = res.strange.filter((f) => res.folders.some((g) => g.name === f));
    setDone({
      says: into + there, undo: [{ names: res.names, to: { case: "leaveOut", value: true } }],
      made: made.length > 0 ? { folders: made, names: res.names.filter((name) => made.some((f) => name.startsWith(`${f}/`))) } : undefined,
    });
  };
  const sortAll = (steps: Step[], from: string | undefined, says: string) => move.mutate({ steps, from, says, view: MediaView.FOLDER }, { onSuccess: () => { if (photos) { setFinds("sort"); setPage(1); } else go(MediaView.LOOSE); } });

  const total = Number(misplaced || sorting ? 0 : (alike ? same.data : data)?.total ?? 0);
  const each = alike ? groupsPerPage : perPage;
  const pages = Math.max(1, Math.ceil(total / each));
  const settled = alike ? same.data && !same.isPlaceholderData : data && !isPlaceholderData;
  useEffect(() => { if (settled && page > pages) setPage(pages); }, [settled, page, pages]);

  if (error && !data) return <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>;
  if (!data || unsorted && !finds) return <Card withBorder radius="lg" padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{photos ? t("Opening the photos…") : t("Opening the sounds…")}</Text></Group></Card>;

  const inFolder = !finds && at.view === MediaView.FOLDER;
  const media = misplaced || sorting ? [] : alike ? (same.data?.groups ?? []).flatMap((g) => g.media) : data.media;
  const chosen = media.filter((m) => picked.has(m.name));
  const n = whole ? total : chosen.length;
  const others = data.folders.filter((f) => !inFolder || f.name !== data.folder);
  const view = finds ? MediaView.FOLDER : at.view;

  const send = (to: To) => {
    const what = say(n);
    move.mutate({
      steps: [{ names: whole ? [] : chosen.map((m) => m.name), to }],
      from: whole ? data.folder : undefined,
      stay: inFolder ? data.folder : undefined,
      says: to.case === "folder" ? t("{what} moved to {folder}.", { what, folder: to.value.trim() })
        : to.case === "leaveOut" ? t("{what} left out of teaching.", { what })
        : t("{what} put back.", { what }),
      view,
    });
  };
  // leaveOut leaves these out without picking them first.
  const leaveOut = (names: string[]) => move.mutate({ steps: [{ names, to: { case: "leaveOut", value: true } }], says: t("{what} left out of teaching.", { what: say(names.length) }), view });
  const copies = Number(same.data?.copies ?? 0);
  const keepBest = () => move.mutate({ steps: [{ names: [], to: { case: "leaveOut", value: true } }], copies: true, says: t("{what} left out of teaching.", { what: say(copies) }), view });
  const hint = alike ? t("Tap one to move it or leave it out.")
    : at.view === MediaView.LEFT_OUT || at.view === MediaView.LOOSE ? t("Models don't learn from these. Pick some to give them a folder.")
    : at.view === MediaView.MOVED ? t("Pick some to put them back or move them on.")
    : photos ? t("Tap the photos that don't belong here.")
    : t("Tick the sounds that don't belong here.");
  const pick = (name: string) => {
    setWhole(false);
    setPicked((p) => {
      const next = new Set(p);
      if (!next.delete(name)) next.add(name);
      return next;
    });
  };

  return (
    <Card withBorder radius="lg" padding="lg" style={{ overflow: "visible" }}>
      <Stack gap="md">
        <Stack gap={6} role="group" aria-label={t("Folders")}>
          <div className="flex flex-col-reverse gap-3 sm:flex-row sm:items-start sm:justify-between">
            {data.folders.length === 0 ? <Text size="sm" c="dimmed" className="min-w-0 flex-1 self-center">{t("There are no folders yet.")}</Text> : (
              <ScrollArea.Autosize mah={160} className="min-w-0 flex-1">
                <div className="flex flex-wrap gap-1.5">
                  {data.folders.map((f) => <Tab key={f.name} label={f.name} n={f.count} on={inFolder && f.name === data.folder} onClick={() => go(MediaView.FOLDER, f.name)} />)}
                </div>
              </ScrollArea.Autosize>
            )}
            {!fixed && !d.storage && <Button size="xs" variant="default" className="shrink-0 self-start" leftSection={<IconPlus size={16} />} onClick={() => setAdding(true)}>{photos ? t("Add photos") : t("Add sounds")}</Button>}
          </div>
          {(data.moved + data.leftOut + data.loose + (same.data?.total ?? 0n) > 0n || checking) && (
            // Out of the list, which may be long, so that they stay in sight.
            <div className="flex flex-wrap gap-1.5 pt-1.5" style={{ borderTop: "1px solid var(--mimir-line)" }}>
              <Tab label={t("Look the same")} n={same.data?.total ?? 0n} on={alike} onClick={() => open("alike")} extra />
              {checking && <Tab label={t("Out of place")} n={wrong.data && wrong.data.looked === wrong.data.photos ? wrong.data.total : undefined} on={misplaced} onClick={() => open("misplaced")} />}
              <Tab label={t("Moved")} n={data.moved} on={!finds && at.view === MediaView.MOVED} onClick={() => go(MediaView.MOVED)} extra />
              <Tab label={t("Left out")} n={data.leftOut} on={!finds && at.view === MediaView.LEFT_OUT} onClick={() => go(MediaView.LEFT_OUT)} extra />
              {photos && !fixed
                ? <Tab label={t("To sort")} n={data.loose} on={sorting || !finds && at.view === MediaView.LOOSE} onClick={() => open("sort")} extra />
                : <Tab label={t("In no folder")} n={data.loose} on={!finds && at.view === MediaView.LOOSE} onClick={() => go(MediaView.LOOSE)} extra />}
            </div>
          )}
        </Stack>

        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        {move.error && !naming && <Alert color="red" icon={<IconAlertCircle />} withCloseButton onClose={() => move.reset()}>{message(move.error)}</Alert>}
        {done && !move.error && (
          <Alert color="teal" variant="light" icon={<IconCheck />} withCloseButton onClose={() => setDone(undefined)} role="status">
            <Group justify="space-between" gap="sm" wrap="wrap">
              <Text size="sm" className="min-w-0 flex-1 basis-60"><b>{done.says}</b>{!done.same && <> {t("Models you taught before stay as they are. Teach again to use the change.")}</>}</Text>
              {done.undo.length > 0 && (
                <Button size="xs" variant="default" leftSection={<IconArrowBackUp size={16} />} loading={move.isPending}
                  onClick={() => move.mutate({ steps: done.undo, says: t("Undone.") })}>{t("Undo")}</Button>
              )}
            </Group>
          </Alert>
        )}

        {done?.made && !move.error && (
          <Alert color="blue" variant="light" icon={<IconInfoCircle size={18} />}>
            <Group justify="space-between" gap="sm" wrap="wrap">
              <Text size="sm" className="min-w-0 flex-1 basis-60">
                <b>{done.made.folders.length === 1 ? t("{folders} is a new folder.", { folders: done.made.folders[0]! }) : t("{folders} are new folders.", { folders: both(done.made.folders) })}</b>{" "}
                {done.made.folders.length === 1 ? t("A model learns it as an answer. If it isn't one, take them out of it again.") : t("A model learns each as an answer. If they aren't answers, take them out again.")}
              </Text>
              <Button size="xs" variant="default" loading={move.isPending} onClick={() => { const names = done.made?.names ?? []; sortAll([{ names, to: { case: "noFolder", value: true } }], undefined, t("{what} taken out.", { what: say(names.length) })); }}>{photos ? t("Take them out and sort them") : t("Take them out")}</Button>
            </Group>
          </Alert>
        )}

        {inFolder && !fixed && data.loose > 0n && (
          <Alert color="blue" variant="light" icon={<IconFolders size={18} />}>
            <Group justify="space-between" gap="sm" wrap="wrap">
              <Text size="sm" className="min-w-0 flex-1 basis-60">
                <b>{data.loose === 1n ? (photos ? t("1 photo is in no folder.") : t("1 sound is in no folder.")) : photos ? t("{n} photos are in no folder.", { n: data.loose.toLocaleString() }) : t("{n} sounds are in no folder.", { n: data.loose.toLocaleString() })}</b>{" "}
                {photos ? t("A model can't learn from them until they are in one. mimir helps you sort them.") : t("A model can't learn from them until they are in one.")}
              </Text>
              <Button size="xs" onClick={() => photos ? open("sort") : go(MediaView.LOOSE)}>{photos ? t("Sort them") : t("Look at them")}</Button>
            </Group>
          </Alert>
        )}
        {inFolder && !fixed && <Warnings folders={data.folders} photos={photos} copies={copies} apart={Number(same.data?.apart ?? 0)} of={Number(same.data?.photos ?? 0)} onOpen={() => open("alike")} />}
        {inFolder && !fixed && photos && data.folders.length > 1 && !checking && (
          <Group justify="space-between" gap="sm" wrap="wrap">
            <Text size="sm" className="min-w-0 flex-1 basis-60">{t("Is every photo in the right folder? mimir can look at them all and ask you about the ones that seem out of place.")}</Text>
            <Button size="xs" variant="default" leftSection={<IconPhotoSearch size={16} />} onClick={() => { setChecking(true); open("misplaced"); }}>{t("Check the folders")}</Button>
          </Group>
        )}
        {inFolder && !fixed && photos && data.folders.length === 1 && data.loose === 0n && total > 1 && (
          <Group justify="space-between" gap="sm" wrap="wrap">
            <Text size="sm" className="min-w-0 flex-1 basis-60">{t("All of these are in one folder. That is enough to learn what looks usual. To tell kinds apart, sort them into two folders or more.")}</Text>
            <Button size="xs" variant="default" leftSection={<IconFolders size={16} />} loading={move.isPending} onClick={() => sortAll([{ names: [], to: { case: "noFolder", value: true } }], data.folder, t("{what} taken out of {folder}.", { what: say(total), folder: data.folder }))}>{t("Sort them into folders")}</Button>
          </Group>
        )}
        {alike && media.length > 0 && (
          <Text size="sm">
            {copies * 2 > Number(same.data?.photos ?? 0)
              ? t("Most of these photos look almost the same. That's fine when a camera that never moves took them. If they are copies or from a film, leave out all but the best.")
              : t("These look almost the same. A model tested on a copy of a photo it learned from seems better than it is, so keep one of each.")}
          </Text>
        )}

        {!fixed && media.length > 0 && (
          // What to do with those picked stays in sight down a long page.
          <Group gap="sm" justify="space-between" wrap="wrap" mih={36} py={6} my={-6} className={n > 0 ? "sticky z-10" : undefined}
            style={n > 0 ? { top: "var(--app-shell-header-offset, 0px)", background: "var(--mimir-sunken)" } : undefined}>
            <Group gap="sm" wrap="wrap">
              {alike ? <Text size="sm" c={n > 0 ? undefined : "dimmed"}>{n > 0 ? t("{what} selected", { what: say(n) }) : hint}</Text> : (
                <Checkbox
                  checked={chosen.length === media.length}
                  indeterminate={chosen.length > 0 && chosen.length < media.length}
                  onChange={(e) => { setWhole(false); setPicked(e.currentTarget.checked ? new Set(media.map((m) => m.name)) : new Set()); }}
                  label={n === 0 ? t("Select all shown") : t("{what} selected", { what: say(n) })}
                />
              )}
              {inFolder && !whole && chosen.length === media.length && total > chosen.length && (
                <Anchor component="button" type="button" size="sm" onClick={() => setWhole(true)}>{t("Select all {what} in {folder}", { what: say(total), folder: data.folder })}</Anchor>
              )}
            </Group>
            {n > 0 ? (
              <Group gap={6}>
                <Button size="xs" variant="subtle" color="gray" onClick={clear}>{t("Clear")}</Button>
                {!alike && (at.view === MediaView.MOVED || at.view === MediaView.LEFT_OUT) && (
                  <Button size="xs" variant="default" leftSection={<IconArrowBackUp size={16} />} loading={move.isPending} onClick={() => send({ case: "putBack", value: true })}>{t("Put back")}</Button>
                )}
                {(alike || inFolder || at.view === MediaView.MOVED) && (
                  <Button size="xs" variant="default" loading={move.isPending} onClick={() => send({ case: "leaveOut", value: true })}>{t("Leave out")}</Button>
                )}
                <MoveTo folders={others.map((f) => f.name)} busy={move.isPending} onPick={(f) => send({ case: "folder", value: f })} onNew={() => { move.reset(); setNaming(true); }} />
              </Group>
            ) : !alike ? <Text size="sm" c="dimmed">{hint}</Text> : copies > 0 && (
              <Button size="xs" loading={move.isPending} onClick={keepBest}>{t("Keep the best of each")}</Button>
            )}
          </Group>
        )}

        {misplaced ? (
          <MisplacedPhotos found={wrong.data} settled={!wrong.isPlaceholderData && !wrong.isFetching} error={wrong.error ?? undefined} onRetry={() => void wrong.refetch()} folders={data.folders.map((f) => f.name)}
            skipped={skipped} onSkip={setSkipped}
            onAnswer={async (m, to) => {
              const now = await move.mutateAsync({ steps: [{ names: [m.name], to }] });
              return to.case === "stay" ? [{ names: now.map((n) => n.name), to: { case: "putBack", value: true } }] : undoing(view, now);
            }}
            onUndo={async (steps) => (await move.mutateAsync({ steps }))[0]?.name ?? ""} />
        ) : sorting ? (
          <SortPhotos id={d.id} folders={data.folders.map((f) => f.name)} loose={Number(data.loose)} onAll={() => go(MediaView.LOOSE)} onNone={isFetching ? undefined : () => go(MediaView.FOLDER)}
            onAnswer={async (m, to) => undoing(MediaView.LOOSE, await move.mutateAsync({ steps: [{ names: [m.name], to }] }))}
            onUndo={async (steps) => (await move.mutateAsync({ steps }))[0]?.name ?? ""}
            onPutIn={async (names, folder) => { await move.mutateAsync({ steps: [{ names, to: { case: "folder", value: folder } }], says: t("{what} moved to {folder}.", { what: say(names.length), folder }), view: MediaView.LOOSE }); }} />
        ) : media.length === 0 ? <Text size="sm" c="dimmed">{alike && !same.data ? t("Looking for photos that are almost the same…") : t("Nothing here any more.")}</Text> : alike && same.data ? (
          <AlikePhotos groups={same.data.groups} picked={picked} onPick={pick} onLeaveOut={leaveOut} busy={move.isPending} fading={same.isPlaceholderData} />
        ) : (
          <SimpleGrid cols={photos ? { base: 3, sm: 4, md: 6 } : { base: 1, sm: 2, lg: 3 }} spacing="xs" style={{ opacity: isPlaceholderData ? 0.6 : 1 }}>
            {data.media.map((m) => {
              // That one was sorted here says nothing beside those around it.
              const was = m.moved && (m.cameFrom || !inFolder) || at.view === MediaView.LEFT_OUT ? (m.cameFrom ? t("From {folder}", { folder: m.cameFrom }) : t("From no folder")) : undefined;
              const note = at.view === MediaView.MOVED ? <>{t("Now in {folder}", { folder: m.folder })}<br />{was}</> : was;
              const props = { m, on: whole || picked.has(m.name), note, onPick: fixed ? undefined : () => pick(m.name) };
              return photos ? <Photo key={m.name} {...props} /> : <Sound key={m.name} {...props} />;
            })}
          </SimpleGrid>
        )}

        {pages > 1 && (
          <Group justify="space-between" wrap="wrap">
            <Text size="sm" c="dimmed">{t("{from} to {to} of {total}", { from: ((page - 1) * each + 1).toLocaleString(), to: Math.min(page * each, total).toLocaleString(), total: alike ? count(total, "group") : say(total) })}</Text>
            <Pagination size="sm" total={pages} value={page} onChange={(p) => { setPage(p); clear(); }} siblings={1} boundaries={1} />
          </Group>
        )}
      </Stack>
      {adding && <AddMedia photos={photos} onAdd={add} onClose={() => setAdding(false)} />}
      {naming && <NewFolder what={say(n)} taken={data.folders.map((f) => f.name)} busy={move.isPending} error={move.error ? message(move.error) : undefined}
        onName={(f) => send({ case: "folder", value: f })} onClose={() => { move.reset(); setNaming(false); }} />}
    </Card>
  );
}

// Warnings say what about the folders would teach a model badly, with what to
// do about it.
function Warnings({ folders, photos, copies, apart, of, onOpen }: { folders: { name: string; count: bigint }[]; photos: boolean; copies: number; apart: number; of: number; onOpen: () => void }) {
  const far = lopsided(folders);
  // A camera that never moves takes photos that all look alike.
  const same = copies + apart > 0 && copies * 2 <= of;
  if (!far && !same) return null;
  return (
    <Alert color="orange" variant="light" icon={<IconAlertTriangle size={18} />}>
      <Stack gap="sm">
        {same && (
          <Group justify="space-between" gap="sm" wrap="wrap">
            <Text size="sm" className="min-w-0 flex-1 basis-60">
              <b>
                {copies === 1 ? t("1 photo looks almost the same as another one.") : copies > 1 && t("{n} photos look almost the same as another one.", { n: copies.toLocaleString() })}
                {copies > 0 && apart > 0 && " "}
                {apart === 1 ? t("1 photo is in more than one folder.") : apart > 1 && t("{n} photos are in more than one folder.", { n: apart.toLocaleString() })}
              </b>{" "}
              {copies > 0 ? t("Copies make a model seem better than it is.") : t("A model can't learn two answers for one photo.")}
            </Text>
            <Button size="xs" variant="default" onClick={onOpen}>{t("Look at them")}</Button>
          </Group>
        )}
        {far && (
          <Text size="sm">
            <b>{photos ? t("{most} has {times} times as many photos as {least}.", far) : t("{most} has {times} times as many sounds as {least}.", far)}</b>{" "}
            {t("A model leans towards the answer it sees most, so mimir makes each one in a small folder count for more when it teaches. Adding more to {least} helps the most.", far)}
          </Text>
        )}
      </Stack>
    </Alert>
  );
}

// Tab is one folder to open, with how many it holds. An extra one is no
// folder but what was done with some, and shows only when it has any.
function Tab({ label, n, on, onClick, extra }: { label: string; n?: bigint; on: boolean; onClick: () => void; extra?: boolean }) {
  if (extra && n === 0n && !on) return null;
  return (
    <Button radius="xl" size="compact-sm" fw={600} variant={on ? "filled" : "default"} color={on ? "dark" : undefined} aria-pressed={on} onClick={onClick}
      rightSection={n !== undefined && <Text span size="xs" opacity={0.7}>{n.toLocaleString()}</Text>}>{label}</Button>
  );
}
