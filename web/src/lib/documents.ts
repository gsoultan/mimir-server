import type { Document } from "../api/gen/mimir/v1/document_pb";
import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";
import { clock } from "./media";

// The files a collection can read, as the server's docread.KindOf does.
export const documentTypes = [".txt", ".md", ".markdown", ".html", ".htm", ".docx", ".pdf", ".csv", ".json"];
export const maxDocumentBytes = 64 << 20;

// Recordings the server writes down as they are, and those this browser
// turns into a WAV file first.
export const recordingTypes = [".wav", ".mp3"];
export const convertedRecordingTypes = [".m4a", ".aac", ".ogg", ".oga", ".opus", ".webm", ".flac"];
// Photos a photo collection takes, and how big each may be.
export const photoTypes = [".jpg", ".jpeg", ".png", ".gif"];
export const maxPhotoBytes = 20 << 20;

const endsWith = (name: string, exts: string[]) => exts.some((ext) => name.toLowerCase().endsWith(ext));

export const readable = (name: string) => endsWith(name, documentTypes);
export const isRecording = (name: string) => endsWith(name, recordingTypes) || endsWith(name, convertedRecordingTypes);
export const needsConverting = (name: string) => endsWith(name, convertedRecordingTypes);
export const isPhoto = (name: string) => endsWith(name, photoTypes);

// at says when a recording's passage is said, as "at 1:02"; "" for a
// passage of any other file.
export function at(p: { startSeconds: number; endSeconds: number }): string {
  return p.endSeconds > 0 ? t("at {time}", { time: clock(p.startSeconds) }) : "";
}

export const reading = (d: Document) => d.status === JobStatus.QUEUED || d.status === JobStatus.RUNNING;

// documentStatus says where a document is, in words.
export function documentStatus(d: Document): string {
  switch (d.status) {
    case JobStatus.QUEUED: return t("Waiting to be read");
    case JobStatus.RUNNING: return d.kind === "audio" ? t("Writing it down") : t("Reading");
    case JobStatus.SUCCEEDED:
      if (d.kind === "photo") return t("Ready");
      return d.passages === 1n ? t("1 passage") : t("{n} passages", { n: Number(d.passages).toLocaleString() });
    case JobStatus.FAILED: return t("Couldn't be read");
    default: return t("Stopped");
  }
}

export type Piece = { text: string } | { source: number };

// cited splits an answer into its text and the sources it cites, [1] or
// [1, 3], so each citation can be shown as a link to its source. Numbers
// beyond the sources given stay as text.
export function cited(answer: string, sources: number): Piece[] {
  const out: Piece[] = [];
  let last = 0;
  for (const m of answer.matchAll(/\[(\d+(?:\s*,\s*\d+)*)\]/g)) {
    const nums = (m[1] ?? "").split(",").map((n) => Number(n.trim()));
    if (nums.some((n) => n < 1 || n > sources)) continue;
    if (m.index > last) out.push({ text: answer.slice(last, m.index) });
    for (const n of nums) out.push({ source: n });
    last = m.index + m[0].length;
  }
  if (last < answer.length) out.push({ text: answer.slice(last) });
  return out;
}
