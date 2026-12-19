import { t } from "../i18n";
import { type Family } from "./algorithms";

// How a kind of table model works, in more depth than lib/algorithms'
// one sentence: for the guide people open from the teach page. The
// example uses the person's own table: answer is the column it learns to
// answer, column one it learns from.
export type HowItWorks = {
  steps: string[];
  example: string;
  // big is what it does with a big table: its memory, and whether
  // several workers share the work.
  big: string;
};

export function howItWorks(f: Family | "auto", number: boolean, answer: string, column: string): HowItWorks | undefined {
  switch (f) {
    case "boost":
      return {
        steps: [
          t("It starts from one simple guess for every row: the average answer."),
          t("It grows a small tree of yes-or-no questions, such as \"is {column} above 40?\", that finds where that guess is most wrong.", { column }),
          t("It adds a small step of that tree to the guess, then grows the next tree on what is still wrong. Each tree fixes a little of the mistakes left by all the trees before it."),
          t("It keeps a tenth of the rows aside and stops adding trees as soon as they no longer get better on those rows, so it doesn't learn the rows by heart."),
          t("To answer, it adds up what every tree says."),
        ],
        example: number
          ? t("To answer {answer}, the first tree might learn that rows with a high {column} come out well above average. The next tree looks only at the rows the first got wrong, and finds what they have in common. After a few hundred trees, the small corrections add up to a close answer.", { answer, column })
          : t("To answer {answer}, the first tree might learn that {column} says the most. The next tree looks only at the rows the first got wrong, and finds what they have in common. After a few hundred trees, the small corrections add up to a sure answer.", { answer, column }),
        big: t("On a big table it learns each tree from a random half of the rows, which halves the time and costs no accuracy. From 200,000 rows several workers can share the work: each learns from its own share of the rows, and mimir averages their models into one, which is often a little more accurate."),
      };
    case "forest":
      return {
        steps: [
          t("It grows a few hundred trees of yes-or-no questions, each from its own random pick of the rows."),
          t("At every question, a tree may only choose from a random few of the columns, so the trees differ from one another."),
          t("Each tree on its own learns its rows almost by heart, and makes its own mistakes."),
          number
            ? t("To answer, it takes the average of all the trees, so their different mistakes cancel out.")
            : t("To answer, all the trees vote, and the share of votes is how sure it is."),
        ],
        example: number
          ? t("To answer {answer}, one tree may lean on {column} and another on other columns. Each guess is a little off in its own way, and the average of 200 guesses lands close.", { answer, column })
          : t("To answer {answer}, one tree may lean on {column} and another on other columns. If 170 of 200 trees vote the same way, it is 85% sure.", { answer, column }),
        big: t("On a big table each leaf of a tree holds more rows, so the trees stay a sensible size. From 600,000 rows several workers can share the work: each grows its share of the trees on its share of the rows, and mimir puts all the trees into one forest."),
      };
    case "linear":
      return number
        ? {
          steps: [
            t("It gives every column a weight, and starts from a base amount."),
            t("The answer is the base amount plus each column's value times its weight."),
            t("It picks the weights that make the answers as close as they can be to the real ones on the rows it learns from."),
            t("A small penalty keeps the weights from growing large on chance, so it holds up on new rows."),
          ],
          example: t("For {answer}, it might learn that each extra unit of {column} adds a fixed amount. You can read every weight, so you can see exactly why it answered what it did.", { answer, column }),
          big: t("It learns from a summary of the rows rather than going over them again and again, so a million rows take seconds. From 200,000 rows several workers can share the work, and mimir averages their weights, which gives almost exactly the same model."),
        }
        : {
          steps: [
            t("It gives every column a weight, and adds them up into a score."),
            t("It turns the score into a chance between 0 and 100%: the higher the score, the surer it is."),
            t("It picks the weights that give the real answers the highest chances on the rows it learns from."),
            t("A small penalty keeps the weights from growing large on chance, so it holds up on new rows."),
          ],
          example: t("For {answer}, it might learn that a high {column} pushes the chance up by a fixed step. You can read every weight, so anyone can see why it decided as it did.", { answer, column }),
          big: t("It learns quickly even from a million rows. From 200,000 rows several workers can share the work, and mimir averages their weights, which gives almost exactly the same model."),
        };
    case "svm":
      return {
        steps: [
          t("It sees each row as a point, with one direction for each column."),
          t("It looks for the border between the answers that keeps the widest gap from the nearest points on each side."),
          t("Only those nearest points, the support vectors, decide where the border goes."),
          t("A curved border is possible too: it measures how alike rows are rather than drawing a straight line."),
        ],
        example: t("For {answer}, the border might run mostly along {column}. A new row gets the answer of the side it lands on, and the further from the border, the surer it is.", { answer, column }),
        big: t("It compares rows with each other, so time grows with the square of the rows. On more than 10,000 rows it learns from a random 10,000."),
      };
    case "neighbors":
      return {
        steps: [
          t("It keeps every row it learns from, as it is."),
          t("For a new row, it finds the 7 rows most like it, measuring how far apart they are column by column."),
          number
            ? t("It answers with the average of those 7 rows' answers, the nearest counting most.")
            : t("It answers with the most common answer among those 7 rows, the nearest counting most."),
        ],
        example: t("For {answer}, a new row with a {column} close to those of 7 past rows gets the answer they had. Those 7 rows are its reason, and you can show them.", { answer, column }),
        big: t("It keeps every row, so the model is as big as the table and slow on very many rows."),
      };
    case "bayes":
      return {
        steps: [
          t("For each answer, it counts how often each value of each column comes with it."),
          t("For a new row, it treats every column as a separate clue, and multiplies the clues together for each answer."),
          t("The answer with the strongest combined clues wins, and the clues give how sure it is."),
        ],
        example: t("For {answer}, a value of {column} that mostly comes with one answer is a strong clue for it. Other columns add their own clues.", { answer, column }),
        big: t("It only counts, so it is quick and small on any number of rows."),
      };
    case "auto":
      return {
        steps: [
          t("It tries boosted trees, a forest, a straight line and the other kinds for tables, each with a few settings."),
          t("It scores every try on rows it didn't learn from, so a model that learned rows by heart doesn't win."),
          t("It keeps the best one, or a mix of the best three when the mix scores better."),
        ],
        example: t("For {answer}, it might find that boosted trees beat a straight line by a few points, and that adding a forest to the mix gains a little more.", { answer }),
        big: t("It tries many models, so it takes several times as long as one kind."),
      };
  }
  return undefined;
}
