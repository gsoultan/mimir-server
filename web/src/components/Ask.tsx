import { ConnectError } from "@connectrpc/connect";
import { Alert, Autocomplete, Button, Card, FileInput, Group, NumberInput, Progress, SegmentedControl, Select, SimpleGrid, Stack, Text, Textarea, TextInput, Title } from "@mantine/core";
import { IconAlertCircle, IconDice5, IconMusic, IconPhoto, IconPlayerPlay } from "@tabler/icons-react";
import { useMutation } from "@tanstack/react-query";
import { useEffect, useRef, useState, type ReactNode } from "react";

import { message } from "../api/client";
import type { Architecture, Column, Model } from "../api/gen/mimir/v1/model_pb";
import { fieldText } from "../lib/cells";
import { exampleRow } from "../lib/example";
import { percent } from "../lib/format";
import { columnLabel as label } from "../lib/whatif";
import { DrawPad, type DrawPadHandle } from "./DrawPad";
import { WhatIf } from "./WhatIf";
import { WhyAnswer } from "./Why";
import { locale, t } from "../i18n";

// Question is one thing to ask a model: the numbers it reads, fields by
// column name and a photo, or a sound.
export type Question = { input?: { shape: bigint[]; values: number[] }; fields?: Record<string, string>; photo?: Uint8Array; sound?: Uint8Array; topK: number };
// values, for a decision model, is the reward it expects of each action,
// in the order of the model's labels.
// boxes, for a model that finds things, are what it found, where as shares
// of the photo.
export type Found = { label: string; score: number; left: number; top: number; width: number; height: number };
// details, for a model that pulls details out of text, are each detail
// as the text writes it ("" when the text doesn't hold it), and where:
// start and end count characters, end one past the last.
export type Detail = { label: string; text: string; start: number; end: number; probability: number };
// outline, for a model that outlines things in photos, is each pixel's
// class (0 for nothing, else its label's place from 1), row by row, over
// the photo stretched to width by height, and the share of the photo
// each label covers.
export type OutlineAnswer = { width: number; height: number; classes: Uint8Array; shares: { label: string; value: number }[] };
export type Answer = { number?: boolean; value?: number; guesses?: { label: string; probability: number }[]; values?: number[]; boxes?: Found[]; details?: Detail[]; outline?: OutlineAnswer; ms: number };

// How sure the model is, in words.
function sureness(p: number) {
  if (p >= 0.9) return t("Very sure");
  if (p >= 0.6) return t("Fairly sure");
  return t("Not sure");
}

// outlineColours paint each label of an outline, in turn; they read on
// light and dark photos alike.
const outlineColours: [number, number, number][] = [[255, 64, 64], [40, 140, 255], [255, 196, 0], [170, 80, 255], [0, 200, 120], [255, 120, 200]];

// OutlineOver paints an outline over the photo it was found in, which it
// covers whole: the photo was stretched to the outline's size to find it.
function OutlineOver({ outline }: { outline: OutlineAnswer }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const ctx = ref.current?.getContext("2d");
    if (!ctx) return;
    const img = ctx.createImageData(outline.width, outline.height);
    outline.classes.forEach((c, i) => {
      if (c === 0) return;
      const [r, g, b] = outlineColours[(c - 1) % outlineColours.length]!;
      img.data.set([r, g, b, 140], i * 4);
    });
    ctx.putImageData(img, 0, 0);
  }, [outline]);
  return <canvas ref={ref} width={outline.width} height={outline.height} aria-hidden className="pointer-events-none absolute inset-0 h-full w-full rounded-lg" />;
}

