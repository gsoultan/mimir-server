import { expect, test } from "bun:test";

import { parse } from "./csv";
import { amount, guess, lines, pairsOf } from "./writing";

const table = parse("id,Question,Reply,team\n1,Do you ship abroad?,\"Yes, in 5 days.\",A\n2,Where is it?,,B\n3, , Nothing asked,B\n");

test("a table of questions and answers becomes one chat a line", () => {
  const { ask, answer } = guess(table);
  expect([ask, answer]).toEqual(["Question", "Reply"]);
  const made = lines(pairsOf(table, ask, answer)).split("\n").map((l) => JSON.parse(l));
  expect(made).toEqual([{ messages: [{ role: "user", content: "Do you ship abroad?" }, { role: "assistant", content: "Yes, in 5 days." }] }]);
});

test("without names that tell, the two longest columns are picked, in order", () => {
  const t = parse("a,b,c\n1,How do I start?,Press the green button and wait.\n2,And stop?,Press the red one.\n");
  expect(guess(t)).toEqual({ ask: "b", answer: "c" });
  expect(pairsOf(t, "b", "missing")).toEqual([]);
});

test("a first look counts lines of chats and paragraphs of writing", () => {
  expect(amount('{"text":"a"}\n{"text":"b"}\n')).toEqual({ chats: true, n: 2 });
  expect(amount("One.\nStill one.\n\nTwo.\n\n\nThree.")).toEqual({ chats: false, n: 3 });
});
