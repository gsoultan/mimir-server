import { t } from "../i18n";

// The eight steps every model goes through, in order. The first five happen
// on the page that teaches it, the last three on the model's own page.
export const steps = [
  { id: "collect", name: t("Collect"), says: t("Add your examples") },
  { id: "clean", name: t("Clean"), says: t("Fix what looks wrong") },
  { id: "split", name: t("Split"), says: t("Keep some for a test") },
  { id: "prepare", name: t("Prepare"), says: t("Get it ready to learn") },
  { id: "train", name: t("Train"), says: t("mimir studies") },
  { id: "evaluate", name: t("Evaluate"), says: t("It takes the test") },
  { id: "serve", name: t("Serve"), says: t("Ask it questions") },
  { id: "monitor", name: t("Monitor"), says: t("See it stays good") },
] as const;

export type StepId = (typeof steps)[number]["id"];

export const stepAt = (id: StepId) => steps.findIndex((s) => s.id === id);

// What a model learns from. Each kind goes through the same eight steps.
export type Learns = "rows" | "history" | "media" | "text";
