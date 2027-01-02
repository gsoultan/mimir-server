import { Alert, Anchor, Button, Group, SimpleGrid, Stack, TagsInput, Text } from "@mantine/core";
import { IconAlertCircle, IconArrowBackUp, IconArrowLeft, IconCheck, IconSparkles } from "@tabler/icons-react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";

import { message } from "../api/client";
import { MediaView, type Media, type SortMediaResponse } from "../api/gen/mimir/v1/training_pb";
import { listMedia, sortMedia } from "../api/queries";
import { t } from "../i18n";
import { badFolder, type Step, type To } from "../lib/folders";
import { count } from "../lib/templates";
import { Photo } from "./MediaTiles";
import { MoveTo } from "./MoveTo";
import { NewFolder } from "./NewFolder";
import { Either, Looking, LooksCredit } from "./PhotoLooks";

// How many questions are asked at a time, and how many of the photos mimir is
// sure of are shown to check.
const asked = 12;
const shown = 24;

// Up to this many folders each have a button while mimir can't guess yet.
const few = 6;

// Question is one photo with the folders it looks like, and what was
// answered. An answer can be undone once it is saved.
type Question = { m: Media; likes: string[]; answer?: To; undo?: Step[] };

// Each call looks at some more of the photos, until it was at them all.
const every = ({ state: { status, data } }: { state: { status: string; data?: SortMediaResponse } }) =>
  status !== "success" || !data ? false : data.fetching ? 2000 : data.looked < data.photos ? 50 : false;
const ready = (found?: SortMediaResponse) => Boolean(found && !found.fetching && found.looked === found.photos);

