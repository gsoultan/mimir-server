import { ActionIcon, Autocomplete, Badge, Button, Group, ScrollArea, Stack, Text, UnstyledButton } from "@mantine/core";
import { IconArrowLeft, IconArrowRight, IconPhotoPlus, IconTrash, IconX } from "@tabler/icons-react";
import { useEffect, useMemo, useRef, useState, type PointerEvent } from "react";

import { t } from "../i18n";
import { count } from "../lib/templates";
import { pathOf, zip } from "../lib/zip";

// A box over something in a photo, as shares of the photo's width and
// height, so it stays put however big the photo is shown.
export type Mark = { label: string; x: number; y: number; w: number; h: number };

type Photo = { file: File; path: string; url: string; marks: Mark[]; size?: [number, number] };

// The boxes the way a boxes.csv says them: a row for each box, in the
// photo's own pixels, and a row with nothing in "what" for a photo with
// nothing wrong in it.
export function boxesCsv(photos: { path: string; marks: Mark[]; size?: [number, number] }[]): string {
  const cell = (s: string) => (/[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s);
  const rows = ["photo,what,left,top,width,height"];
  for (const p of photos) {
    const [pw, ph] = p.size ?? [0, 0];
    if (p.marks.length === 0 || !pw || !ph) {
      rows.push(`${cell(p.path)},,,,,`);
      continue;
    }
    for (const m of p.marks) {
      const left = Math.round(m.x * pw), top = Math.round(m.y * ph);
      const width = Math.max(1, Math.round(m.w * pw)), height = Math.max(1, Math.round(m.h * ph));
      rows.push([cell(p.path), cell(m.label), left, top, width, height].join(","));
    }
  }
  return rows.join("\n") + "\n";
}

// How many photos and boxes there are, and photos with nothing wrong.
function tally(photos: number, boxes: number, clean: number) {
  return `${count(photos, "photo")} · ${count(boxes, "box", "boxes")} · ${t("{n} with nothing wrong", { n: clean })}`;
}

// The least a box is across, as a share of the photo shown, for a drag to
// count as one and not a click.
const LeastDrag = 0.005;

// BoxMarker lets someone pick photos and drag a box over each thing in
// them, such as a defect, then hands back a ZIP of the photos and a
// boxes.csv, as the upload of photos with boxes takes it.
export function BoxMarker({ onDone }: { onDone: (zipped: Uint8Array, summary: string) => void }) {
  const [photos, setPhotos] = useState<Photo[]>([]);
  const [at, setAt] = useState(0);
  const [label, setLabel] = useState("defect");
  const [picked, setPicked] = useState(-1);
  const [drag, setDrag] = useState<{ x0: number; y0: number; x: number; y: number }>();
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const area = useRef<HTMLDivElement>(null);
  const photo = photos[at];

  // Photos shown through object URLs, let go when they are dropped.
  useEffect(() => () => photos.forEach((p) => URL.revokeObjectURL(p.url)), []); // eslint-disable-line react-hooks/exhaustive-deps

  const labels = useMemo(() => [...new Set(photos.flatMap((p) => p.marks.map((m) => m.label)))], [photos]);
  const boxes = photos.reduce((n, p) => n + p.marks.length, 0);
  const marked = photos.filter((p) => p.marks.length > 0).length;

  function add(files: File[]) {
    const known = new Set(photos.map((p) => p.path));
    const fresh = files
      .filter((f) => /\.(jpe?g|png|gif)$/i.test(f.name))
      .map((f) => ({ file: f, path: pathOf(f), url: URL.createObjectURL(f), marks: [] as Mark[] }))
      .filter((p) => !known.has(p.path));
    setPhotos((ps) => [...ps, ...fresh]);
  }

  function change(i: number, f: (p: Photo) => Photo) {
    setPhotos((ps) => ps.map((p, j) => (j === i ? f(p) : p)));
  }

  function go(i: number) {
    setAt(Math.max(0, Math.min(photos.length - 1, i)));
    setPicked(-1);
    setDrag(undefined);
  }

  // Where a pointer is on the photo, as shares of it.
  function place(e: PointerEvent) {
    const r = area.current!.getBoundingClientRect();
    const share = (v: number) => Math.max(0, Math.min(1, v));
    return { x: share((e.clientX - r.left) / r.width), y: share((e.clientY - r.top) / r.height) };
  }

  function down(e: PointerEvent) {
    if (e.button !== 0) return;
    const p = place(e);
    area.current!.setPointerCapture(e.pointerId);
    setDrag({ x0: p.x, y0: p.y, x: p.x, y: p.y });
    setPicked(-1);
  }

  function move(e: PointerEvent) {
    if (!drag) return;
    const p = place(e);
    setDrag({ ...drag, x: p.x, y: p.y });
  }

  function up() {
    if (!drag || !photo) return;
    const m = { label: label.trim() || "defect", x: Math.min(drag.x0, drag.x), y: Math.min(drag.y0, drag.y), w: Math.abs(drag.x - drag.x0), h: Math.abs(drag.y - drag.y0) };
    setDrag(undefined);
    if (m.w < LeastDrag || m.h < LeastDrag) return;
    change(at, (p) => ({ ...p, marks: [...p.marks, m] }));
    setPicked(photo.marks.length);
  }

  function drop(i: number) {
    change(at, (p) => ({ ...p, marks: p.marks.filter((_, j) => j !== i) }));
    setPicked(-1);
  }

  // Arrow keys go between photos; Delete takes away the box picked.
  useEffect(() => {
    function key(e: KeyboardEvent) {
      const typing = e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement;
      if (typing) return;
      if (e.key === "ArrowRight") go(at + 1);
      else if (e.key === "ArrowLeft") go(at - 1);
      else if ((e.key === "Delete" || e.key === "Backspace") && picked >= 0) drop(picked);
    }
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  async function done() {
    setBusy(true);
    try {
      const entries = await Promise.all(photos.map(async (p) => ({ path: p.path, data: new Uint8Array(await p.file.arrayBuffer()) })));
      entries.push({ path: "boxes.csv", data: new TextEncoder().encode(boxesCsv(photos)) });
      const clean = photos.length - marked;
      onDone(zip(entries), tally(photos.length, boxes, clean));
    } finally {
      setBusy(false);
    }
  }

  const box = (m: { x: number; y: number; w: number; h: number }) => ({ left: `${m.x * 100}%`, top: `${m.y * 100}%`, width: `${m.w * 100}%`, height: `${m.h * 100}%` });

  return (
    <Stack gap="sm">
      <input ref={input} type="file" multiple hidden accept="image/jpeg,image/png,image/gif" onChange={(e) => { add(Array.from(e.currentTarget.files ?? [])); e.currentTarget.value = ""; }} />
      <Group justify="space-between" wrap="wrap">
        <Button variant="default" leftSection={<IconPhotoPlus size={18} />} onClick={() => input.current?.click()}>{photos.length ? t("Add more photos") : t("Pick photos")}</Button>
        <Autocomplete
          label={t("What the next box shows")}
          data={labels}
          value={label}
          onChange={setLabel}
          w={260}
        />
      </Group>
      {photos.length === 0 ? (
        <Text size="sm" c="dimmed">{t("Pick the photos to teach from, with defects and without. Then drag a box over each defect. A photo with no box counts as one with nothing wrong.")}</Text>
      ) : (
        <div className="grid gap-3 md:grid-cols-[180px_1fr]">
          <ScrollArea h={480} type="auto" className="rounded-md border border-[var(--mantine-color-default-border)]">
            <Stack gap={2} p={4}>
              {photos.map((p, i) => (
                <UnstyledButton key={p.path} onClick={() => go(i)} className={`flex items-center gap-2 rounded px-1 py-1 ${i === at ? "bg-[var(--mantine-color-teal-light)]" : ""}`}>
                  <img src={p.url} alt="" className="h-8 w-8 shrink-0 rounded object-cover" />
                  <Text size="xs" truncate className="flex-1">{p.path}</Text>
                  {p.marks.length > 0 && <Badge size="xs" color="orange" variant="light">{p.marks.length}</Badge>}
                </UnstyledButton>
              ))}
            </Stack>
          </ScrollArea>
          {photo && (
            <Stack gap="xs">
              <div
                ref={area}
                className="relative select-none self-start touch-none cursor-crosshair"
                onPointerDown={down}
                onPointerMove={move}
                onPointerUp={up}
              >
                <img
                  src={photo.url}
                  alt={photo.path}
                  draggable={false}
                  className="block max-h-[480px] max-w-full rounded-md"
                  onLoad={(e) => { const img = e.currentTarget; change(at, (p) => (p.size ? p : { ...p, size: [img.naturalWidth, img.naturalHeight] })); }}
                />
                {photo.marks.map((m, i) => (
                  <div
                    key={i}
                    className={`absolute rounded-sm border-2 ${i === picked ? "border-[var(--mantine-color-red-6)]" : "border-[var(--mantine-color-orange-5)]"}`}
                    style={box(m)}
                    onPointerDown={(e) => { e.stopPropagation(); setPicked(i); }}
                  >
                    <span className="absolute left-0 top-0 -translate-y-full whitespace-nowrap rounded-sm bg-[var(--mantine-color-orange-7)] px-1 text-xs text-white">{m.label}</span>
                    {i === picked && (
                      <ActionIcon size="xs" color="red" variant="filled" className="absolute -bottom-2 -right-2" aria-label={t("Take this box away")} onPointerDown={(e) => e.stopPropagation()} onClick={() => drop(i)}>
                        <IconX size={12} />
                      </ActionIcon>
                    )}
                  </div>
                ))}
                {drag && <div className="absolute border-2 border-dashed border-[var(--mantine-color-orange-5)]" style={box({ x: Math.min(drag.x0, drag.x), y: Math.min(drag.y0, drag.y), w: Math.abs(drag.x - drag.x0), h: Math.abs(drag.y - drag.y0) })} />}
              </div>
              <Group justify="space-between" wrap="wrap" gap="xs">
                <Group gap="xs">
                  <ActionIcon variant="default" aria-label={t("Previous photo")} disabled={at === 0} onClick={() => go(at - 1)}><IconArrowLeft size={16} /></ActionIcon>
                  <Text size="sm">{t("Photo {n1} of {n2}", { n1: at + 1, n2: photos.length })}</Text>
                  <ActionIcon variant="default" aria-label={t("Next photo")} disabled={at === photos.length - 1} onClick={() => go(at + 1)}><IconArrowRight size={16} /></ActionIcon>
                </Group>
                <Group gap="xs">
                  {photo.marks.length > 0 && <Button size="xs" variant="subtle" color="gray" onClick={() => change(at, (p) => ({ ...p, marks: [] }))}>{t("Clear the boxes")}</Button>}
                  <Button size="xs" variant="subtle" color="red" leftSection={<IconTrash size={14} />} onClick={() => { URL.revokeObjectURL(photo.url); setPhotos((ps) => ps.filter((_, j) => j !== at)); setAt((a) => Math.max(0, Math.min(a, photos.length - 2))); setPicked(-1); }}>{t("Leave this photo out")}</Button>
                </Group>
              </Group>
              <Text size="xs" c="dimmed">{photo.marks.length === 0 ? t("No box: this photo counts as one with nothing wrong. Drag over a defect to box it.") : t("Drag to add a box. Click a box, then press Delete, to take it away. The arrow keys go to the next or previous photo.")}</Text>
            </Stack>
          )}
        </div>
      )}
      <Group justify="space-between" wrap="wrap">
        <Text size="sm" c="dimmed">{tally(photos.length, boxes, photos.length - marked)}</Text>
        <Button loading={busy} disabled={photos.length === 0 || boxes === 0} onClick={() => void done()}>{t("Use these photos and boxes")}</Button>
      </Group>
    </Stack>
  );
}