// Marked shows text with each detail found in it marked, by where it is.
function Marked({ text, details }: { text: string; details: Detail[] }) {
  const chars = Array.from(text);
  const found = details.filter((d) => d.text && d.end > d.start && d.end <= chars.length).sort((a, b) => a.start - b.start);
  const parts: ReactNode[] = [];
  let at = 0;
  for (const d of found) {
    if (d.start < at) continue; // overlaps one already marked
    if (d.start > at) parts.push(chars.slice(at, d.start).join(""));
    parts.push(
      <mark key={d.label} title={d.label} className="rounded px-0.5 bg-[var(--mantine-color-teal-light)] text-[var(--mantine-color-teal-light-color)]">
        {chars.slice(d.start, d.end).join("")}
      </mark>,
    );
    at = d.end;
  }
  if (at < chars.length) parts.push(chars.slice(at).join(""));
  if (found.length === 0) return null;
  return <Text size="sm" mt="md" p="sm" className="whitespace-pre-wrap break-words rounded-md bg-[var(--mantine-color-default-hover)]">{parts}</Text>;
}

// sureOfDetails says how sure a details model is of its least sure answer.
function sureOfDetails(details: Detail[]) {
  const least = details.reduce((a, b) => (b.probability < a.probability ? b : a));
  const n = Math.round(least.probability * 100);
  if (least.probability >= 0.9) return t("It is very sure of every answer.");
  return t("It is least sure of {label}: {n} out of 100.", { label: least.label, n });
}

// intro says what Ask asks for, for the page's intro.
export function askIntro(arch?: Architecture) {
  const draw = arch?.input === "image" && arch.inputShape.length > 0;
  const wantsPhoto = (arch?.input === "image" && !draw) || arch?.input === "photo_table" || arch?.input === "scene";
  if (arch?.output === "details") return t("Paste a text and see which details the model pulls out of it.");
  return draw ? t("Draw a number and see what the model thinks it is.") : t("{n1} and see what the model answers.", { n1: wantsPhoto ? t("Pick a photo") : arch?.input === "sound" ? t("Pick a sound") : t("Fill in one example") });
}

// Sample is a real row of a model's examples: its cells by column name
// and the answer it had.
export type Sample = { fields: Record<string, string>; answer: string };

