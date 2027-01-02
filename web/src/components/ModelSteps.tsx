import { Tabs } from "@mantine/core";
import { IconCheck, IconCode, IconExclamationMark, IconMessageCircle, IconTable } from "@tabler/icons-react";
import { Link, linkOptions, type LinkProps } from "@tanstack/react-router";
import type { ReactNode } from "react";

import type { Architecture, GetModelQualityResponse, Model } from "../api/gen/mimir/v1/model_pb";
import type { RunReport as Report } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { stepAt, steps, type StepId } from "../lib/steps";
import { CodeBlock } from "./CodeBlock";

// What kind of thing a model is, as the model's page needs to know it.
export type Shape = {
  arch?: Architecture;
  number: boolean;
  writes: boolean;
  media?: "Transcribe" | "MatchPhotos";
  searchApi?: "embeddings" | "rerank";
  plain: boolean;
  picks: boolean;
  named: boolean;
  columns: { name: string; kind: string; values?: string[] }[];
  wantsPhoto: boolean;
  wantsSound: boolean;
  input: bigint;
};

export function shapeOf(m: Model, arch?: Architecture): Shape {
  const shape = m.inputShape.length > 0 ? m.inputShape : arch?.inputShape ?? [];
  const input = shape.reduce((a, b) => a * b, 1n);
  const number = arch?.output === "number";
  const wantsPhoto = (arch?.input === "image" && shape.length === 0) || arch?.input === "photo_table" || arch?.input === "scene";
  const wantsSound = arch?.input === "sound";
  const columns = arch?.input === "image" || arch?.input === "scene" || wantsSound ? [] : m.columns.length > 0 ? m.columns.filter((c) => c.kind !== "photo" && c.kind !== "id") : m.features.map((name) => ({ name, kind: "number" }));
  const named = columns.length > 0 || wantsPhoto || wantsSound;
  const writes = arch?.output === "text";
  // Speech and photo search models answer through their own calls, and
  // have no answers to count or devices to run on.
  const media = arch?.output === "transcript" ? "Transcribe" : arch?.output === "matches" ? "MatchPhotos" : undefined;
  // Document search models and re-rankers answer through the
  // OpenAI-style /v1/embeddings and /v1/rerank.
  const searchApi = arch?.output === "embeddings" ? "embeddings" : arch?.output === "relevance" ? "rerank" : undefined;
  const plain = writes || !!media || !!searchApi;
  // A model that picks a label says how sure it is, so its unsure answers
  // can wait for people to check them.
  const picks = !plain && (arch?.output === "" || arch?.output === "class" || arch?.output === "ranked");
  return { arch, number, writes, media, searchApi, plain, picks, named, columns, wantsPhoto, wantsSound, input };
}

// weak says a taught model gets fewer than 3 in 10 right (or close), so it
// shows "Needs a look" like one that got worse, and nobody trusts it.
export const weak = (m: Model, s: Shape) => !s.plain && m.jobId !== "" && m.accuracy > 0 && m.accuracy < 0.3;

// StepTiles is the line of the eight steps on a model's own page. The first
// five lead to the run that taught it, the last three to their part of this
// page. A step that needs a look is orange.
export function StepTiles({ m, look }: { m: Model; look: boolean }) {
  const to = (id: StepId): LinkProps | undefined => {
    if (stepAt(id) < stepAt("evaluate")) return m.jobId ? linkOptions({ to: "/training/$id", params: { id: m.jobId } }) : undefined;
    return linkOptions({ to: "/models/$id", params: { id: m.id }, search: { step: id as "evaluate" | "serve" | "monitor" } });
  };
  return (
    <nav aria-label={t("Steps")} className="m-card k-pane">
      <ol className="grid list-none gap-2 p-0 m-0" style={{ gridTemplateColumns: "repeat(auto-fit, minmax(84px, 1fr))" }}>
        {steps.map((s) => {
          const bad = s.id === "monitor" && look;
          const go = to(s.id);
          const inside = (
            <span className="flex flex-col items-center gap-2 rounded-xl px-1 py-2 text-center text-sm" style={{ background: bad ? "var(--mantine-color-orange-light)" : "var(--k-track)" }}>
              <span aria-hidden className="flex h-7 w-7 items-center justify-center rounded-full text-white" style={{ background: bad ? "var(--mantine-color-orange-filled)" : "var(--mantine-primary-color-filled)" }}>
                {bad ? <IconExclamationMark size={16} stroke={3} /> : <IconCheck size={16} stroke={3} />}
              </span>
              <b style={{ color: bad ? "var(--mantine-color-orange-light-color)" : undefined, overflowWrap: "anywhere" }}>{s.name}</b>
            </span>
          );
          return <li key={s.id}>{go ? <Link {...go} className="block no-underline" style={{ color: "inherit" }} aria-label={bad ? t("{step}: needs a look", { step: s.name }) : s.name}>{inside}</Link> : inside}</li>;
        })}
      </ol>
    </nav>
  );
}

