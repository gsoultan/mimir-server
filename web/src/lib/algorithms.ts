import type { Architecture } from "../api/gen/mimir/v1/model_pb";
import { DatasetKind, type Dataset } from "../api/gen/mimir/v1/training_pb";
import { t } from "../i18n";

// The kinds of model a table can learn with, in plain words, for people
// who don't know them: wherever the app names one, on a model's "How it
// learns" card and when teaching.
export type Family = "boost" | "forest" | "linear" | "svm" | "neighbors" | "bayes" | "network" | "stack";

export type Kind = {
  name: string;
  // idea is how it learns, with no jargon; like an everyday comparison.
  idea: string;
  like: string;
  good: string;
  bad: string;
  color: string;
};

export function kind(f: string, number = false): Kind | undefined {
  switch (f) {
    case "boost":
      return {
        name: t("Boosted decision trees"),
        idea: t("Hundreds of small flowcharts of yes-or-no questions, built one after another, each focusing on the cases the earlier ones got wrong."),
        like: t("A team of doctors who see a patient one after another. Each one looks only at what the others got wrong and corrects it."),
        good: t("Tables with hundreds to millions of rows and a mix of numbers and categories. Usually the most accurate kind for tables."),
        bad: t("Very few rows, or when people need one simple rule for every answer."),
        color: "var(--run-1)",
      };
    case "forest":
      return {
        name: t("Random forest"),
        idea: t("Hundreds of flowcharts of yes-or-no questions, each looking at a random part of the rows and columns, that vote on the answer."),
        like: t("Asking 300 friends to guess a house price. One guess may be far off, but the average is usually close."),
        good: t("Smaller tables, or noisy data with mistakes in it. It rarely does badly."),
        bad: t("When you need the very last few points of accuracy, or a very small model file."),
        color: "var(--run-3)",
      };
    case "linear":
      return number
        ? {
          name: t("Linear regression"),
          idea: t("A starting amount, plus a weight times each column. You can see how much each column moves the number."),
          like: t("A taxi fare: a starting price, plus an amount per kilometre, plus an amount per minute of waiting."),
          good: t("When the number rises and falls steadily with the columns, and you want to see each column's effect."),
          bad: t("When effects bend or depend on each other."),
          color: "var(--run-2)",
        }
        : {
          name: t("Logistic regression"),
          idea: t("Gives each column a weight and adds them up into a chance. You can see how much each column pushes the answer up or down."),
          like: t("A credit score: points for paying on time, points off for missed payments. Anyone can see why it came out as it did."),
          good: t("When people need to understand or defend each decision, or when there are few rows."),
          bad: t("When the real pattern isn't a simple sum."),
          color: "var(--run-2)",
        };
    case "svm":
      return {
        name: t("Support vector machine"),
        idea: t("Finds the border between the answers that leaves the widest gap on both sides. A new example gets the answer of the side it lands on."),
        like: t("Drawing the border between two neighbourhoods so it stays as far as possible from every house on both sides."),
        good: t("Small or medium tables, up to about 10,000 rows, with mostly number columns."),
        bad: t("Many rows, because it gets slow, or when you need to explain the answer."),
        color: "#8a6fd1",
      };
    case "neighbors":
    case "knn":
      return {
        name: t("Nearest neighbours"),
        idea: t("Remembers every example, and answers the way the 7 most similar past examples were answered."),
        like: t("Pricing a used car by finding the 7 most similar cars sold recently and taking their price."),
        good: t("When similar cases end the same way, and showing them is a good reason."),
        bad: t("Very many rows, or many columns that don't matter."),
        color: "#a3a3a3",
      };
    case "bayes":
      return {
        name: t("Naive Bayes"),
        idea: t("Counts how often each value goes with each answer, and combines those clues. Very fast, and a fair first guess."),
        like: t("A spam filter that adds up clues from every word in an email."),
        good: t("When you want something very fast, even with few rows."),
        bad: t("When columns say almost the same thing, so it counts the same clue twice."),
        color: "#c9a227",
      };
    case "network":
      return {
        name: t("Neural network"),
        idea: t("Layers of small calculators that adjust themselves a little after each example, until their answers match."),
        like: t("Learning to throw darts: after each throw you adjust your aim a little."),
        good: t("Answers that rise and fall smoothly with the numbers, like next month's sales with last month's."),
        bad: t("Very few rows, or when you need to explain the answer."),
        color: "var(--run-2)",
      };
    case "stack":
      return {
        name: t("A mix of the best"),
        idea: t("Several kinds of model answer together, each with a share of the say."),
        like: t("A small team of the best candidates, who do better together than any one alone."),
        good: "",
        bad: "",
        color: "var(--run-4)",
      };
  }
  return undefined;
}

// familyOf is the kind an architecture always learns with, for those that
// learn one kind of table model.
export function familyOf(arch: string): Family | undefined {
  const m = /^(table|number)-(boost|forest|linear|svm|knn|bayes)$/.exec(arch);
  if (!m) return undefined;
  return m[2] === "knn" ? "neighbors" : (m[2] as Family);
}

export const isAuto = (arch: string) => arch === "table-auto" || arch === "number-auto";

// isEither is a type that keeps trees or a network, whichever did better.
export const isEither = (arch: string) => arch === "table-either" || arch === "number-either";