// Ask is the form for asking a model that isn't a language model, and its
// answer. answer does the asking: on the server, or on this device.
// explainable, when set, offers to explain an answer to a table row.
// sample, when set, fetches a real row of the model's examples for "Fill
// with an example".
export function Ask({ model, arch, answer, where, explainable, sample }: { model: Model; arch?: Architecture; answer: (q: Question) => Promise<Answer>; where?: ReactNode; explainable?: boolean; sample?: () => Promise<Sample | undefined> }) {
  const pad = useRef<DrawPadHandle>(null);
  const [values, setValues] = useState<Record<string, number | string>>({});
  const [photo, setPhoto] = useState<File | null>(null);
  const [sound, setSound] = useState<File | null>(null);
  const [hear, setHear] = useState<string>();
  useEffect(() => {
    if (!sound) return setHear(undefined);
    const url = URL.createObjectURL(sound);
    setHear(url);
    return () => URL.revokeObjectURL(url);
  }, [sound]);
  const [preview, setPreview] = useState<string>();
  useEffect(() => {
    if (!photo) return setPreview(undefined);
    const url = URL.createObjectURL(photo);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [photo]);
  const predict = useMutation({ mutationFn: answer });
  const [asked, setAsked] = useState<Record<string, string>>();
  // real is the answer the example filled in had in the model's examples,
  // until it is changed.
  const [real, setReal] = useState<string>();
  const [picking, setPicking] = useState(false);

  const best = predict.data?.guesses?.[0];
  // A decision model's answer is what each action is expected to bring.
  const expected = (label: string) => predict.data?.values?.[model.labels.indexOf(label)];
  const reward = (v?: number) => (v ?? 0).toLocaleString(locale, { maximumFractionDigits: 2 });
  // A digits model takes a drawing, a photo model a photo, and a table
  // model one value per column; photo-and-table models take both.
  const draw = arch?.input === "image" && (arch.inputShape.length > 0);
  const finds = arch?.output === "boxes";
  const outlines = arch?.output === "outline";
  const wantsPhoto = (arch?.input === "image" && !draw) || arch?.input === "photo_table" || arch?.input === "scene";
  const wantsSound = arch?.input === "sound";
  const columns: Column[] = draw || arch?.input === "image" || arch?.input === "scene" || wantsSound ? [] : model.columns.length > 0
    ? model.columns.filter((c) => c.kind !== "photo" && c.kind !== "id")
    : model.features.map((name) => ({ name, kind: "number", values: [], fill: 0 }) as unknown as Column);
  const shape = model.inputShape.length > 0 ? model.inputShape : arch?.inputShape ?? [];
  // A model that reads plain numbers, with no columns to name them, takes
  // a list of them.
  const raw = !draw && !wantsPhoto && !wantsSound && columns.length === 0;
  const table = columns.length > 0 || wantsPhoto || wantsSound || raw;
  const want = shape.reduce((n, d) => n * Number(d), 1);
  const rawValues = String(values[""] ?? "").split(/[\s,]+/).filter(Boolean).map(Number);
  // A custom model's own code reads its columns as numbers, in order.
  const inOrder = !!arch?.custom && model.columns.length === 0;
  const ranked = arch?.output === "ranked";
  const several = arch?.output === "numbers";
  // A topics model's chances are how much of a text is about each topic.
  const topics = arch?.name === "text-topics";
  // A details model answers with the pieces of the text it pulled out.
  const pulls = arch?.output === "details";
  // A who-to-target model of a yes or no outcome answers a difference of
  // chances, shown in percentage points.
  const chanceGap = arch?.name === "who-to-target" && /^extra chance/.test(model.labels[0] ?? "");
  const topK = ranked ? Math.max(Math.min(arch.items, model.labels.length), 1) : 3;
  const filled = wantsSound ? !!sound : raw
    ? rawValues.length === want && rawValues.every(Number.isFinite)
    : (!wantsPhoto || !!photo) && columns.every((c) => c.kind !== "number" || c.blank || (values[c.name] ?? "") !== "");
  const ask = async () => {
    if (wantsSound) return predict.mutate({ sound: new Uint8Array(await sound!.arrayBuffer()), topK });
    if (draw) return predict.mutate({ input: { shape, values: Array.from(pad.current!.read()) }, topK: 3 });
    if (raw) return predict.mutate({ input: { shape, values: rawValues }, topK });
    if (inOrder) return predict.mutate({ input: { shape, values: columns.map((c) => Number(values[c.name] ?? 0)) }, topK });
    const fields: Record<string, string> = {};
    for (const c of columns) fields[c.name] = fieldText(c, values[c.name]);
    setAsked(fields);
    predict.mutate({ fields, photo: photo ? new Uint8Array(await photo.arrayBuffer()) : undefined, topK });
  };
  const change = (name: string, v: number | string) => { predict.reset(); setReal(undefined); setValues({ ...values, [name]: v }); };
  // A different example each time: a random real row the model learned
  // from, when it can be read, else one made up from what the model knows
  // of each column.
  const example = async () => {
    predict.reset();
    setPicking(true);
    let row: Sample | undefined;
    try {
      row = await sample?.();
    } catch {
      row = undefined; // made up instead
    }
    setPicking(false);
    const fromRow = !!row && columns.some((c) => (row!.fields[c.name] ?? "") !== "");
    setValues(exampleRow(columns, fromRow ? row!.fields : undefined));
    setReal(fromRow && row!.answer !== "" ? row!.answer : undefined);
  };
  const clear = () => { predict.reset(); setReal(undefined); setValues({}); setPhoto(null); setSound(null); };
  const took = predict.data && <Text size="xs" c="dimmed" mt="md">{t("Answered in")}{" "}{predict.data.ms < 0.1 ? t("under 0.1") : predict.data.ms.toFixed(1)}{" "}{t("ms")}{where ? <> {where}</> : null}.</Text>;

  return (
    <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,1.15fr)_minmax(0,1fr)]">
      {table ? (
        <Card withBorder padding="lg">
          {columns.length > 1 && (
            <Group justify="space-between" mb="sm">
              <Text fw={650}>{t("One example")}</Text>
              <Button variant="subtle" size="compact-sm" leftSection={<IconDice5 size={16} />} loading={picking} onClick={() => void example()}>{t("Fill with an example")}</Button>
            </Group>
          )}
          <Stack gap="sm">
              {wantsSound && (
                <FileInput
                  label={t("Sound")}
                  description={t("A WAV recording. The model listens to one second of it, from the middle.")}
                  accept="audio/wav,audio/x-wav,.wav"
                  leftSection={<IconMusic size={18} />}
                  placeholder={t("Choose a sound")}
                  value={sound}
                  onChange={(f) => { predict.reset(); setSound(f); }}
                  clearable
                />
              )}
              {hear && <audio controls src={hear} className="w-full" aria-label={t("The sound you picked")} />}
              {wantsPhoto && (
                <FileInput
                  label={t("Photo")}
                  description={t("A JPG, PNG or GIF.")}
                  accept="image/jpeg,image/png,image/gif"
                  leftSection={<IconPhoto size={18} />}
                  placeholder={t("Choose a photo")}
                  value={photo}
                  onChange={(f) => { predict.reset(); setPhoto(f); }}
                  clearable
                />
              )}
              {preview && !finds && !outlines && (arch?.input === "image" ? <Framed src={preview} piece={model.piece} side={arch.name === "photo-pretrained" ? 160 : 48} /> : <img src={preview} alt={t("The photo you picked")} className="max-h-48 self-start rounded-lg object-contain" />)}
              <SimpleGrid cols={{ base: 1, sm: columns.length > 3 ? 2 : 1 }} spacing="md" verticalSpacing="sm">
                {columns.map((c) => (
                  <div key={c.name} className={c.kind === "text" ? "sm:col-span-2" : undefined}>
                    <Field column={c} value={values[c.name] ?? ""} onChange={(v) => change(c.name, v)} />
                  </div>
                ))}
              </SimpleGrid>
              {raw && (
                <Textarea
                  label={want === 1 ? t("The number it reads") : t("The {n} numbers it reads", { n: want })}
                  description={want === 1 ? t("One number") : t("Separated by commas or spaces")}
                  autosize
                  minRows={2}
                  value={String(values[""] ?? "")}
                  onChange={(e) => change("", e.currentTarget.value)}
                  error={rawValues.length > want ? t("That's {rawValues}; it reads {want}.", { rawValues: rawValues.length, want }) : undefined}
                />
              )}
          </Stack>
          {real !== undefined && <Text size="sm" c="dimmed" mt="md">{t("A real example the model learned from. Its answer there was {answer}.", { answer: real })}</Text>}
          <Group gap="sm" mt="lg">
            <Button leftSection={<IconPlayerPlay size={18} />} loading={predict.isPending} disabled={!filled} onClick={() => void ask()}>{t("Ask")}</Button>
            <Button variant="subtle" color="gray" onClick={clear}>{t("Clear")}</Button>
          </Group>
        </Card>
      ) : (
        <Stack>
          <DrawPad ref={pad} onStroke={() => predict.reset()} />
          <Group className="max-w-[340px]" wrap="nowrap" gap="sm">
            <Button variant="default" size="lg" onClick={() => { pad.current?.clear(); predict.reset(); }}>{t("Clear")}</Button>
            <Button size="lg" className="flex-1" loading={predict.isPending} onClick={() => pad.current && ask()}>{t("What number is this?")}</Button>
          </Group>
        </Stack>
      )}
      <Stack>
        {predict.error && <Alert color="red" icon={<IconAlertCircle />}>{predict.error instanceof ConnectError ? message(predict.error) : predict.error.message}</Alert>}
        {finds && preview ? (
          <Card withBorder radius="lg" padding="lg" aria-live="polite">
            <Text c="dimmed" size="sm">{predict.data ? (predict.data.boxes?.length ? t("Found {length}", { length: predict.data.boxes.length }) : t("Found nothing it knows")) : t("The photo")}</Text>
            <div className="relative mt-2 self-start">
              <img src={preview} alt={t("The photo you picked")} className="block max-h-96 max-w-full rounded-lg" />
              {predict.data?.boxes?.map((b, i) => (
                <div
                  key={i}
                  className="absolute rounded border-2 border-[var(--mantine-color-teal-5)]"
                  style={{ left: `${b.left * 100}%`, top: `${b.top * 100}%`, width: `${b.width * 100}%`, height: `${b.height * 100}%` }}
                >
                  <span className="absolute left-0 top-0 -translate-y-full rounded-sm bg-[var(--mantine-color-teal-7)] px-1 text-xs text-white">{b.label} {Math.round(b.score * 100)}</span>
                </div>
              ))}
            </div>
            {predict.data?.boxes && predict.data.boxes.length > 0 && (
              <Stack gap={4} mt="md">
                {predict.data.boxes.map((b, i) => (
                  <Text key={i} size="sm"><b>{b.label}</b>{t(", sure about")}{" "}{Math.round(b.score * 100)}{" "}{t("of 100")}</Text>
                ))}
              </Stack>
            )}
            {took}
          </Card>
        ) : outlines && preview ? (
          <Card withBorder radius="lg" padding="lg" aria-live="polite">
            <Text c="dimmed" size="sm">{predict.data?.outline ? (predict.data.outline.shares.some((s) => s.value > 0) ? t("Outlined what it found") : t("Found nothing it knows")) : t("The photo")}</Text>
            <div className="relative mt-2 self-start">
              <img src={preview} alt={t("The photo you picked")} className="block max-h-96 max-w-full rounded-lg" />
              {predict.data?.outline && <OutlineOver outline={predict.data.outline} />}
            </div>
            {predict.data?.outline && (
              <Stack gap={6} mt="md">
                {predict.data.outline.shares.map((s, i) => (
                  <Group key={s.label} justify="space-between" wrap="nowrap" gap="sm">
                    <Group gap="xs" wrap="nowrap">
                      <span aria-hidden className="inline-block h-3 w-3 shrink-0 rounded-sm" style={{ background: `rgb(${outlineColours[i % outlineColours.length]!.join(",")})` }} />
                      <Text size="sm">{s.label}</Text>
                    </Group>
                    <Text size="sm" fw={600}>{s.value > 0 && s.value < 0.005 ? t("under 1% of the photo") : t("{n}% of the photo", { n: Math.round(s.value * 100) })}</Text>
                  </Group>
                ))}
              </Stack>
            )}
            {took}
          </Card>
        ) : pulls && predict.data?.details ? (
          <Card withBorder radius="lg" padding="lg" aria-live="polite">
            <Text size="xs" fw={700} c="dimmed" tt="uppercase" style={{ letterSpacing: ".06em" }}>{t("Details found")}</Text>
            <Stack gap="sm" mt="xs">
              {predict.data.details.map((d) => (
                <Group key={d.label} justify="space-between" wrap="nowrap" gap="sm" align="baseline">
                  <Text size="sm" c="dimmed" className="shrink-0">{d.label}</Text>
                  {d.text ? (
                    <Text fw={650} ff="monospace" ta="right" className="break-all">{d.text}</Text>
                  ) : (
                    <Text size="sm" c="dimmed" fs="italic" ta="right">{t("Not in the text")}</Text>
                  )}
                </Group>
              ))}
            </Stack>
            {asked && columns[0] && <Marked text={asked[columns[0].name] ?? ""} details={predict.data.details} />}
            <Text size="sm" c="dimmed" mt="sm">{sureOfDetails(predict.data.details)}</Text>
            {took}
          </Card>
        ) : predict.data?.number ? (
          <Card withBorder radius="lg" padding="lg" aria-live="polite">
            <Text size="xs" fw={700} c="dimmed" tt="uppercase" style={{ letterSpacing: ".06em" }}>{several ? model.labels[0] : t("Answer")}</Text>
            <Title order={2} fz={44} mt={4} c="var(--mantine-primary-color-light-color)">{chanceGap ? points(predict.data.value ?? 0) : (predict.data.value ?? 0).toLocaleString(locale, { maximumFractionDigits: 2 })}</Title>
            {several && (predict.data.values?.length ?? 0) > 1 && (
              <Stack gap={4} mt="xs">
                {predict.data.values!.map((v, i) => (
                  <Group key={model.labels[i] ?? i} justify="space-between" wrap="nowrap" gap="sm">
                    <Text size="sm">{model.labels[i]}</Text>
                    <Text size="sm" fw={600} ff="monospace">{i === 0 && chanceGap ? points(v) : /^chance/.test(model.labels[i] ?? "") || arch?.name === "multi-label" ? `${Math.round(v * 100)}%` : v.toLocaleString(locale, { maximumFractionDigits: 2 })}</Text>
                  </Group>
                ))}
              </Stack>
            )}
            {arch?.name === "who-to-target" && (
              <Text c="dimmed">{uplift(predict.data.value ?? 0, chanceGap)}</Text>
            )}
            {arch?.name === "map-rows" && (
              <Text c="dimmed">{t("Where this row falls on the map: across goes left to right and up goes bottom to top. The model's page shows the map, and rows near each other are alike.")}</Text>
            )}
            {arch?.name === "put-in-order" && (
              <Text c="dimmed">{t("The score only means something next to other rows of the same list: higher goes first. Score a whole list at once to see them in order.")}</Text>
            )}
            {arch?.name === "unusual-days" && (
              <Text c="dimmed">{(predict.data.value ?? 0) >= 0.6 ? t("Unusual: far from what is usual for that day.") : t("Usual for that day.")}{" "}{t("Scores run from 0 to 1.")}</Text>
            )}
            {(arch?.name === "odd-one" || arch?.name === "odd-one-local") && (
              <Text c="dimmed">{(predict.data.value ?? 0) >= 0.6 ? t("Unusual: unlike most of what it learned from.") : t("Usual: like what it learned from.")}{" "}{t("Scores run from 0 to 1.")}</Text>
            )}
            {took}
            {explainable && asked && <WhyAnswer key={JSON.stringify(asked)} model={model} fields={asked} />}
          </Card>
        ) : best && predict.data ? (
          <Card withBorder radius="lg" padding="lg" aria-live="polite">
            <Text size="xs" fw={700} c="dimmed" tt="uppercase" style={{ letterSpacing: ".06em" }}>{ranked ? t("First pick") : t("Answer")}</Text>
            <Group align="baseline" gap="md" mt={4} wrap="wrap">
              <Text component="p" ff="var(--font-display)" fw={750} fz={table ? 40 : 56} lh={1.05} c="var(--mantine-primary-color-light-color)" className="break-words">{best.label}</Text>
              <Text c="dimmed">{predict.data.values ? (arch?.name === "plan-ahead" ? t("Expected to bring about {n1} in all from here on, the most of any step.", { n1: reward(expected(best.label)) }) : t("Expected to bring about {n1}, the most of any action.", { n1: reward(expected(best.label)) })) : topics ? t("{n} of 100 of the text is about this topic.", { n: Math.round(best.probability * 100) }) : t("{sureness}: {n} out of 100.", { sureness: sureness(best.probability), n: Math.round(best.probability * 100) })}</Text>
            </Group>
            {preview && (predict.data.boxes?.length ?? 0) > 0 && (
              <>
                <div className="relative mt-3 self-start">
                  <img src={preview} alt={t("The photo you picked")} className="block max-h-96 max-w-full rounded-lg" />
                  {predict.data.boxes!.map((b, i) => (
                    <div
                      key={i}
                      className="absolute rounded border-2 border-[var(--mantine-color-orange-6)]"
                      style={{ left: `${b.left * 100}%`, top: `${b.top * 100}%`, width: `${b.width * 100}%`, height: `${b.height * 100}%` }}
                      title={t("{label}, sure about {n} of 100", { label: b.label, n: Math.round(b.score * 100) })}
                    />
                  ))}
                </div>
                <Text size="sm" c="dimmed" mt={4}>{arch?.name === "odd-photo" ? (predict.data.boxes!.length === 1 ? t("The box is the piece of the photo least like the good photos it learned from.") : t("The boxes are the {n} pieces of the photo least like the good photos it learned from.", { n: predict.data.boxes!.length })) : predict.data.boxes!.length === 1 ? t("The box is the piece of the photo where it is surest something is there.") : t("The boxes are the {n} pieces of the photo where it is surest something is there.", { n: predict.data.boxes!.length })}</Text>
              </>
            )}
            <Stack gap="xs" mt="lg">
              <Text size="sm" fw={600}>{ranked ? t("Top {length}, best first", { length: predict.data.guesses!.length }) : topics ? t("How much of it is about each topic") : t("Top guesses")}</Text>
              {predict.data.guesses!.map((g, i) => (
                <Group key={g.label} wrap="nowrap" gap="sm">
                  <Text w={table ? 96 : 24} fw={600} truncate>{ranked ? `${i + 1}. ${g.label}` : g.label}</Text>
                  {predict.data!.values ? (
                    <Text size="sm" c="dimmed" className="flex-1">{arch?.name === "plan-ahead" ? t("about {n1} from here on", { n1: reward(expected(g.label)) }) : <>{t("about")}{" "}{reward(expected(g.label))}{" "}{t("expected")}</>}</Text>
                  ) : (
                    <>
                      <Progress value={g.probability * 100} className="flex-1" size="lg" radius="xl" aria-label={`${g.label}: ${percent(g.probability)}`} />
                      <Text w={44} size="sm" ta="right">{percent(g.probability)}</Text>
                    </>
                  )}
                </Group>
              ))}
              {took}
            </Stack>
            {explainable && asked && !predict.data.values && <WhyAnswer key={JSON.stringify(asked)} model={model} fields={asked} label={best.label} />}
          </Card>
        ) : (
          <Card withBorder radius="lg" padding="lg" className="border-dashed">
            <Text c="dimmed">{table ? t("{n1}, then press Ask. {n2}", { n1: wantsPhoto ? t("Pick a photo") : wantsSound ? t("Pick a sound") : t("Fill in the details"), n2: finds ? t("The answer draws a box around each {n1} it finds.", { n1: model.labels.slice(0, 12).join(", ") }) : outlines ? t("The answer outlines each {n1} it finds and says how much of the photo it covers.", { n1: model.labels.slice(0, 12).join(", ") }) : arch?.output === "number" ? t("The answer will be a number.") : pulls ? t("Paste a text. The answer pulls out each of: {n1}.", { n1: model.labels.join(", ") }) : several ? t("The answer will be a number for each of: {n1}{n2}.", { n1: model.labels.slice(0, 12).join(", "), n2: model.labels.length > 12 ? "…" : "" }) : ranked ? t("The answer lists the {topK} that fit best{n2}.", { topK, n2: model.labels.length <= 12 ? ` of: ${model.labels.join(", ")}` : "" }) : t("The answer will be one of: {n1}{n2}.", { n1: model.labels.slice(0, 12).join(", "), n2: model.labels.length > 12 ? "…" : "" }) }) : t("Draw one digit, 0 to 9, as big as the box. Then press \"What number is this?\"")}</Text>
          </Card>
        )}
        {explainable && asked && predict.data && (predict.data.number || (best && !predict.data.values)) && (
          <WhatIf key={JSON.stringify(asked)} model={model} columns={columns} asked={asked} first={predict.data} answer={answer} flips={!predict.data.number} />
        )}
      </Stack>
    </div>
  );
}

