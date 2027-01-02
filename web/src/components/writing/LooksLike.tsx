import { Code, Table } from "@mantine/core";
import { useState } from "react";

import { t } from "../../i18n";
import { Note, Pane, Pills, Wide } from "../kit";

const chats = `{"messages": [{"role": "user", "content": "Do you ship to Canada?"}, {"role": "assistant", "content": "Yes, in 5 to 7 days."}]}
{"prompt": "Summarize: The meeting moved to Tuesday.", "completion": "Meeting now Tuesday."}
{"text": "A passage written the way you write."}`;

// LooksLike shows what a file of text should look like, for each kind.
export function LooksLike() {
  const [kind, setKind] = useState<"table" | "writing" | "chats">("table");
  return (
    <Pane title={t("Your file should look like this")}>
      <Pills label={t("What kind of text it is")} value={kind} onChange={setKind} data={[{ value: "table", label: t("Questions and answers") }, { value: "writing", label: t("Your own writing") }, { value: "chats", label: t("Whole chats") }]} />
      {kind === "table" ? (
        <>
          <p className="k-says">{t("Two columns are enough, saved as CSV. Each row is one question with a good answer, written the way you want mimir to write.")}</p>
          <Wide label={t("An example table")}>
            <Table verticalSpacing="sm">
              <Table.Thead><Table.Tr><Table.Th>{t("Question")}</Table.Th><Table.Th>{t("Your best answer")}</Table.Th></Table.Tr></Table.Thead>
              <Table.Tbody>
                <Table.Tr><Table.Td>{t("When are you open?")}</Table.Td><Table.Td>{t("We are open from 9 to 5, Monday to Friday.")}</Table.Td></Table.Tr>
                <Table.Tr><Table.Td>{t("Can I change my order?")}</Table.Td><Table.Td>{t("Yes, until it leaves us. Open the order and choose Change.")}</Table.Td></Table.Tr>
              </Table.Tbody>
            </Table>
          </Wide>
        </>
      ) : kind === "writing" ? (
        <p className="k-says">{t("Plain text, such as your documents or notes, as .txt or .md. It teaches mimir what you know and how you write. Leave an empty line between paragraphs.")}</p>
      ) : (
        <>
          <p className="k-says">{t("JSON Lines, one example a line, as OpenAI's fine-tuning takes them. In a chat mimir learns the assistant's answers; after a prompt, the completion.")}</p>
          <Code block className="whitespace-pre-wrap break-all">{chats}</Code>
        </>
      )}
      <Note tone="tip">{kind === "writing" ? t("A few megabytes of writing make a start when mimir learns from zero. Starting from a ready model needs far less.") : t("A few dozen good examples go a long way. More is better, if they are all good.")}</Note>
    </Pane>
  );
}
