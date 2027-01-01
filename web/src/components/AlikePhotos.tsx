import { Button, SimpleGrid, Text } from "@mantine/core";

import type { AlikeMedia } from "../api/gen/mimir/v1/training_pb";
import { locale, t } from "../i18n";
import { count } from "../lib/templates";
import { Photo } from "./MediaTiles";

// either joins folders as people do: "cat or dog".
const either = new Intl.ListFormat(locale, { type: "disjunction" });

// How many photos of a group stand next to each other in half the width.
const narrow = 3;

// AlikePhotos shows photos that look almost the same side by side. Those in
// more than one folder come first: someone has to say which folder is right,
// and the others are left out. Of the rest the largest file is the one to keep.
export function AlikePhotos({ groups, picked, onPick, onLeaveOut, busy, fading }: {
  groups: AlikeMedia[];
  picked: Set<string>;
  onPick: (name: string) => void;
  onLeaveOut: (names: string[]) => void;
  busy: boolean;
  fading: boolean;
}) {
  return (
    <div className="grid grid-flow-row-dense gap-3 md:grid-cols-2" style={{ opacity: fading ? 0.6 : 1 }}>
      {groups.map((g) => {
        const folders = [...new Set(g.media.map((m) => m.folder))];
        const wide = g.media.length > narrow;
        const more = Number(g.count) - g.media.length;
        return (
          <div key={g.media[0]?.name} className={`min-w-0 rounded-lg p-3 ${wide ? "md:col-span-2" : ""}`} style={{ background: "var(--mimir-surface)" }}>
            <Text size="sm" fw={650} mb="xs" className="break-words">
              {g.apart ? t("Is this {folders}?", { folders: either.format(folders) }) : t("{what} in {folder}", { what: count(g.count, "photo"), folder: folders[0] })}
            </Text>
            <SimpleGrid cols={wide ? { base: 3, sm: 4, md: 6 } : narrow} spacing="xs">
              {g.media.map((m, i) => {
                const first = g.media.findIndex((o) => o.folder === m.folder) === i;
                return (
                  <div key={m.name} className="min-w-0">
                    <Photo m={m} on={picked.has(m.name)} note={g.apart ? (first ? undefined : m.folder) : i === 0 ? t("The best one") : t("A copy")} onPick={() => onPick(m.name)} />
                    {g.apart && first && (
                      <Button fullWidth mt={4} size="compact-sm" variant="default" loading={busy} aria-label={t("It is {folder}", { folder: m.folder })} title={m.folder}
                        onClick={() => onLeaveOut(g.media.filter((o) => o.folder !== m.folder).map((o) => o.name))}>{m.folder}</Button>
                    )}
                  </div>
                );
              })}
            </SimpleGrid>
            {more > 0 && <Text size="xs" c="dimmed" mt="xs">{t("and {n} more", { n: more.toLocaleString() })}</Text>}
          </div>
        );
      })}
    </div>
  );
}
