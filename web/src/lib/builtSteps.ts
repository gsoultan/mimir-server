import type { Solution, SolutionResult, SolutionSteps } from "../api/gen/mimir/v1/solution_pb";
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
      body: qs.map((q) => q.solutionId
        ? t("{question}: answered by the solution {name}.", { question: q.label, name: q.modelName || t("a deleted solution") })
        : q.forecastId
          ? t("{question}: answered by the order forecast {name}.", { question: q.label, name: q.modelName || t("a deleted order forecast") })
          : t("{question}: answered by {model}.", { question: q.label, model: q.modelName || t("a deleted model") })).join(" "),
    },
    {
      title: t("It puts the answers together"),
      body: cs.length === 0
        ? t("Each answer stays in its own column.")
        : cs.map((c) => c.math ? t("{name} = {math}.", { name: c.name, math: c.math }) : t("{name} follows {n} rules, otherwise {other}.", { name: c.name, n: c.rules.length, other: c.otherwise || t("empty") })).join(" "),
    },
    {
      title: t("It sends the results on"),
      body: [resultWords(s.steps?.result), t("Download it as Excel, CSV, JSON or a PDF report. Apps can send rows, look up an id, or send a whole list by API.")].join(" "),
    },
  ];
}

// resultWords says, in a sentence, what shape a solution's result takes.
export function resultWords(r?: SolutionResult): string {
  const main = r?.main ? " " + t("Its answer is {name}.", { name: r.main }) : "";
  switch (r?.shape) {
    case "ranked": return (r.top ? t("A list ranked by {by}, the top {n}.", { by: r.by, n: r.top }) : t("A list ranked by {by}.", { by: r.by })) + main;
    case "summary": return (r.groupBy ? t("A summary for each {by}.", { by: r.groupBy }) : t("A summary of every row.")) + main;
    case "alerts": return r.rules.length === 1 ? t("Only the rows 1 rule flags, each with why.") : t("Only the rows {n} rules flag, each with why.", { n: r.rules.length });
    case "assign": return r.people.length === 1 ? t("Each row given to 1 person.") : t("Each row given to one of {n} people.", { n: r.people.length });
    case "plan": return t("A plan for {n} people over {days} days.", { n: r.people.length, days: r.days || 5 });
    case "recommend": return t("The best {item} for each {key}.", { item: r.item, key: r.key });
    case "timeline": return t("{value} for each {key}, {ahead} periods ahead.", { value: r.value || r.main, key: r.key, ahead: r.ahead || 4 });
    case "groups": return t("Rows sorted into {n} groups by what they have in common.", { n: r.count || 3 });
  }
  return t("Every row with its answers.") + main;
}

// isAdded tells which of a result's columns a solution's steps added
// (answers, combined answers and problem), so the list's own columns can
// be told apart.
export function isAdded(steps: SolutionSteps | undefined, col: string): boolean {
  if (col === "problem") return true;
  if ((steps?.combines ?? []).some((c) => c.name === col)) return true;
  if (["Rank", "Why", "Assigned to", "Person", "Day", "Stop", "Group"].includes(col)) return true;
  return (steps?.questions ?? []).some((q) => col === q.label || col.startsWith(q.label + " "));
}

// opNames are the ways a rule compares a column with a value.
export const opNames = (): { value: string; label: string }[] => [
  { value: "over", label: t("is over") },
  { value: "under", label: t("is under") },
  { value: "equal", label: t("is") },
  { value: "not", label: t("is not") },
];
