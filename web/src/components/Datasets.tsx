import { Badge } from "@mantine/core";
import { IconBox, IconDatabase, IconFileText, IconHistory, IconLayoutGrid, IconListCheck, IconPhoto, IconRoute, IconSchool, IconTable, IconTrendingUp, IconTrophy, IconWaveSine, type Icon } from "@tabler/icons-react";

import { DatasetKind, type Dataset, type DatasetUse } from "../api/gen/mimir/v1/training_pb";
import { count } from "../lib/templates";
import { t } from "../i18n";
import { ago } from "../lib/format";
import { AnchorLink } from "./links";

// Where a dataset came from. "forecast" and "model_copy" are tables mimir
// made itself; the rest are ones people brought.
export const origins: Record<string, { label: string; color: string }> = {
  upload: { label: t("Uploaded"), color: "gray" },
  query: { label: t("From a database"), color: "blue" },
  storage: { label: t("From storage"), color: "blue" },
  history: { label: t("From your history"), color: "teal" },
  made_up: { label: t("Made-up rows"), color: "grape" },
  built_in: { label: t("Built in"), color: "gray" },
  forecast: { label: t("Order forecast"), color: "orange" },
  model_copy: { label: t("A model's copy"), color: "orange" },
};

export const madeByMimir = (d: Dataset) => d.origin === "forecast" || d.origin === "model_copy";

// fromSource says the rows come from a database or storage, so they can be
// read again and may have changed since.
export const fromSource = (d: Dataset) => d.origin === "query" || d.origin === "storage";

// refreshable says the rows can be read or built again: from a database,
// storage or a model's history. A version stays as a run learned it.
export const refreshable = (d: Dataset) => !d.versionOf && (fromSource(d) || d.origin === "history");

// refreshedText says when the rows were last read, or saved for an upload.
export function refreshedText(d: Dataset) {
  if (refreshable(d)) return t("Refreshed {when}", { when: ago(d.refreshTime ?? d.createTime) });
  return t("Saved {when}", { when: ago(d.createTime) });
}

// refreshHow says what brings a dataset's rows up to date.
export function refreshHow(d: Dataset) {
  if (d.origin === "history") return t("Each time its model learns");
  if (refreshable(d)) return t("When you press Refresh");
  if (d.origin === "upload") return t("Upload a newer file to change it");
  return "";
}
export function OriginBadge({ d }: { d: Dataset }) {
  const o = origins[d.origin];
  return o ? <Badge variant="light" color={o.color}>{o.label}</Badge> : null;
}

export const kindText: Record<number, string> = {
  [DatasetKind.TABLE]: t("Table"),
  [DatasetKind.MNIST]: t("Handwritten digits"),
  [DatasetKind.PHOTOS]: t("Photos"),
  [DatasetKind.PHOTO_TABLE]: t("Table with photos"),
  [DatasetKind.TEXT]: t("Text"),
  [DatasetKind.SOUNDS]: t("Sounds"),
  [DatasetKind.BOXES]: t("Photos with boxes"),
};

export function kindIcon(d: Dataset): Icon {
  if (d.origin === "history") return IconHistory;
  if (fromSource(d)) return IconDatabase;
  switch (d.kind) {
    case DatasetKind.PHOTOS:
    case DatasetKind.PHOTO_TABLE:
    case DatasetKind.BOXES:
    case DatasetKind.MNIST:
      return IconPhoto;
    case DatasetKind.TEXT:
      return IconFileText;
    case DatasetKind.SOUNDS:
      return IconWaveSine;
  }
  return IconTable;
}

// rowsText reads how many examples a dataset holds, in its own words.
export function rowsText(d: Dataset) {
  switch (d.kind) {
    case DatasetKind.PHOTOS:
      // Those in no folder yet are to be sorted.
      if (d.rows === 0n && d.skipped > 0n) return t("{what} to sort", { what: count(d.skipped, "photo") });
      return count(d.rows, "photo");
    case DatasetKind.BOXES:
    case DatasetKind.MNIST:
      return count(d.rows, "photo");
    case DatasetKind.SOUNDS:
      return count(d.rows, "sound");
    case DatasetKind.TEXT:
      return count(d.rows, "example");
  }
  return count(d.rows, "row");
}

export const useKinds: Record<string, { label: string; icon: Icon }> = {
  training_run: { label: t("Training run"), icon: IconSchool },
  model: { label: t("Model"), icon: IconBox },
  solution: { label: t("Solution"), icon: IconLayoutGrid },
  scoring: { label: t("Score a list"), icon: IconListCheck },
  visit_plan: { label: t("Visit plan"), icon: IconRoute },
  visit_forecast: { label: t("Order forecast"), icon: IconTrendingUp },
  benchmark: { label: t("Benchmark"), icon: IconTrophy },
};

export function UseLink({ u }: { u: DatasetUse }) {
  const p = { params: { id: u.id }, fw: 650, size: "sm" } as const;
  switch (u.kind) {
    case "training_run": return <AnchorLink to="/training/$id" {...p}>{u.name}</AnchorLink>;
    case "model": return <AnchorLink to="/models/$id" {...p}>{u.name}</AnchorLink>;
    case "solution": return <AnchorLink to="/solutions/$id" {...p}>{u.name}</AnchorLink>;
    case "scoring": return <AnchorLink to="/scoring/$id" {...p}>{u.name}</AnchorLink>;
    case "visit_plan": return <AnchorLink to="/visits/$id" {...p}>{u.name}</AnchorLink>;
    case "visit_forecast": return <AnchorLink to="/visits/forecasts/$id" {...p}>{u.name}</AnchorLink>;
    case "benchmark": return <AnchorLink to="/benchmarks/$id" {...p}>{u.name}</AnchorLink>;
  }
  return <>{u.name}</>;
}

// usesText sums up what reads a dataset: "2 training runs, 1 solution".
export function usesText(uses: DatasetUse[]) {
  if (uses.length === 0) return t("Nothing uses it");
  const n = (kind: string) => uses.filter((u) => u.kind === kind).length;
  const parts = [
    n("model") && count(n("model"), "model"),
    n("training_run") && count(n("training_run"), "training run"),
    n("solution") && count(n("solution"), "solution"),
    n("visit_forecast") && count(n("visit_forecast"), "order forecast"),
    n("visit_plan") && count(n("visit_plan"), "visit plan"),
    n("scoring") && count(n("scoring"), "scored list"),
    n("benchmark") && count(n("benchmark"), "benchmark"),
  ].filter(Boolean);
  return t("Used by {things}", { things: parts.join(", ") });
}