// headline says in one sentence how the model did on its test.
export function headline(m: Model, report: Report | undefined, number: boolean): string {
  const n = Math.round(m.accuracy * 100);
  if (report?.kind === "groups") return t("It found {k} groups.", { k: report.groups?.chosen ?? 0 });
  if (m.accuracy <= 0) return t("See how it did on its test.");
  return number ? t("It gets {n} out of 100 close.", { n }) : t("It gets {n} out of 100 right.", { n });
}

// ApiUse is how an app asks the model, with the request to copy, over HTTP
// and over gRPC.
export function ApiUse({ m, s }: { m: Model; s: Shape }) {
  const { arch, number, writes, media, searchApi, named, columns, wantsPhoto, wantsSound, input } = s;
  const sample = (c: { kind: string; values?: string[] }) => c.kind === "number" ? "1.5" : c.kind === "yesno" ? "yes" : c.kind === "category" || c.kind === "key" ? c.values?.[0] ?? "a" : c.kind === "date" ? "2026-01-31" : c.kind === "id" ? "1042" : t("some words");
  const fields = JSON.stringify(Object.fromEntries(columns.map((c) => [c.name, sample(c)])));
  const body = (id: string) => named
    ? `{"${id}": "${m.id}"${columns.length > 0 ? `, "fields": ${fields}` : ""}${wantsPhoto ? t(", \"photo\": \"<the photo, base64>\"") : ""}${wantsSound ? t(", \"sound\": \"<the WAV file, base64>\"") : ""}}`
    : `{"${id}": "${m.id}", "input": {"values": [ /* ${input} numbers */ ]}}`;
  const method = media ? `MediaService/${media}` : `PredictService/${writes ? "Generate" : "Predict"}`;
  const request = (id: string) => writes
    ? `{"${id}": "${m.id}", "prompt": "Once upon a time", "${id === "modelId" ? "maxTokens" : "max_tokens"}": 128}`
    : media === "Transcribe"
    ? `{"${id}": "${m.id}", "recording": "${t("<the WAV file, base64>")}", "language": ""}`
    : media
    ? `{"${id}": "${m.id}", "photos": ["${t("<a JPG or PNG, base64>")}"], "texts": ["a dog", "a cat"]}`
    : body(id);
  const curl = searchApi
    ? `curl ${location.origin}/v1/${searchApi} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${searchApi === "embeddings" ? `{"model": "${m.id}", "input": ["How long does delivery take?"]}` : `{"model": "${m.id}", "query": "How long does delivery take?", "documents": ["Orders arrive in 3 to 5 days.", "We are closed on holidays."]}`}'`
    : `curl ${location.origin}/mimir.v1.${method} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${request("modelId")}'`;
  const grpc = `grpcurl -plaintext -H 'Authorization: Bearer mimir_...' \\
  -d '${request("model_id")}' \\
  ${location.host} mimir.v1.${method}`;
  const answer = arch?.output === "outline" ? t("You get back an outline: for each pixel of the photo stretched to width by height, row by row, 0 for nothing or the place of its label among {n1}, counting from 1, and how much of the photo each covers.", { n1: m.labels.join(", ") }) : arch?.output === "details" ? t("You get back details: for each of {n1}, the text as the message writes it (empty when it doesn't hold it), where it starts and ends in characters, and how sure the model is.", { n1: m.labels.join(", ") }) : arch?.output === "boxes" ? t("You get back boxes: each thing found, its score, and where it is as shares of the photo (left, top, width, height).") : number ? t("You get back a number in value.") : arch?.output === "numbers" ? t("You get back a number for each of {n1}, in that order, in output; value is the first.", { n1: m.labels.join(", ") }) : t("You get back the likeliest of: {n1}.", { n1: m.labels.join(", ") });
  return (
    <>
      <p className="k-says">
        {writes
          ? t("Send the start of a text as prompt; get back how the model carries on, in text.")
          : searchApi === "embeddings"
          ? t("Send texts as input; get back a list of numbers for each, whose products with another's say how alike they are, as OpenAI's embeddings API does. Collections use it to find passages when you choose it as the model that reads the documents.")
          : searchApi
          ? t("Send a question and passages; get back each passage's chance of answering the question, from 0 to 1, best first. Collections use it when you choose it as their re-ranker.")
          : media === "Transcribe"
          ? t("Send a WAV recording of up to 2 hours, and the code of the language spoken if you know it (such as en or de; leave it empty to have it found). Set translate to get English instead. You get back the text, and each 30-second part with its start and end in seconds.")
          : media
          ? t("Send up to 64 photos (JPG, PNG or GIF) and up to 64 short texts in English. For each photo you get back how well it fits each text, as similarity (from -1 to 1; higher is a better fit) and as chance (the texts share each photo, adding up to 1).")
          : named
          ? t("Send {n1}. {answer}", { n1: [columns.length > 0 && t("each column by name in fields"), wantsPhoto && t("the photo as a JPG, PNG or GIF")].filter(Boolean).join(t(", and ")), answer })
          : arch?.custom
          ? t("Send the {n1} its code reads; get back {n2}.", { n1: input.toString() === "1" ? t("number") : t("{n} numbers", { n: input.toString() }), n2: number ? t("a number in value") : arch.output === "ranked" ? t("the top {items}, best first, in guesses", { items: arch.items }) : t("the likeliest answers") })
          : t("Send {n1} numbers between 0 and 1; get back the likeliest answers.", { n1: input.toString() })}{" "}{t("Your app needs a key:")}{" "}<Link to="/apps">{t("make one under Connect your apps")}</Link>.
      </p>
      {searchApi ? <CodeBlock code={curl} /> : (
        <Tabs defaultValue="http">
          <Tabs.List>
            <Tabs.Tab value="http">{t("HTTP")}</Tabs.Tab>
            <Tabs.Tab value="grpc">{t("gRPC")}</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel value="http" pt="sm"><CodeBlock code={curl} /></Tabs.Panel>
          <Tabs.Panel value="grpc" pt="sm"><CodeBlock code={grpc} /></Tabs.Panel>
        </Tabs>
      )}
    </>
  );
}

