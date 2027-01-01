import { describe, expect, test } from "bun:test";

import type { TextExample } from "../api/gen/mimir/v1/training_pb";
import { asked, near } from "./examples";

const example = (question: string, answer: string) => ({ question, answer }) as TextExample;
const answers = (list: TextExample[], together: boolean) => asked(list, together).map((q) => q.answers.map((a) => a.answer));

describe("asked", () => {
  const list = [example("Are you open on Sunday?", "Yes."), example("are you open on Sunday", "No."), example("Can I pay in C#?", "Yes."), example("Can I pay in C?", "No.")];
  test("puts the answers to one question together", () => expect(answers(list, true)).toEqual([["Yes.", "No."], ["Yes."], ["No."]]));
  test("leaves them apart when every example is shown", () => expect(answers(list, false)).toEqual([["Yes."], ["No."], ["Yes."], ["No."]]));
});

describe("near", () => {
  const long = `${"before ".repeat(200)}call 0812-3456-7890 now${" after".repeat(200)}`;
  test("leaves a short text as it is", () => expect(near("Call 0812-3456-7890.", ["0812-3456-7890"])).toBe("Call 0812-3456-7890."));
  test("shows what stands around what was found", () => {
    const text = near(long, ["0812-3456-7890"]);
    expect(text).toContain("before call 0812-3456-7890 now after");
    expect(text.startsWith("…") && text.endsWith("…")).toBe(true);
    expect(text.length).toBeLessThan(330);
  });
  test("shows the start when it isn't there", () => expect(near(long, ["a@b.id"]).startsWith("before before")).toBe(true));
  test("shows the end", () => {
    const text = near(long, [], true);
    expect(text.startsWith("…")).toBe(true);
    expect(text.endsWith("after after")).toBe(true);
  });
  test("doesn't cut a letter in two", () => expect(near("😀".repeat(900), [], true)).toBe(`…${"😀".repeat(320)}`));
});
