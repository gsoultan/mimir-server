import type { Solution, SolutionSteps } from "../api/gen/mimir/v1/solution_pb";
import type { Step } from "../components/HowItWorks";
import { t } from "../i18n";

// The four steps of a solution someone built, in plain words, for How it
// works.
export function builtSteps(s: Solution): Step[] {
  const qs = s.steps?.questions ?? [];
  const cs = s.steps?.combines ?? [];
  const about = s.about || t("a row of your list");
  return [
    {
      title: t("Each row is {about}", { about }),
      body: s.source === "dataset" ? t("The rows come from the dataset {name}.", { name: s.sourceDetail }) : t("The rows come from an uploaded file."),
    },
    {
      title: qs.length === 1 ? t("It asks 1 question") : t("It asks {n} questions", { n: qs.length }),
      body: qs.map((q) => t("{question}: answered by {model}.", { question: q.label, model: q.modelName || t("a deleted model") })).join(" "),
    },
    {
      title: t("It puts the answers together"),
      body: cs.length === 0
        ? t("Each answer stays in its own column.")
        : cs.map((c) => c.math ? t("{name} = {math}.", { name: c.name, math: c.math }) : t("{name} follows {n} rules, otherwise {other}.", { name: c.name, n: c.rules.length, other: c.otherwise || t("empty") })).join(" "),
    },
    {
      title: t("It sends the results on"),
      body: t("Every row with its answers is on this page and can be downloaded as a file. Apps can send rows and get the answers back by API."),
    },
  ];
}

// isAdded tells which of a result's columns a solution's steps added
// (answers, combined answers and problem), so the list's own columns can
// be told apart.
export function isAdded(steps: SolutionSteps | undefined, col: string): boolean {
  if (col === "problem") return true;
  if ((steps?.combines ?? []).some((c) => c.name === col)) return true;
  return (steps?.questions ?? []).some((q) => col === q.label || col.startsWith(q.label + " "));
}

// opNames are the ways a rule compares a column with a value.
export const opNames = (): { value: string; label: string }[] => [
  { value: "over", label: t("is over") },
  { value: "under", label: t("is under") },
  { value: "equal", label: t("is") },
];
