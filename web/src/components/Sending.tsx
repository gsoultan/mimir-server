import { Button, Group, Progress, Stack, Text } from "@mantine/core";
import { useEffect, useRef, useState } from "react";

import { t } from "../i18n";
import { upload } from "../lib/upload";

// OnItsWay is how much of a file is there, from 0 to 1, and whether the
// connection was lost.
export type OnItsWay = { part: number; waiting: boolean };

// useSending sends one file at a time and says how far it is. What was going
// on stops when another file is sent or the page is left.
export function useSending() {
  const [sending, setSending] = useState<OnItsWay>();
  const going = useRef<AbortController | null>(null);
  useEffect(() => () => going.current?.abort(), []);
  // run gives the id of what was sent, or undefined when it was stopped.
  const run = async (file: Blob): Promise<string | undefined> => {
    going.current?.abort();
    const ctl = new AbortController();
    going.current = ctl;
    setSending({ part: 0, waiting: false });
    try {
      return await upload(file, (part, waiting) => { if (!ctl.signal.aborted) setSending({ part, waiting }); }, ctl.signal);
    } catch (err) {
      if (ctl.signal.aborted) return undefined;
      throw err;
    } finally {
      if (going.current === ctl) setSending(undefined);
    }
  };
  return { sending, run, stop: () => going.current?.abort() };
}

// Sending shows how far that is, with a way to stop.
export function Sending({ sending, onStop }: { sending: OnItsWay; onStop: () => void }) {
  const { part, waiting } = sending;
  return (
    <Stack gap={6}>
      <Progress value={part * 100} size="sm" radius="xl" color={waiting ? "yellow" : undefined} aria-label={t("Sent")} />
      <Group justify="space-between" gap="sm" wrap="nowrap">
        <Text size="sm" c="dimmed" role={waiting ? "status" : undefined}>{waiting
          ? t("The connection was lost at {percent}%. mimir tries again by itself and goes on from there.", { percent: Math.floor(part * 100) })
          : t("Sending: {percent}%", { percent: Math.floor(part * 100) })}</Text>
        <Button variant="subtle" size="compact-sm" className="shrink-0" onClick={onStop}>{t("Stop")}</Button>
      </Group>
    </Stack>
  );
}