// idea is how the other kinds of model learn, in a sentence, with an
// everyday comparison.
export function idea(arch: string): { idea: string; like: string } | undefined {
  if (isAuto(arch)) return { idea: t("It tries all the kinds of model for tables, each with a few settings, scores each on rows it didn't learn from, and keeps the best, or a mix of the best three when the mix does better."), like: t("Hiring by trial: give six candidates the same task and hire the best, or a small team of the best three.") };
  if (/-mlp$|^photo-table$/.test(arch)) return { idea: t("Layers of small calculators that adjust themselves a little after each example, until their answers match."), like: t("Learning to throw darts: after each throw you adjust your aim a little.") };
  if (/cnn$|^photo-(pretrained|resnet|mobilenet)$/.test(arch)) return { idea: t("Looks at a photo in small patches, first finding edges, then shapes, then whole things."), like: t("Recognising a friend's face from the eyes, the nose and the smile together.") };
  switch (arch) {
    case "table-either":
    case "number-either": return { idea: t("It teaches boosted trees and a neural network on the same rows, and keeps the one that does better on rows neither learned from."), like: t("Asking two experts with different habits, and hiring the one who was right more often.") };
    case "number-counts": return { idea: t("Boosted decision trees made for counts and amounts that can't go below zero."), like: t("Guessing how many items a shop sells a day: never fewer than none, sometimes many more than usual.") };
    case "few-answers": return { idea: t("Learns from the rows that have answers, fills in the ones it's very sure of, and learns again."), like: t("A new employee who learns from a few labelled files, then sorts the obvious ones alone.") };
    case "rating-scale": return { idea: t("Like boosted trees, but it knows the answers are in order."), like: t("Guessing a film's star rating, where 4 is closer to 5 than to 1.") };
    case "find-groups": return { idea: t("Puts rows into groups so that each group's members are as alike as possible."), like: t("Sorting laundry into piles by colour without being told the colours.") };
    case "odd-one":
    case "odd-one-local": return { idea: t("Finds rows that are easy to separate from the rest, or that sit far from their neighbours."), like: t("Spotting a 10 million purchase among coffee receipts.") };
    case "recommend":
    case "recommend-nearby":
    case "look-alike": return { idea: t("Finds hidden tastes from who chose what, and suggests what people with similar tastes chose."), like: t("\"Customers who bought this also bought…\"") };
    case "forecast":
    case "unusual-days": return { idea: t("Learns from past values, seasons and the calendar to predict the next weeks."), like: t("Expecting more ice cream sales on hot weekends and in December.") };
    case "best-action":
    case "plan-ahead":
    case "discount-response": return { idea: t("Learns from history which action paid off in which situation, now or over the following steps."), like: t("A shopkeeper who learned that a call keeps a customer longer than a discount does.") };
    case "who-to-target": return { idea: t("Compares customers who got an offer with those who didn't, to find who changes because of it."), like: t("Sending coupons only to people who would not buy without one.") };
    case "time-to-event": return { idea: t("Predicts how long until something happens, including for those it hasn't happened to yet."), like: t("Estimating how long a machine part will last before it breaks.") };
    case "put-in-order": return { idea: t("Learns which items should come first in a list."), like: t("A search engine putting the most useful result at the top.") };
    case "number-range":
    case "several-numbers": return { idea: t("Gives a likely value and a range around it."), like: t("\"Delivery in 3 days, between 2 and 5.\"") };
    case "goes-together": return { idea: t("Finds items that are chosen together more often than chance."), like: t("Bread and butter in the same basket.") };
    case "text-topics": return { idea: t("Finds the themes that run through many texts."), like: t("Sorting complaints into \"delivery\", \"price\" and \"quality\".") };
    case "map-rows": return { idea: t("Squeezes many columns into a map where similar rows sit close together."), like: t("A city map: many details, flattened onto one page.") };
    case "odd-photo": return { idea: t("Learns to draw good photos again from a small summary of each, so it draws anything it has never seen badly, and that is where the flaw is."), like: t("A proofreader who knows the page so well that any smudge jumps out.") };
    case "find-things":
    case "find-pretrained":
    case "outline-things":
    case "outline-pretrained": return { idea: t("Finds where things are in a photo, as a box or as an exact outline."), like: t("Drawing a box around every car in a car park photo.") };
    case "language-model": return { idea: t("Writes one word at a time, each picked from everything before it."), like: t("Your phone's next-word suggestion, but far better.") };
  }
  return undefined;
}

// fewPhotos says whether a dataset is photos, with few of each answer. A kind
// that starts from a ready-made network then does far better than one that
// starts from nothing. With more it may still do, but takes minutes where the
// usual one takes seconds.
export const fewPhotos = (d: Pick<Dataset, "kind" | "rows" | "labels">): boolean => d.kind === DatasetKind.PHOTOS && Number(d.rows) < 300 * d.labels.length;

// fewScenes says the same of photos with a box around each thing in them, or a
// mask. With 300 photos of blood cells one that starts from nothing finds as
// many, and with fewer photos the ready-made one finds more.
const fewScenes = (d: Pick<Dataset, "kind" | "rows">): boolean => d.kind === DatasetKind.BOXES && Number(d.rows) < 300;

// usual is the kind to suggest for a dataset when nothing is known of its
// rows: one that starts from a ready-made network for few photos, else trying
// several and keeping the best, else what the server offers first of those
// that start from nothing.
export function usual(d: Pick<Dataset, "kind" | "rows" | "labels"> | undefined, allowed: Architecture[]): string {
  const ready = d && (fewPhotos(d) || fewScenes(d)) ? allowed.find((a) => a.startsFrom) : undefined;
  return (ready ?? allowed.find((a) => isAuto(a.name)) ?? allowed.find((a) => !a.startsFrom) ?? allowed[0])?.name ?? "";
}

// learnsWith names the kind of model an architecture learns with, for
// lists: the family for table models, else the architecture's title.
export function learnsWith(arch: { name: string; title: string; output: string } | undefined): string {
  if (!arch) return "";
  if (isAuto(arch.name)) return t("Best of several (automatic)");
  const f = familyOf(arch.name);
  return (f && kind(f, arch.output === "number")?.name) || arch.title;
}