// SortPhotos puts the photos that are in no folder into one with few taps:
// it asks about those mimir can tell least well, and those it is sure of are
// looked through by the folder and put in together. Nothing changes its place
// while someone is answering.
export function SortPhotos({ id, folders, loose, onAnswer, onUndo, onPutIn, onAll, onNone }: {
  id: string;
  folders: string[];
  // loose is how many are in no folder.
  loose: number;
  // onAnswer puts a photo where it belongs and returns how to take that back,
  // and onUndo does so and returns its name then.
  onAnswer: (m: Media, to: To) => Promise<Step[]>;
  onUndo: (undo: Step[]) => Promise<string>;
  onPutIn: (names: string[], folder: string) => Promise<void>;
  // onAll shows them all, to be picked by hand.
  onAll: () => void;
  // onNone is for when none is left without any question having been asked.
  // It is left out while that isn't known for certain.
  onNone?: () => void;
}) {
  // named are folders that were thought of before any photo is in them.
  const [named, setNamed] = useState<string[]>([]);
  const [questions, setQuestions] = useState<Question[]>();
  // more is how many there are to ask about after these.
  const [more, setMore] = useState(0);
  // next waits for the questions after these.
  const [next, setNext] = useState(false);
  // skip are those passed over, and doubts those someone took out of the ones
  // mimir was sure of, which are asked about next.
  const [skip, setSkip] = useState<string[]>([]);
  const [doubts, setDoubts] = useState<Question[]>([]);
  // checking is the folders whose sure photos are still to be looked at, the
  // first one now.
  const [checking, setChecking] = useState<{ left: string[]; of: number }>();
  const [naming, setNaming] = useState<number>();
  const top = useRef<HTMLDivElement>(null);
  const known = [...named, ...folders.filter((f) => !named.includes(f))];
  const waiting = !questions || next;
  const { data: found, error, isFetching, isPlaceholderData, refetch } = useQuery({
    ...sortMedia(id, "", skip, asked), enabled: known.length >= 2 && !checking && waiting, placeholderData: keepPreviousData, refetchInterval: every,
  });
  const settled = !isPlaceholderData && !isFetching && ready(found);
  useEffect(() => {
    if (!settled || !found || !waiting || checking) return;
    const asks = doubts.length >= asked ? [] : found.media.flatMap(({ media: m, likes }) => m ? [{ m, likes }] : []);
    const sure = found.sure.reduce((n, f) => n + Number(f.count), 0);
    setQuestions([...doubts, ...asks]);
    setMore(Math.max(0, Number(found.total) - sure - skip.length - asks.length));
    setDoubts([]);
    if (next) top.current?.scrollIntoView({ block: "start", behavior: "smooth" });
    setNext(false);
  }, [settled, found, waiting, checking, doubts, skip, next]);

  const idle = loose === 0 && !questions && Boolean(onNone);
  const none = useRef(onNone);
  none.current = onNone;
  useEffect(() => { if (idle) none.current?.(); }, [idle]);

  const change = (i: number, to: Partial<Question>) => setQuestions((all) => all?.map((q, k) => k === i ? { ...q, ...to } : q));
  const answer = async (i: number, m: Media, to: To) => {
    change(i, { answer: to });
    // What goes wrong is said above, and the question stands again.
    try { change(i, { undo: await onAnswer(m, to) }); } catch { change(i, { answer: undefined }); }
  };
  const undo = async (i: number, m: Media, steps: Step[]) => {
    change(i, { undo: undefined });
    try { change(i, { answer: undefined, m: { ...m, name: await onUndo(steps) } }); } catch { change(i, { undo: steps }); }
  };
  // go asks for the questions after these, which are passed over when they
  // have no answer.
  const go = (over = true) => {
    const all = questions ?? [];
    const answered = new Set(all.filter((q) => q.answer).map((q) => q.m.name));
    const open = all.filter((q) => !q.answer).map((q) => q.m.name);
    setSkip(over ? [...new Set([...skip.filter((name) => !answered.has(name)), ...open])] : []);
    setNext(true);
  };

  if (loose > 0 && known.length < 2) return <NameKinds id={id} loose={loose} folders={folders} onName={setNamed} onAll={onAll} />;
  const all = <Anchor component="button" type="button" size="sm" onClick={onAll}>{t("Show them all, to pick them yourself")}</Anchor>;
  if (error && !questions) {
    return (
      <Alert color="red" icon={<IconAlertCircle />}>
        <Stack gap="sm" align="flex-start">
          {message(error)}
          <Group gap="sm"><Button size="xs" variant="default" onClick={() => void refetch()}>{t("Try again")}</Button>{all}</Group>
        </Stack>
      </Alert>
    );
  }
  const folder = checking?.left[0];
  if (checking && folder !== undefined) {
    const on = (left: string[]) => { if (left.length === 0) setNext(true); setChecking(left.length > 0 ? { ...checking, left } : undefined); };
    return (
      <SureOnes key={folder} id={id} folder={folder} skip={skip} at={checking.of - checking.left.length + 1} of={checking.of} onBack={() => on([])} onNext={() => on(checking.left.slice(1))}
        onPutIn={async (names, odd) => {
          if (names.length > 0) await onPutIn(names, folder);
          setDoubts((d) => [...d, ...odd]);
          setSkip((s) => [...s, ...odd.map((q) => q.m.name)]);
        }} />
    );
  }
  if (!found || !questions) return <Stack gap="md"><Looking found={found} /><div>{all}</div><LooksCredit /></Stack>;

  const open = questions.filter((q) => !q.answer).length;
  const saving = questions.some((q) => Boolean(q.answer) && !q.undo);
  const sure = loose > 0 ? found.sure.reduce((n, f) => n + Number(f.count), 0) : 0;
  const ahead = Math.min(asked, more);
  const check = () => setChecking({ left: found.sure.map((f) => f.name), of: found.sure.length });
  return (
    <Stack gap="md" ref={top} style={{ scrollMarginTop: "calc(var(--app-shell-header-offset, 0px) + 1rem)" }}>
      {sure > 0 && (
        <Alert color="teal" variant="light" icon={<IconSparkles size={18} />}>
          <Group justify="space-between" gap="sm" wrap="wrap">
            <Text size="sm" className="min-w-0 flex-1 basis-60"><b>{t("mimir is sure where {what} belong.", { what: count(sure, "photo") })}</b> {t("Look at a few of them, then put them in together.")}</Text>
            <Button size="xs" loading={saving || next} onClick={check}>{t("Check them")}</Button>
          </Group>
        </Alert>
      )}
      {questions.length > 0 && (
        <Text size="sm"><b>{t("Where do these belong?")}</b> {found.guessed
          ? t("mimir is least sure about these, so your answers teach it the most.")
          : t("They look different from each other. Once a few are in each folder, mimir starts to guess.")}</Text>
      )}
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4" style={{ opacity: next ? 0.6 : 1 }}>
        {questions.map(({ m, likes, answer: to, undo: steps }, i) => {
          const unread = m.preview.length === 0;
          const options = likes.length > 0 ? likes.slice(0, 2) : !unread && known.length <= few ? known : [];
          return (
            <div key={i} className="flex min-w-0 flex-col gap-2 rounded-lg p-2 sm:p-3" style={{ background: "var(--mimir-surface)" }}>
              <div style={{ opacity: to ? 0.35 : 1 }}><Photo m={m} on={false} /></div>
              <Either first={!to} one={
                <Stack gap={4}>
                  {(options.length > 0 || unread) && (
                    <div className="grid gap-1" style={{ gridTemplateColumns: "repeat(auto-fit, minmax(min(5.25rem, 100%), 1fr))" }}>
                      {unread && <Button size="compact-sm" variant="default" onClick={() => void answer(i, m, { case: "leaveOut", value: true })}>{t("Leave out")}</Button>}
                      {options.map((f) => <Button key={f} size="compact-sm" variant="default" title={f} onClick={() => void answer(i, m, { case: "folder", value: f })}>{f}</Button>)}
                    </div>
                  )}
                  <div className="flex justify-center">
                    <MoveTo label={options.length > 0 ? t("Another folder") : t("Pick a folder")} folders={known.filter((f) => !options.includes(f))} busy={false} onPick={(f) => void answer(i, m, { case: "folder", value: f })}
                      onNew={() => setNaming(i)} onLeaveOut={() => void answer(i, m, { case: "leaveOut", value: true })} />
                  </div>
                </Stack>
              }>
                <Stack gap={4} align="center">
                  <Text size="sm" fw={650} className="flex max-w-full items-center gap-1.5 break-words" role="status">
                    <IconCheck size={16} stroke={2.4} className="shrink-0" />
                    <span className="min-w-0 break-words">{to?.case === "folder" ? to.value : t("Left out")}</span>
                  </Text>
                  <Button size="compact-sm" variant="subtle" color="gray" leftSection={<IconArrowBackUp size={14} />} loading={Boolean(to) && !steps} onClick={() => { if (steps) void undo(i, m, steps); }}>{t("Undo")}</Button>
                </Stack>
              </Either>
            </div>
          );
        })}
      </div>
      <Group justify="space-between" gap="sm" wrap="wrap" mih={36}>
        <Text size="sm" c="dimmed" role="status">{saving ? t("Saving…") : loose === 0 ? t("That was the last one. Your photos are ready to teach with.") : loose === 1 ? t("1 photo left to sort") : t("{n} photos left to sort", { n: loose.toLocaleString() })}</Text>
        {loose > 0 && (ahead > 0 || open === 0 && sure === 0 && skip.length === 0
          ? <Button size="xs" variant={open === 0 ? "filled" : "default"} loading={saving || next} onClick={() => go()}>{ahead === 0 ? t("Show the next ones") : ahead === 1 ? t("Show the next one") : t("Show the next {n}", { n: ahead.toLocaleString() })}</Button>
          : sure > 0 ? open === 0 && <Button size="xs" loading={saving || next} onClick={check}>{t("Check those mimir is sure of")}</Button>
          : open === 0 && <Button size="xs" variant="default" loading={saving || next} onClick={() => go(false)}>{t("Show those you skipped")}</Button>)}
      </Group>
      {loose > 0 && <div>{all}</div>}
      <LooksCredit />
      {naming !== undefined && questions[naming] && (
        <NewFolder what={count(1, "photo")} taken={known} busy={false} onClose={() => setNaming(undefined)}
          onName={(f) => { const q = questions[naming]; setNaming(undefined); if (q) void answer(naming, q.m, { case: "folder", value: f }); }} />
      )}
    </Stack>
  );
}