export const serveIcons: Record<"here" | "list" | "app", ReactNode> = {
  here: <IconMessageCircle size={20} />,
  list: <IconTable size={20} />,
  app: <IconCode size={20} />,
};

// liveGap compares how often a model was right this week, over checked
// answers sent back, with its score when taught: the gap that says it
// does worse in use than it learned to. Under 20 checked answers are too
// few to compare.
export function liveGap(week: number, taught: number, checked: number) {
  const n = checked.toLocaleString();
  if (taught <= 0) return t("of {n1} checked", { n1: n });
  if (checked < 20) return t("of {n1} checked, too few to compare with when taught", { n1: n });
  const gap = Math.round((week - taught) * 100);
  if (gap <= -3) return t("{pts} points below when taught, of {n1} checked", { pts: -gap, n1: n });
  if (gap >= 3) return t("{pts} points above when taught, of {n1} checked", { pts: gap, n1: n });
  return t("about the same as when taught, of {n1} checked", { n1: n });
}

// monitorTitle says in one sentence what the checks found.
export function monitorTitle(q?: GetModelQualityResponse): string {
  if (q?.dropped) return t("It gets fewer right than before. Time to teach it again.");
  if (q?.dataChanged) return t("The questions changed. Time to teach it again.");
  return t("It still does well.");
}
