import type { DataChange } from "../api/gen/mimir/v1/model_pb";
import { locale, t } from "../i18n";

// One way photos, sounds or answers can change: what it is called, the same in
// a list, and what to look at first.
type Way = { title: string; word: string; check: string };

// What is told of them, with how its numbers are written when they mean
// something to people.
type Told = { of?: (v: number) => string; more: Way; less: Way };

const whole = (v: number) => Math.round(v).toLocaleString(locale);
const percent = (v: number) => `${whole(v)}%`;
const way = (title: string, word: string, check: string): Way => ({ title, word, check });

const told: Record<string, Told> = {
  light: {
    of: percent,
    more: way(t("Lighter than the examples"), t("lighter"), t("Check the light, and whether something shines into the camera.")),
    less: way(t("Darker than the examples"), t("darker"), t("Check the light.")),
  },
  contrast: {
    of: percent,
    more: way(t("More contrast than the examples"), t("with more contrast"), t("Check the light and the camera's settings.")),
    less: way(t("Flatter than the examples"), t("flatter"), t("Clean the lens, and check the light.")),
  },
  colour: {
    of: percent,
    more: way(t("More colourful than the examples"), t("more colourful"), t("Check the camera's colour setting.")),
    less: way(t("Paler than the examples"), t("paler"), t("Check the camera's colour setting, and clean the lens.")),
  },
  warmth: {
    more: way(t("Redder than the examples"), t("redder"), t("Check the light and the camera's colour setting.")),
    less: way(t("Bluer than the examples"), t("bluer"), t("Check the light and the camera's colour setting.")),
  },
  sharpness: {
    more: way(t("Sharper or grainier than the examples"), t("sharper or grainier"), t("Check the light: in the dark a camera takes grainy photos.")),
    less: way(t("Blurrier than the examples"), t("blurrier"), t("Clean the lens, and check that it is in focus.")),
  },
  loudness: {
    of: (v) => `${whole(v)} dB`,
    more: way(t("Louder than the examples"), t("louder"), t("Check the microphone, and how close it is.")),
    less: way(t("Quieter than the examples"), t("quieter"), t("Check the microphone, and how close it is.")),
  },
  pitch: {
    of: (v) => `${whole(v)} Hz`,
    more: way(t("Higher than the examples"), t("higher"), t("Check the microphone, and for other sounds around it.")),
    less: way(t("Lower than the examples"), t("lower"), t("Check the microphone, and for other sounds around it.")),
  },
  silence: {
    of: percent,
    more: way(t("More silence than in the examples"), t("with more silence"), t("Check the microphone, and how close it is.")),
    less: way(t("Less silence than in the examples"), t("with less silence"), t("Check the microphone, and for other sounds around it.")),
  },
};

const wayOf = (c: DataChange) => told[c.column]?.[c.way === "more" ? "more" : "less"];

// What a model is asked about: photos, sounds, or anything else.
export const isSeen = (c: DataChange) => c.of === "photo" || c.of === "sound";
export const isUnsure = (c: DataChange) => c.of === "answers";

// saysChange puts a change into a title and, when there is more to say, a
// sentence.
export function saysChange(c: DataChange): { title: string; more: string } {
  const numbers = { now: percent(c.now), was: percent(c.was) };
  if (isUnsure(c)) return { title: t("Less sure of its answers than at first"), more: t("{now} on average in the last week, against {was} at first.", numbers) };
  const w = isSeen(c) ? wayOf(c) : undefined;
  if (!w) return { title: c.column, more: c.summary };
  const of = told[c.column]?.of;
  return { title: w.title, more: of ? t("{now} on average, against {was}.", { now: of(c.now), was: of(c.was) }) : "" };
}

// inList names changes of photos or sounds one after another.
export const inList = (changes: DataChange[]) =>
  new Intl.ListFormat(locale, { type: "conjunction" }).format(changes.map((c) => wayOf(c)?.word ?? c.column));

// toCheck says what to look at first after a change of photos or sounds.
export const toCheck = (c: DataChange) => wayOf(c)?.check ?? t("Check that the app asking still sends what it used to.");
