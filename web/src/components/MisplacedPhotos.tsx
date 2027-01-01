import { Alert, Button, Group, SimpleGrid, Stack, Text } from "@mantine/core";
import { IconAlertCircle, IconArrowBackUp, IconCheck, IconFolder, IconInfoCircle } from "@tabler/icons-react";
import { useEffect, useRef, useState } from "react";

import { message } from "../api/client";
import type { FindMisplacedResponse, Media } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { either, type Step, type To } from "../lib/folders";
import { count } from "../lib/templates";
import { Photo } from "./MediaTiles";
import { MoveTo } from "./MoveTo";
import { Either, Looking, LooksCredit } from "./PhotoLooks";

// How many questions are asked at a time.
export const asked = 12;

// Question is one photo with the folder it looks like, a typical photo of its
// own folder and of that, and what was answered. An answer can be undone once
// it is saved.
type Question = { m: Media; like: string; own?: Media; other?: Media; answer?: To; undo?: Step[] };

// MisplacedPhotos asks about the photos that look more like those of another
// folder than like those of their own. Each is shown beside a typical photo of
// both, and tapping one of these says where it belongs. Nothing changes its
// place while someone is answering: what is answered stays where it was, with
// its own undo, until the next ones are asked for.
export function MisplacedPhotos({ found, settled, error, onRetry, folders, skipped, onSkip, onAnswer, onUndo }: {
  found?: FindMisplacedResponse;
  // settled is whether found is what there is now, after those skipped.
  settled: boolean;
  error?: Error;
  onRetry: () => void;
  folders: string[];
  skipped: number;
  onSkip: (n: number) => void;
  // onAnswer puts a photo where it belongs and returns how to take that back,
  // and onUndo does so and returns its name then.
  onAnswer: (m: Media, to: To) => Promise<Step[]>;
  onUndo: (undo: Step[]) => Promise<string>;
}) {
  const [questions, setQuestions] = useState<Question[]>();
  // next waits for the questions after these.
  const [next, setNext] = useState(false);
  const top = useRef<HTMLDivElement>(null);
  const ready = Boolean(found && settled && !found.fetching && found.looked === found.photos);
  useEffect(() => {
    if (!ready || !found || (questions && !next)) return;
    const typical = new Map(found.typical.map((m) => [m.folder, m]));
    setQuestions(found.misplaced.flatMap(({ media: m, like }) => m ? [{ m, like, own: typical.get(m.folder), other: typical.get(like) }] : []));
    if (next) top.current?.scrollIntoView({ block: "start", behavior: "smooth" });
    setNext(false);
  }, [ready, found, questions, next]);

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
  const go = (n: number) => { setNext(true); onSkip(n); };

  const credit = <LooksCredit />;
  if (error && !questions) {
    return (
      <Alert color="red" icon={<IconAlertCircle />}>
        <Stack gap="sm" align="flex-start">{message(error)}<Button size="xs" variant="default" onClick={onRetry}>{t("Try again")}</Button></Stack>
      </Alert>
    );
  }
  if (!found || !questions) return <Stack gap="md"><Looking found={found} />{credit}</Stack>;
  const all = count(found.photos, "photo");
  if (questions.length === 0) {
    return found.unclear ? (
      <Alert color="gray" icon={<IconInfoCircle />}>
        {t("mimir can't tell these folders apart just by looking, so it can't say which photos are in the wrong one. That happens with few photos, or when the folders look much the same. You can still teach a model with them.")}
      </Alert>
    ) : <Stack gap="md"><Alert color="teal" variant="light" icon={<IconCheck />}>{t("mimir looked at {all}, and none seems out of place.", { all })}</Alert>{credit}</Stack>;
  }
  const left = Number(found.total);
  const open = questions.filter((q) => !q.answer).length;
  const saving = !settled || questions.some((q) => Boolean(q.answer) && !q.undo);
  const ahead = Math.min(asked, left - skipped - open);
  return (
    <Stack gap="md" ref={top} style={{ scrollMarginTop: "calc(var(--app-shell-header-offset, 0px) + 1rem)" }}>
      <Text size="sm">{t("mimir looked at {all}. These look more like another folder than their own. Which one is right? Tap it.", { all })}</Text>
      <div className="grid gap-3 md:grid-cols-2" style={{ opacity: next ? 0.6 : 1 }}>
        {questions.map(({ m, like, own, other, answer: to, undo: steps }, i) => (
          <div key={i} className="min-w-0 rounded-lg p-3" style={{ background: "var(--mimir-surface)" }}>
            <Group justify="space-between" gap="xs" mb="xs" wrap="nowrap">
              <Either first={!to} one={<Text size="sm" fw={650} className="break-words">{t("Is this {folders}?", { folders: either([m.folder, like]) })}</Text>}>
                <Text size="sm" fw={650} className="flex items-center gap-1.5 break-words" role="status">
                  <IconCheck size={16} stroke={2.4} className="shrink-0" />
                  {to?.case === "folder" ? t("Moved to {folder}", { folder: to.value }) : to?.case === "stay" ? t("Stays in {folder}", { folder: m.folder }) : t("Left out")}
                </Text>
              </Either>
              <Either first={!to} end one={<MoveTo label={t("Neither")} folders={folders.filter((f) => f !== m.folder && f !== like)} busy={false} onPick={(f) => void answer(i, m, { case: "folder", value: f })} onLeaveOut={() => void answer(i, m, { case: "leaveOut", value: true })} />}>
                <Button size="compact-sm" variant="subtle" color="gray" leftSection={<IconArrowBackUp size={14} />} loading={Boolean(to) && !steps} onClick={() => { if (steps) void undo(i, m, steps); }}>{t("Undo")}</Button>
              </Either>
            </Group>
            <SimpleGrid cols={3} spacing="xs" inert={Boolean(to)} style={{ opacity: to ? 0.35 : 1 }}>
              <Photo m={m} on={false} note={to && to.case !== "stay" ? t("From {folder}", { folder: m.folder }) : t("Now in {folder}", { folder: m.folder })} />
              <Choice folder={m.folder} of={own} onPick={() => void answer(i, m, { case: "stay", value: true })} />
              <Choice folder={like} of={other} onPick={() => void answer(i, m, { case: "folder", value: like })} />
            </SimpleGrid>
          </div>
        ))}
      </div>
      <Group justify="space-between" gap="sm" wrap="wrap" mih={36}>
        <Text size="sm" c="dimmed" role="status">{saving ? t("Saving…") : left === 0 ? t("That was the last one. Your photos are ready to teach with.") : left === 1 ? t("1 question left") : t("{n} questions left", { n: left.toLocaleString() })}</Text>
        {ahead > 0 ? <Button size="xs" variant={open === 0 ? "filled" : "default"} loading={saving || next} onClick={() => go(skipped + open)}>{ahead === 1 ? t("Show the next one") : t("Show the next {n}", { n: ahead.toLocaleString() })}</Button>
          : skipped > 0 && <Button size="xs" variant="default" loading={saving || next} onClick={() => go(0)}>{t("Show those you skipped")}</Button>}
      </Group>
      {credit}
    </Stack>
  );
}

// Choice is a folder a photo may belong in, with what is mostly in it. The
// photo can be tapped as well as the button under it.
function Choice({ folder, of, onPick }: { folder: string; of?: Media; onPick: () => void }) {
  return (
    <div className="min-w-0 cursor-pointer" onClick={onPick}>
      {of ? <Photo m={of} on={false} /> : (
        <span className="flex aspect-square w-full items-center justify-center rounded-md" style={{ background: "var(--mantine-color-default-hover)" }}><IconFolder size={28} stroke={1.4} className="opacity-60" /></span>
      )}
      <Button fullWidth mt={4} size="compact-sm" variant="default" aria-label={t("It is {folder}", { folder })} title={folder}>{folder}</Button>
    </div>
  );
}