// NameKinds asks what there is to tell apart, before any photo is sorted.
function NameKinds({ id, loose, folders, onName, onAll }: { id: string; loose: number; folders: string[]; onName: (folders: string[]) => void; onAll: () => void }) {
  const [names, setNames] = useState<string[]>(folders);
  const some = useQuery(listMedia(id, MediaView.LOOSE, "", 0, 6)).data?.media ?? [];
  const bad = names.some(badFolder);
  return (
    <Stack gap="md">
      <div>
        <Text fw={700}>{t("What do these photos show?")}</Text>
        <Text size="sm">{t("Name each kind you want a model to tell apart, such as cat and dog. Each one gets a folder, and mimir helps you put {what} into them.", { what: count(loose, "photo") })}</Text>
      </div>
      {some.length > 0 && <SimpleGrid cols={{ base: 3, sm: 6 }} spacing="xs">{some.map((m) => <Photo key={m.name} m={m} on={false} />)}</SimpleGrid>}
      <form onSubmit={(e) => { e.preventDefault(); if (names.length >= 2 && !bad) onName(names); }}>
        <Stack gap="md" className="rounded-lg p-3 sm:p-4" style={{ background: "var(--mimir-surface)" }}>
          <TagsInput label={t("The kinds there are")} description={t("Type a name and press Enter, then the next one. You can add more later.")} placeholder={names.length === 0 ? t("cat") : undefined}
            value={names} onChange={(all) => setNames(all.map((n) => n.trim()).filter(Boolean))} maxLength={100} splitChars={[","]} clearable
            error={bad ? t("A folder's name can't start with a dot or have a slash in it.") : undefined} />
          <Group justify="space-between" gap="sm">
            <Anchor component="button" type="button" size="sm" onClick={onAll}>{t("Show them all, to pick them yourself")}</Anchor>
            <Button type="submit" disabled={names.length < 2 || bad}>{t("Start sorting")}</Button>
          </Group>
        </Stack>
      </form>
    </Stack>
  );
}

