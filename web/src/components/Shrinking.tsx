import { Button, Group, Progress, Stack, Text } from "@mantine/core";
import { useEffect, useRef, useState } from "react";

import { t } from "../i18n";
import { bytes } from "../lib/format";
import { Plenty, smaller } from "../lib/shrink";
import { MaxZip, packed } from "../lib/zip";

// Packing is how far mimir is with the ZIP to send, and how large what goes in
// was. It makes photos smaller for it, or takes them as they are. It doesn't
// know how many there are at first.
export type Packing = { from: number; done: number; all: number; smaller: boolean };

// Packed is the ZIP to send. One with photos that were made smaller says how
// many they are and how long their longer side is now.
export type Packed = { file: Blob; smaller?: { count: number; side: number } };

const sizeOf = (files: File[]) => files.reduce((n, f) => n + f.size, 0);

// usePacking makes the ZIP to send of what was picked, and says how far it is.
// What was going on stops when something else is picked or the page is left.
export function usePacking() {
  const [packing, setPacking] = useState<Packing>();
  const going = useRef<AbortController | null>(null);
  const whole = useRef(false);
  useEffect(() => () => going.current?.abort(), []);

  const step = async <T,>(files: File[], small: boolean, work: (progress: (done: number, all: number) => void, signal: AbortSignal) => Promise<T>): Promise<T | undefined> => {
    going.current?.abort();
    const ctl = new AbortController();
    going.current = ctl;
    const from = sizeOf(files);
    let told = 0;
    // Thousands of small files go by in no time, so not each of them is shown.
    const tell = (done: number, all: number) => {
      if (ctl.signal.aborted || from <= Plenty || Date.now() - told < 100) return;
      told = Date.now();
      setPacking({ from, done, all, smaller: small });
    };
    tell(0, 0);
    try {
      return await work(tell, ctl.signal);
    } catch (err) {
      if (ctl.signal.aborted) return undefined;
      throw err;
    } finally {
      if (going.current === ctl) setPacking(undefined);
    }
  };
  // asTheyAre packs the files without making any smaller.
  const asTheyAre = async (files: File[]): Promise<Packed | undefined> => {
    const file = await step(files, false, (progress, signal) => packed(files, progress, signal));
    return file && { file };
  };
  // run packs the files, and makes them smaller first when they are photos and
  // large together. It gives undefined when it was stopped.
  const run = async (files: File[], photos: boolean): Promise<Packed | undefined> => {
    if (!photos || sizeOf(files) <= Plenty) return asTheyAre(files);
    whole.current = false;
    const made = await step(files, true, (progress, signal) => smaller(files, progress, signal));
    if (made) return { file: made.file, smaller: made };
    return whole.current ? asTheyAre(files) : undefined;
  };
  const stop = () => going.current?.abort();
  return { packing, run, asTheyAre, stop, keep: () => { whole.current = true; stop(); } };
}

// canKeep says whether files can be sent without making them smaller.
export const canKeep = (files: File[]) => sizeOf(files) <= MaxZip;

// Shrinking shows how far that is, with a way to stop, and one to send photos
// as they are where there is room for that.
export function Shrinking({ packing, onStop, onKeep }: { packing: Packing; onStop: () => void; onKeep: () => void }) {
  const { from, done, all, smaller } = packing;
  return (
    <Stack gap={6}>
      <Text size="sm">{smaller
        ? t("These photos come to {size}, so mimir makes them smaller before it sends them.", { size: bytes(from) })
        : t("Packing {size} into one file to send.", { size: bytes(from) })}</Text>
      <Progress value={all ? (done / all) * 100 : 0} size="sm" radius="xl" aria-label={smaller ? t("Photos made smaller") : t("Files packed")} />
      <Group justify="space-between" gap="sm">
        <Text size="sm" c="dimmed">{!smaller ? (all ? t("{done} of {all} files", { done: done.toLocaleString(), all: all.toLocaleString() }) : "") : all ? t("{done} of {all} photos", { done: done.toLocaleString(), all: all.toLocaleString() }) : t("Looking at the photos…")}</Text>
        <Group gap="xs">
          {smaller && from <= MaxZip && <Button variant="subtle" size="compact-sm" onClick={onKeep}>{t("Send them as they are")}</Button>}
          <Button variant="subtle" size="compact-sm" onClick={onStop}>{t("Stop")}</Button>
        </Group>
      </Group>
    </Stack>
  );
}
