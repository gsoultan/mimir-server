import { Anchor, Progress, Text } from "@mantine/core";
import { useQuery } from "@tanstack/react-query";
import { useRef, type ReactNode } from "react";

import { listArchitectures } from "../api/queries";
import { t } from "../i18n";
import { bytes, duration } from "../lib/format";
import { count } from "../lib/templates";

// useLooks is the ready-made network that looks at photos.
const useLooks = () => useQuery(listArchitectures).data?.architectures.find((a) => a.startsFrom && a.input === "image")?.startsFrom;

// LooksCredit says what looks at the photos, where, and who made it.
export function LooksCredit() {
  const looks = useLooks();
  return looks && (
    <Text size="xs" c="dimmed">
      {t("They are looked at on your own server, with {name} by {maker}. It learned from {source}, which has terms of its own.", { name: looks.name, maker: looks.madeBy, source: looks.learnedFrom })}{" "}
      <Anchor href={looks.page} target="_blank" rel="noreferrer" size="xs">{t("About {name}", { name: looks.name })}</Anchor>
    </Text>
  );
}

// Looking says how far looking at the photos is, and how long it still takes
// at the speed so far.
export function Looking({ found }: { found?: { looked: bigint; photos: bigint; fetching: boolean } }) {
  const looks = useLooks();
  const size = looks && bytes(looks.sizeBytes);
  const began = useRef<{ at: number; looked: number }>(undefined);
  const looked = Number(found?.looked ?? 0);
  const photos = Number(found?.photos ?? 0);
  if (looked > 0 && !began.current) began.current = { at: Date.now(), looked };
  const since = began.current;
  const left = since && looked > since.looked ? (photos - looked) * (Date.now() - since.at) / (looked - since.looked) / 1000 : undefined;
  return (
    <div role="status">
      <Text size="sm" fw={650}>{found?.fetching ? (size ? t("Downloading what looks at your photos, {size}. This happens once.", { size }) : t("Downloading what looks at your photos. This happens once.")) : t("Looking at your photos…")}</Text>
      <Progress mt="xs" size="lg" radius="xl" value={photos > 0 && !found?.fetching ? (100 * looked) / photos : 100} animated={!photos || found?.fetching || looked === 0} aria-label={t("How many photos mimir looked at")} />
      <Text size="sm" c="dimmed" mt={6}>
        {looked > 0 ? t("{looked} of {photos}", { looked: looked.toLocaleString(), photos: count(photos, "photo") }) : " "}
        {left !== undefined && <> · {left < 60 ? t("less than a minute left") : t("about {time} left", { time: duration(left) })}</>}
      </Text>
    </div>
  );
}

// Either shows one of two things where the larger of them fits, so that
// nothing beside or under them moves when they change.
export function Either({ first, end, one, children }: { first: boolean; end?: boolean; one: ReactNode; children: ReactNode }) {
  const place = (shown: boolean) => ({ className: `col-start-1 row-start-1 min-w-0 self-center ${end ? "justify-self-end" : ""}`, style: shown ? undefined : { visibility: "hidden" as const } });
  return <div className={`grid ${end ? "shrink-0" : "min-w-0"}`}><div {...place(first)}>{one}</div><div {...place(!first)}>{children}</div></div>;
}