// Framed shows a photo as a photo model reads it: one that reads the
// middle square darkens the ends it cuts off, so a defect there shows as
// unseen before it is asked about.
export function Framed({ src, piece, side }: { src: string; piece: number; side: number }) {
  const [size, setSize] = useState<{ w: number; h: number }>();
  const cut = size && piece === 0 ? 1 - Math.min(size.w, size.h) / Math.max(size.w, size.h) : 0;
  const wide = size ? size.w >= size.h : true;
  const end = `${(cut / 2) * 100}%`;
  const shade = "absolute bg-black/55";
  return (
    <Stack gap={4} className="self-start">
      <div className="relative self-start">
        <img src={src} alt={t("The photo you picked")} className="block max-h-48 rounded-lg" onLoad={(e) => setSize({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })} />
        {cut > 0.01 && (wide ? (
          <>
            <div className={`${shade} inset-y-0 left-0 rounded-l-lg`} style={{ width: end }} />
            <div className={`${shade} inset-y-0 right-0 rounded-r-lg`} style={{ width: end }} />
          </>
        ) : (
          <>
            <div className={`${shade} inset-x-0 top-0 rounded-t-lg`} style={{ height: end }} />
            <div className={`${shade} inset-x-0 bottom-0 rounded-b-lg`} style={{ height: end }} />
          </>
        ))}
      </div>
      {size && (
        <Text size="xs" c="dimmed" maw={420}>
          {piece > 0
            ? t("It looks at the whole photo closely, in pieces of {n} by {n} pixels.", { n: piece })
            : cut > 0.01
              ? t("It sees only the middle square, shrunk to {side} by {side} pixels: the dark ends, {n}% of the photo, are cut off. Crop the photo around the part if something is there.", { side, n: Math.round(cut * 100) })
              : t("It sees the whole photo, shrunk to {side} by {side} pixels.", { side })}
        </Text>
      )}
    </Stack>
  );
}

