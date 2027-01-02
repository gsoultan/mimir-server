import { Button, Group, Progress, Stack, Text } from "@mantine/core";
import { useEffect, useRef, useState } from "react";

import { t } from "../i18n";
import { bytes } from "../lib/format";
import { smaller, type Smaller } from "../lib/shrink";

// Making is how far mimir is with making photos smaller, and how large they
// were together. It doesn't know how many there are at first.
export type Making = { from: number; done: number; all: number };

// useSmaller makes photos smaller in the browser, and says how far it is. What
// was going on stops when other photos are picked or the page is left.
export function useSmaller() {
  const [making, setMaking] = useState<Making>();
  const going = useRef<AbortController | null>(null);
  useEffect(() => () => going.current?.abort(), []);
  // run gives the smaller photos, or undefined when it was stopped.
  const run = async (files: File[]): Promise<Smaller | undefined> => {
    going.current?.abort();
    const ctl = new AbortController();
    going.current = ctl;
    const from = files.reduce((n, f) => n + f.size, 0);
    setMaking({ from, done: 0, all: 0 });
    try {
      return await smaller(files, (done, all) => { if (!ctl.signal.aborted) setMaking({ from, done, all }); }, ctl.signal);
    } catch (err) {
      if (ctl.signal.aborted) return undefined;
      throw err;
    } finally {
      if (going.current === ctl) setMaking(undefined);
    }
  };
  return { making, run, stop: () => going.current?.abort() };
}

// Shrinking shows how far that is, with a way to stop.
export function Shrinking({ making, onStop }: { making: Making; onStop: () => void }) {
  const { from, done, all } = making;
  return (
    <Stack gap={6}>
      <Text size="sm">{t("These photos come to {size}, so mimir makes them smaller before it sends them.", { size: bytes(from) })}</Text>
      <Progress value={all ? (done / all) * 100 : 0} size="sm" radius="xl" aria-label={t("Photos made smaller")} />
      <Group justify="space-between" gap="sm">
        <Text size="sm" c="dimmed">{all ? t("{done} of {all} photos", { done: done.toLocaleString(), all: all.toLocaleString() }) : t("Looking at the photos…")}</Text>
        <Button variant="subtle" size="compact-sm" onClick={onStop}>{t("Stop")}</Button>
      </Group>
    </Stack>
  );
}
