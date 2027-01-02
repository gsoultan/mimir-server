import { ActionIcon, Checkbox, Group, Text, UnstyledButton } from "@mantine/core";
import { IconCheck, IconPhotoOff, IconPlayerPlay, IconX } from "@tabler/icons-react";
import { useEffect, useState, type ReactNode } from "react";

import type { Media } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { fileName } from "../lib/folders";

// usePreview is a link to the bytes of a preview, while it is shown.
function usePreview(bytes: Uint8Array, type: string) {
  const [url, setURL] = useState<string>();
  useEffect(() => {
    if (bytes.length === 0) return setURL(undefined);
    const made = URL.createObjectURL(new Blob([bytes as BlobPart], { type }));
    setURL(made);
    return () => URL.revokeObjectURL(made);
  }, [bytes, type]);
  return url;
}

// One is what to show. When it is odd, picking it says that it is wrong here.
export type One = { m: Media; on: boolean; odd?: boolean; note?: ReactNode; onPick?: () => void };

// Photo is one of a dataset, which can be picked when onPick is given.
export function Photo({ m, on, odd, note, onPick }: One) {
  const color = odd ? "var(--mantine-color-red-filled)" : "var(--mantine-primary-color-filled)";
  const src = usePreview(m.preview, "image/jpeg");
  const name = fileName(m.name);
  const picture = (
    <>
      {m.preview.length === 0 ? (
        <span className="flex aspect-square w-full flex-col items-center justify-center gap-1 rounded-md p-2 text-center" style={{ background: "var(--mantine-color-default-hover)" }}>
          <IconPhotoOff size={24} stroke={1.4} className="opacity-60" />
          <Text span size="xs" c="dimmed">{t("mimir can't read this one")}</Text>
        </span>
      ) : src ? <img src={src} alt={name} className="block aspect-square w-full rounded-md object-cover" />
        : <span className="block aspect-square w-full rounded-md" style={{ background: "var(--mantine-color-default-hover)" }} />}
      {onPick && (
        <span aria-hidden="true" className={`absolute right-1.5 top-1.5 flex size-6 items-center justify-center rounded-full border-2 border-white shadow-sm ${on ? "text-white" : ""}`}
          style={{ background: on ? color : "rgb(0 0 0 / 0.25)" }}>{on && (odd ? <IconX size={14} stroke={3} /> : <IconCheck size={14} stroke={3} />)}</span>
      )}
    </>
  );
  return (
    <div>
      {onPick ? (
        <UnstyledButton type="button" title={name} aria-pressed={on} onClick={onPick} className="relative block w-full rounded-md"
          style={on ? { outline: `3px solid ${color}`, outlineOffset: 1 } : undefined}>{picture}</UnstyledButton>
      ) : <div className="relative" title={name}>{picture}</div>}
      {note && <Text size="xs" c="dimmed" mt={4} className="break-words">{note}</Text>}
    </div>
  );
}

// Sound is the same for a sound, which can be played.
export function Sound({ m, on, note, onPick }: One) {
  const src = usePreview(m.preview, "audio/wav");
  const name = fileName(m.name);
  return (
    <Group wrap="nowrap" gap="sm" p="xs" className="rounded-md" style={{ background: on ? "var(--mantine-primary-color-light)" : "var(--mantine-color-default-hover)" }}>
      <ActionIcon variant="default" radius="xl" disabled={!src} aria-label={t("Play {name}", { name })} onClick={() => { if (src) void new Audio(src).play(); }}><IconPlayerPlay size={16} /></ActionIcon>
      <div className="min-w-0 flex-1">
        <Text size="sm" className="truncate" title={name}>{name}</Text>
        {(note || m.preview.length === 0) && <Text size="xs" c="dimmed" className="break-words">{note ?? t("mimir can't read this one")}</Text>}
      </div>
      {onPick && <Checkbox checked={on} onChange={onPick} aria-label={t("Select {name}", { name })} />}
    </Group>
  );
}
