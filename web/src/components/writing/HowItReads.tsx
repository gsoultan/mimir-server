import { useState } from "react";

import { t } from "../../i18n";
import { Note, Pane, Pick, Side } from "../kit";

type Part = "pieces" | "talk" | "long";

// HowItReads shows how text becomes something a model can learn. mimir does
// all of it by itself; people only look.
export function HowItReads({ plain }: { plain?: boolean }) {
  const [part, setPart] = useState<Part>("pieces");
  return (
    <Side>
      <div role="radiogroup" aria-label={t("How mimir reads text")} className="k-lines" style={{ "--k-grow": 0.85 } as React.CSSProperties}>
        <Pick on={part === "pieces"} onPick={() => setPart("pieces")} title={t("Small pieces")} text={t("It cuts the text and numbers each piece")} />
        {!plain && <Pick on={part === "talk"} onPick={() => setPart("talk")} title={t("Who is talking")} text={t("It marks the question and the answer")} />}
        <Pick on={part === "long"} onPick={() => setPart("long")} title={t("How long")} text={t("Very long text is cut at the end")} />
        <Note tone="tip">{t("mimir has done this for you, in the way the model likes it.")}</Note>
      </div>
      {part === "pieces" ? (
        <Pane title={t("Eight small pieces")} intro={t("Each piece has its own number.")} grow={1.15}>
          <div className="k-talk">
            <span>{t("You wrote")}</span><p>When do you open on Sunday?</p>
            <span>{t("mimir sees")}</span>
            <div className="k-pieces" aria-hidden>{[["When", 412], ["do", 87], ["you", 31], ["open", 905], ["on", 19], ["Sun", 2210], ["day", 146], ["?", 5]].map(([w, n]) => <span key={w}>{w}<small>{n}</small></span>)}</div>
          </div>
          <Note tone="good" title={t("Any word will do.")}>{t("A new word is made from smaller pieces, so mimir can read it too, in any language.")}</Note>
        </Pane>
      ) : part === "talk" ? (
        <Pane title={t("It learns only the answers")} intro={t("The question is read, the answer is learned.")} grow={1.15}>
          <div className="k-talk"><span>{t("Someone asks")}</span><p>{t("When are you open?")}</p><span data-me>{t("This part is learned")}</span><p data-me>{t("We are open from 9 to 5, Monday to Friday.")}</p></div>
          <Note tone="good">{t("So it learns to answer like you, and not to ask like the people who write to you.")}</Note>
        </Pane>
      ) : (
        <Pane title={t("There is a longest length")} intro={t("A model can only read so much at once.")} grow={1.15}>
          <div className="k-bars-track" style={{ height: 30 }} aria-hidden><span style={{ width: "78%" }} /></div>
          <p className="k-says">{t("What is longer than the model can read is cut at the end. “Clean” tells you when that happens to your text, and shows which examples.")}</p>
          <Note tone="good">{t("Most questions and answers are far shorter than that.")}</Note>
        </Pane>
      )}
    </Side>
  );
}
