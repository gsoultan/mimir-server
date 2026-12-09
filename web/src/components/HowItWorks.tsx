import { Button, Drawer, Stack, Text, ThemeIcon, Timeline } from "@mantine/core";
import { IconBulb } from "@tabler/icons-react";
import { useState } from "react";

import { t } from "../i18n";
import type { SolutionKind } from "../lib/solutions";

export type Step = { title: string; body: string };

// steps tells, in four plain steps, what each ready-made solution does with a
// row: what a row is, what it asks, how the answers come together and where
// the result goes. Build your own solutions will show the same four steps.
function steps(kind: Exclude<SolutionKind, "own">): Step[] {
  switch (kind) {
    case "forecast":
      return [
        { title: t("Each row is a customer"), body: t("Customers come with their past orders, and visits and promos when you have them.") },
        { title: t("It asks two models"), body: t("One model it taught says how likely each customer is to order soon; the other says how much they usually spend.") },
        { title: t("It puts the answers together"), body: t("The chance times the amount is the order to expect, with the reasons behind it in plain words.") },
        { title: t("It sends the forecast on"), body: t("Visit plans rank customers by it, your own solutions can ask it as a question, and apps can ask it by API.") },
      ];
    case "visits":
      return [
        { title: t("Each row is a customer"), body: t("Customers come from a file or a database, with where they are and which salesperson looks after them.") },
        { title: t("It asks who is likely to order"), body: t("An order forecast or a model scores each customer. Without one, it uses the priority you give.") },
        { title: t("It puts the visits together"), body: t("The customers most likely to order are spread over the days and put in a sensible order, so each route stays short.") },
        { title: t("It sends the plan on"), body: t("Download the visits, or let apps fetch them. A plan from a database can be made again every morning.") },
      ];
    case "documents":
      return [
        { title: t("Each row is a passage"), body: t("Documents and recordings are cut into short passages, and photos are kept whole, so each can be found on its own.") },
        { title: t("It asks which passages fit"), body: t("Your question is compared with every passage, and the closest ones are picked.") },
        { title: t("It puts the answer together"), body: t("A language model reads only the picked passages and answers in plain words, showing where each part came from.") },
        { title: t("It sends the answer on"), body: t("Ask here, or let apps ask by the collection's name. Nothing leaves this server.") },
      ];
    case "ask":
      return [
        { title: t("Each row is what your data holds"), body: t("Your tables and models are what it can look at, such as customers, sales or anything you trained a model on.") },
        { title: t("It asks the right model"), body: t("A language model reads your question and picks the model and the data that can answer it.") },
        { title: t("It puts the answer together"), body: t("It runs each step and writes the answer in plain words, showing every step so you can check it.") },
        { title: t("It sends the answer back here"), body: t("Answers stay in this chat. Ask again to dig deeper.") },
      ];
  }
}

// HowItWorks is the button and drawer that explain a solution in four
// steps: a ready-made kind's, or the steps a built solution gives.
export function HowItWorks({ kind, custom }: { kind: SolutionKind; custom?: Step[] }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button variant="default" leftSection={<IconBulb size={18} />} onClick={() => setOpen(true)}>{t("How it works")}</Button>
      <Drawer opened={open} onClose={() => setOpen(false)} position="right" title={<Text fw={650}>{t("How it works")}</Text>}>
        <Stack gap="lg">
          <Timeline active={3} bulletSize={28} lineWidth={2}>
            {(custom ?? (kind === "own" ? [] : steps(kind))).map((s, i) => (
              <Timeline.Item key={s.title} bullet={<ThemeIcon size={28} radius="xl" variant="light"><Text fz="sm" fw={700}>{i + 1}</Text></ThemeIcon>} title={<Text fw={600}>{s.title}</Text>}>
                <Text c="dimmed" fz="sm">{s.body}</Text>
              </Timeline.Item>
            ))}
          </Timeline>
        </Stack>
      </Drawer>
    </>
  );
}
