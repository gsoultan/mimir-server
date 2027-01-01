import { createClient } from "@connectrpc/connect";
import {
  Alert, Anchor, Button, Card, Checkbox, Group, Loader, Menu, Modal, Pagination, ScrollArea, SimpleGrid, Stack, Text, TextInput,
} from "@mantine/core";
import { IconAlertCircle, IconAlertTriangle, IconArrowBackUp, IconCheck, IconChevronDown, IconFolder, IconFolderPlus } from "@tabler/icons-react";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { message, transport } from "../api/client";
import { DatasetKind, DatasetService, MediaView, type Dataset } from "../api/gen/mimir/v1/training_pb";
import { allDatasetQueries, findAlike, listMedia } from "../api/queries";
import { t } from "../i18n";
import { lopsided, undoing, type Step, type To } from "../lib/folders";
import { count } from "../lib/templates";
import { AlikePhotos } from "./AlikePhotos";
import { Photo, Sound } from "./MediaTiles";

const datasets = createClient(DatasetService, transport);

// How many a page shows: a number that fills rows of 3, 4 and 6.
const perPage = 24;
// How many groups of photos that look the same a page shows.
const groupsPerPage = 12;
// From this many folders on, the list to move to can be searched.
const many = 9;

// MediaFolders shows the photos or sounds of a dataset by the folder they
// are in, which is the answer they teach. Those in the wrong one are picked
// and moved, or left out, and each move can be undone.
export function MediaFolders({ d }: { d: Dataset }) {
  const queryClient = useQueryClient();
  const photos = d.kind === DatasetKind.PHOTOS;
  const say = (n: number | bigint) => count(n, photos ? "photo" : "sound");
  const [at, setAt] = useState<{ view: MediaView; folder: string }>({ view: MediaView.FOLDER, folder: "" });
  // alike shows the photos that look almost the same, rather than a folder.
  const [alike, setAlike] = useState(false);
  const [page, setPage] = useState(1);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  // whole is the folder picked with everything on its other pages too.
  const [whole, setWhole] = useState(false);
  const [naming, setNaming] = useState(false);
  const [done, setDone] = useState<{ says: string; undo: Step[] }>();
  const { data, error, isPlaceholderData } = useQuery({ ...listMedia(d.id, at.view, at.folder, alike ? 0 : (page - 1) * perPage, perPage), placeholderData: keepPreviousData });
  // A version is what a run learned from, so it stays as it was.
  const fixed = Boolean(d.versionOf);
  const same = useQuery({ ...findAlike(d.id, alike ? (page - 1) * groupsPerPage : 0, groupsPerPage), enabled: photos && !fixed, placeholderData: keepPreviousData });
  const clear = () => { setPicked(new Set()); setWhole(false); };
  const go = (view: MediaView, folder = "") => { setAt({ view, folder }); setAlike(false); setPage(1); clear(); };
  const openAlike = () => { setAlike(true); setPage(1); clear(); };

  const move = useMutation({
    mutationFn: async ({ steps, from = "", copies = false }: { steps: Step[]; from?: string; copies?: boolean; says: string; stay?: string; view?: MediaView }) => {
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
      setDone({ says, undo: view === undefined ? [] : undoing(view, now) });
      setNaming(false);
      clear();
      await queryClient.invalidateQueries({ queryKey: allDatasetQueries });
    },
    // Another person may have moved some, so what is there is read again.
    onError: () => queryClient.invalidateQueries({ queryKey: allDatasetQueries }),
  });

  const total = Number((alike ? same.data?.total : data?.total) ?? 0);
  const each = alike ? groupsPerPage : perPage;
  const pages = Math.max(1, Math.ceil(total / each));
  const settled = alike ? same.data && !same.isPlaceholderData : data && !isPlaceholderData;
  useEffect(() => { if (settled && page > pages) setPage(pages); }, [settled, page, pages]);

  if (error && !data) return <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>;
  if (!data) return <Card withBorder radius="lg" padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{photos ? t("Opening the photos…") : t("Opening the sounds…")}</Text></Group></Card>;

  const inFolder = !alike && at.view === MediaView.FOLDER;
  const media = alike ? (same.data?.groups ?? []).flatMap((g) => g.media) : data.media;
  const chosen = media.filter((m) => picked.has(m.name));
  const n = whole ? total : chosen.length;
  const others = data.folders.filter((f) => !inFolder || f.name !== data.folder);
  const view = alike ? MediaView.FOLDER : at.view;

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
        <ScrollArea.Autosize mah={160}>
          <div role="group" aria-label={t("Folders")} className="flex flex-wrap gap-1.5">
            {data.folders.map((f) => <Tab key={f.name} label={f.name} n={f.count} on={inFolder && f.name === data.folder} onClick={() => go(MediaView.FOLDER, f.name)} />)}
            {data.moved + data.leftOut + data.loose + (same.data?.total ?? 0n) > 0n && <span aria-hidden="true" className="mx-1 w-px self-stretch" style={{ background: "var(--mimir-line)" }} />}
            <Tab label={t("Look the same")} n={same.data?.total ?? 0n} on={alike} onClick={openAlike} extra />
            <Tab label={t("Moved")} n={data.moved} on={!alike && at.view === MediaView.MOVED} onClick={() => go(MediaView.MOVED)} extra />
            <Tab label={t("Left out")} n={data.leftOut} on={!alike && at.view === MediaView.LEFT_OUT} onClick={() => go(MediaView.LEFT_OUT)} extra />
            <Tab label={t("In no folder")} n={data.loose} on={!alike && at.view === MediaView.LOOSE} onClick={() => go(MediaView.LOOSE)} extra />
          </div>
        </ScrollArea.Autosize>

        {error && <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert>}
        {move.error && !naming && <Alert color="red" icon={<IconAlertCircle />} withCloseButton onClose={() => move.reset()}>{message(move.error)}</Alert>}
        {done && !move.error && (
          <Alert color="teal" variant="light" icon={<IconCheck />} withCloseButton onClose={() => setDone(undefined)} role="status">
            <Group justify="space-between" gap="sm" wrap="wrap">
              <Text size="sm" className="min-w-0 flex-1 basis-60"><b>{done.says}</b> {t("Models you taught before stay as they are. Teach again to use the change.")}</Text>
              {done.undo.length > 0 && (
                <Button size="xs" variant="default" leftSection={<IconArrowBackUp size={16} />} loading={move.isPending}
                  onClick={() => move.mutate({ steps: done.undo, says: t("Undone.") })}>{t("Undo")}</Button>
              )}
            </Group>
          </Alert>
        )}

        {inFolder && !fixed && <Warnings folders={data.folders} photos={photos} copies={copies} apart={Number(same.data?.apart ?? 0)} of={Number(same.data?.photos ?? 0)} onOpen={openAlike} />}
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

        {media.length === 0 ? <Text size="sm" c="dimmed">{alike && !same.data ? t("Looking for photos that are almost the same…") : t("Nothing here any more.")}</Text> : alike && same.data ? (
          <AlikePhotos groups={same.data.groups} picked={picked} onPick={pick} onLeaveOut={leaveOut} busy={move.isPending} fading={same.isPlaceholderData} />
        ) : (
          <SimpleGrid cols={photos ? { base: 3, sm: 4, md: 6 } : { base: 1, sm: 2, lg: 3 }} spacing="xs" style={{ opacity: isPlaceholderData ? 0.6 : 1 }}>
            {data.media.map((m) => {
              const was = m.moved || at.view === MediaView.LEFT_OUT ? (m.cameFrom ? t("From {folder}", { folder: m.cameFrom }) : t("From no folder")) : undefined;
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
            {t("A model leans towards the answer it sees most. Add more to {least}, or leave some of {most} out.", far)}
          </Text>
        )}
      </Stack>
    </Alert>
  );
}

// Tab is one folder to open, with how many it holds. An extra one is no
// folder but what was done with some, and shows only when it has any.
function Tab({ label, n, on, onClick, extra }: { label: string; n: bigint; on: boolean; onClick: () => void; extra?: boolean }) {
  if (extra && n === 0n && !on) return null;
  return (
    <Button radius="xl" size="compact-sm" fw={600} variant={on ? "filled" : "default"} color={on ? "dark" : undefined} aria-pressed={on} onClick={onClick}
      rightSection={<Text span size="xs" opacity={0.7}>{n.toLocaleString()}</Text>}>{label}</Button>
  );
}

// MoveTo lists the folders the picked ones may belong in, and a new one.
function MoveTo({ folders, busy, onPick, onNew }: { folders: string[]; busy: boolean; onPick: (folder: string) => void; onNew: () => void }) {
  const [q, setQ] = useState("");
  const shown = folders.filter((f) => f.toLowerCase().includes(q.trim().toLowerCase()));
  return (
    <Menu position="bottom-end" withinPortal onClose={() => setQ("")}>
      <Menu.Target>
        <Button size="xs" loading={busy} rightSection={<IconChevronDown size={14} />}>{t("Move to")}</Button>
      </Menu.Target>
      <Menu.Dropdown maw={320}>
        {folders.length >= many && <TextInput size="xs" mb={4} placeholder={t("Find a folder")} aria-label={t("Find a folder")} value={q} onChange={(e) => setQ(e.currentTarget.value)} />}
        <ScrollArea.Autosize mah={260}>
          {shown.map((f) => <Menu.Item key={f} leftSection={<IconFolder size={16} />} onClick={() => onPick(f)}>{f}</Menu.Item>)}
        </ScrollArea.Autosize>
        {shown.length > 0 && <Menu.Divider />}
        <Menu.Item leftSection={<IconFolderPlus size={16} />} onClick={onNew}>{t("A new folder…")}</Menu.Item>
      </Menu.Dropdown>
    </Menu>
  );
}

function NewFolder({ what, taken, busy, error, onName, onClose }: { what: string; taken: string[]; busy: boolean; error?: string; onName: (name: string) => void; onClose: () => void }) {
  const [name, setName] = useState("");
  const same = taken.includes(name.trim());
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Move {what} to a new folder", { what })}</Text>} radius="lg" centered>
      <form onSubmit={(e) => { e.preventDefault(); if (name.trim()) onName(name.trim()); }}>
        <Stack gap="md">
          <TextInput data-autofocus label={t("Name of the folder")} description={same ? t("There is a folder with this name, so they are added to it.") : t("It becomes an answer models can learn to give.")}
            maxLength={100} value={name} error={error} onChange={(e) => setName(e.currentTarget.value)} />
          <Group justify="flex-end">
            <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
            <Button type="submit" loading={busy} disabled={!name.trim()}>{t("Move")}</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}