// Field is one column's input, shaped by what the column holds.
function Field({ column: c, value, onChange }: { column: Column; value: number | string; onChange: (v: number | string) => void }) {
  switch (c.kind) {
    case "category":
      return <Select label={label(c.name)} data={c.values} value={value === "" ? null : String(value)} onChange={(v) => onChange(v ?? "")} searchable clearable placeholder={t("Pick one")} />;
    case "key":
      // One of many, like a customer: any value, with the known ones to pick from.
      return <Autocomplete label={label(c.name)} data={c.values} limit={50} value={String(value)} onChange={onChange} placeholder={t("Type or pick one")} />;
    case "yesno":
      return (
        <Stack gap={4}>
          <Text size="sm" fw={500}>{label(c.name)}</Text>
          <SegmentedControl className="self-start" data={[{ value: "yes", label: t("Yes") }, { value: "no", label: t("No") }, ...(c.blank ? [{ value: "", label: t("Not known") }] : [])]} value={String(value || (c.blank ? "" : "no"))} onChange={onChange} />
        </Stack>
      );
    case "text":
      return <Textarea label={label(c.name)} autosize minRows={2} value={String(value)} onChange={(e) => onChange(e.currentTarget.value)} />;
    case "number":
      return <NumberInput label={label(c.name)} value={value} onChange={onChange} decimalScale={6} placeholder={c.blank ? t("Leave empty if not known") : undefined} />;
  }
  return <TextInput label={label(c.name)} value={String(value)} onChange={(e) => onChange(e.currentTarget.value)} />;
}

// points writes a difference of chances in percentage points: +12 points.
function points(v: number) {
  const n = Math.round(v * 100);
  return n > 0 ? t("+{n} points", { n }) : n < 0 ? t("{n} points", { n }) : t("No change");
}

// uplift says what an uplift answer means for whether to act.
function uplift(v: number, chance: boolean) {
  const small = chance ? Math.abs(v) < 0.02 : Math.abs(v) < 1e-9;
  if (small) return t("The action makes little difference here: they would do the same either way.");
  return v > 0 ? t("Worth it: the action moves this one.") : t("Leave this one out: the action puts them off.");
}