// SureOnes shows the photos that surely belong in a folder, those least like
// the ones in it first: when these are right so are the others, and all of
// them are put in together. When one is wrong, only the ones shown are.
function SureOnes({ id, folder, skip, at, of, onPutIn, onNext, onBack }: {
  id: string;
  folder: string;
  skip: string[];
  // at is which of the folders this is, of how many.
  at: number;
  of: number;
  // onPutIn puts these in, and the odd ones are asked about later.
  onPutIn: (names: string[], odd: Question[]) => Promise<void>;
  onNext: () => void;
  onBack: () => void;
}) {
  const [odd, setOdd] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  // What is left is read once these are put in, not while that goes on.
  const { data: found, error, isFetching, isPlaceholderData, refetch } = useQuery({ ...sortMedia(id, folder, skip, shown), enabled: !busy, placeholderData: keepPreviousData, refetchInterval: every });
  const settled = !busy && !isFetching && !isPlaceholderData && ready(found);
  const none = settled && found?.names.length === 0;
  const on = useRef(onNext);
  on.current = onNext;
  useEffect(() => { if (none) on.current(); }, [none]);
  const back = <Button size="xs" variant="subtle" color="gray" leftSection={<IconArrowLeft size={16} />} disabled={busy} onClick={onBack}>{t("Back to the questions")}</Button>;
  if (error && !found) {
    return (
      <Alert color="red" icon={<IconAlertCircle />}>
        <Stack gap="sm" align="flex-start">{message(error)}<Group gap="sm"><Button size="xs" variant="default" onClick={() => void refetch()}>{t("Try again")}</Button>{back}</Group></Stack>
      </Alert>
    );
  }
  const media = (found?.media ?? []).flatMap(({ media: m, likes }) => m ? [{ m, likes: likes.filter((f) => f !== folder) }] : []);
  const wrong = media.filter(({ m }) => odd.has(m.name));
  const right = media.filter(({ m }) => !odd.has(m.name)).map(({ m }) => m.name);
  const names = wrong.length > 0 ? right : found?.names ?? [];
  const put = async () => {
    setBusy(true);
    try {
      await onPutIn(names, wrong);
      setOdd(new Set());
      // With an odd one among them, the others are looked at too.
      if (wrong.length === 0) onNext();
    } catch { /* said above */ }
    setBusy(false);
  };
  const tap = (name: string) => setOdd((all) => {
    const next = new Set(all);
    if (!next.delete(name)) next.add(name);
    return next;
  });
  return (
    <Stack gap="md">
      <div>
        <Group gap="xs" align="baseline">
          <Text fw={700} className="break-words">{t("Do all of these belong in {folder}?", { folder })}</Text>
          {of > 1 && <Text size="sm" c="dimmed">{t("Folder {at} of {of}", { at, of })}</Text>}
        </Group>
        <Text size="sm">{!found || !ready(found) ? t("Looking at your photos…") : found.names.length > media.length
          ? t("mimir is sure about {what}. It shows the {n} that look the least usual: if they belong here, so do the others. Tap any that don't.", { what: count(found.names.length, "photo"), n: media.length })
          : t("mimir is sure about these. Tap any that don't belong here.")}</Text>
      </div>
      <Group gap="sm" justify="space-between" wrap="wrap" py={6} my={-6} className="sticky z-10" style={{ top: "var(--app-shell-header-offset, 0px)", background: "var(--mimir-sunken)" }}>
        {back}
        <Button size="xs" loading={busy || !settled} onClick={() => void put()}>{names.length === 0 && settled ? t("None of them belongs here")
          : wrong.length > 0 ? (names.length === 1 ? t("Put the other one in {folder}", { folder }) : t("Put the other {n} in {folder}", { n: names.length, folder }))
          : t("Put all {n} in {folder}", { n: names.length.toLocaleString(), folder })}</Button>
      </Group>
      <SimpleGrid cols={{ base: 3, sm: 4, md: 6 }} spacing="xs" mih={120} style={{ opacity: settled ? 1 : 0.6 }} inert={!settled}>
        {media.map(({ m }) => <Photo key={m.name} m={m} on={odd.has(m.name)} odd onPick={() => tap(m.name)} />)}
      </SimpleGrid>
    </Stack>
  );
}
