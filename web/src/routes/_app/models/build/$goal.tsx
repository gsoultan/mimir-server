import { Badge, Button, Group, Stack, Stepper, Table, Text, Title } from "@mantine/core";
import { IconArrowRight, IconDownload, IconHistory, IconTable } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, useNavigate } from "@tanstack/react-router";
import type { CSSProperties, ReactNode } from "react";
import { z } from "zod";

import { listTemplates } from "../../../../api/queries";
import { PathOption, Stat } from "../../../../components/Goals";
import { AnchorLink, ButtonLink } from "../../../../components/links";
import { Box, Entry, Grid, Lines, Note, Page, PageTitle, Pane, Pills, Side, Small, Switcher, Wide } from "../../../../components/kit";
import { csv, goalOf, isTemplateKind, needs, ownData, shapes, type Goal, type GoalId } from "../../../../lib/goals";
import { download, type DataType } from "../../../../lib/templates";
import { t } from "../../../../i18n";

export const Route = createFileRoute("/_app/models/build/$goal")({
  validateSearch: z.object({
    shape: z.enum(["table", "text", "photos", "photo_table", "sounds", "boxes"]).optional(),
    labelled: z.boolean().optional(),
  }),
  loader: ({ context, params }) => {
    if (!goalOf(params.goal)) throw notFound();
    return context.queryClient.ensureQueryData(listTemplates);
  },
  component: GoalGuide,
});

// The kinds of question, each a part of the list on the left.
const groups: { id: string; label: string; goals: GoalId[] }[] = [
  { id: "guess", label: t("Guess an answer"), goals: ["yes_no", "group", "number", "several_numbers", "put_in_order"] },
  { id: "patterns", label: t("Find patterns"), goals: ["segments", "map_rows", "odd_one", "unusual_days"] },
  { id: "next", label: t("What to do next"), goals: ["best_action", "next_step", "who_to_target", "recommend"] },
  { id: "days", label: t("The coming days"), goals: ["forecast"] },
  { id: "text", label: t("Text"), goals: ["text_topics", "pull_details", "write"] },
  { id: "photos", label: t("Photos"), goals: ["find_in_photo", "outline_photo", "odd_photo"] },
];

// GoalGuide is every question mimir can answer on the left, and the one
// picked on the right, with its way to start.
function GoalGuide() {
  const { goal: id } = Route.useParams();
  const goal = goalOf(id)!;
  const navigate = useNavigate();
  const group = groups.find((g) => g.goals.includes(goal.id)) ?? groups[0]!;
  const open = (g: GoalId) => void navigate({ to: "/models/build/$goal", params: { goal: g } });
  return (
    <Page title={t("What do you want to know?")} intro={t("Pick what comes closest. mimir then starts the 8 steps for you.")} crumbs={[{ label: t("New model"), to: "/models/build" }, { label: goal.title }]}>
      <Pills label={t("Kinds of question")} value={group.id} onChange={(v) => open(groups.find((g) => g.id === v)!.goals[0]!)} data={groups.map((g) => ({ value: g.id, label: g.label }))} />
      <Side min={300}>
        <Pane grow={1} title={group.label}>
          <Lines label={group.label}>
            {group.goals.map(goalOf).filter((g): g is Goal => !!g).map((g) => (
              <Entry key={g.id} on={g.id === goal.id} onPick={() => open(g.id)} title={g.title} text={g.example} />
            ))}
          </Lines>
        </Pane>
        <div className="flex flex-col gap-[var(--k-gap)]" style={{ "--k-grow": 2 } as CSSProperties}>
          <PageTitle title={goal.title} intro={goal.intro} />
          {isTemplateKind(goal.id) ? <NoCode goal={goal} kind={goal.id} /> : goal.learn ? <Learn goal={goal} /> : goal.ready === "file" ? <Write /> : <Code goal={goal} />}
        </div>
      </Side>
    </Page>
  );
}

// NoCode asks what one example looks like and whether past ones have
// answers, then ranks the ways to build it.
function NoCode({ kind }: { goal: Goal; kind: "yes_no" | "group" | "number" }) {
  const { data } = useSuspenseQuery(listTemplates);
  const s = Route.useSearch();
  const navigate = Route.useNavigate();
  const shape: DataType = s.shape ?? "table";
  const labelled = s.labelled ?? true;
  const set = (patch: { shape?: DataType; labelled?: boolean }) => void navigate({ search: (cur) => ({ ...cur, ...patch }), replace: true });
  const matching = data.templates.filter((t) => t.kind === kind && t.data === shape);
  const n = needs(shape, kind);
  const shapeLabel = shapes.find((x) => x.value === shape)!.label.toLowerCase();
  const answers = kind === "group" ? t("groups") : kind === "number" ? t("numbers") : t("answers");

  // A table for a yes or no, or a number, starts from one card: mimir
  // reads the table and picks the history steps or the table steps.
  const anyTable = shape === "table" && kind !== "group";
  const template = (
    <PathOption
      key="template"
      best={matching.length > 0 && !anyTable}
      title={t("Start from a template")}
      hint={matching.length > 0
        ? t("{n1} like this from {shapeLabel}. Pick the closest; names and {answers} can differ.", { n1: matching.length === 1 ? t("This template answers") : t("These {matching} templates answer", { matching: matching.length }), shapeLabel, answers })
        : t("No template answers like this from {shapeLabel} yet. Others may still be close.", { shapeLabel })}
      action={<ButtonLink variant={matching.length > 0 && !anyTable ? "light" : "default"} to="/templates" search={matching.length > 0 ? { kind, data: shape } : { kind }}>
        {matching.length > 0 ? matching.length === 1 ? t("See it") : t("See all {matching}", { matching: matching.length }) : t("Browse templates")}
      </ButtonLink>}
    >
      {matching.length > 0 && (
        <Group gap="xs" mt="sm">
          {matching.slice(0, 6).map((t) => (
            <Link key={t.id} to="/templates/$id" params={{ id: t.id }} className="no-underline">
              <Badge variant="outline" color="gray" size="lg" tt="none" fw={500} className="cursor-pointer">{t.name}</Badge>
            </Link>
          ))}
          {matching.length > 6 && <Text size="sm" c="dimmed">{t("and {n} more", { n: matching.length - 6 })}</Text>}
        </Group>
      )}
    </PathOption>
  );
  const own = anyTable ? (
    <PathOption
      key="own"
      best
      title={t("Start from your data")}
      hint={t("Upload a CSV or pick a query from a connection. mimir looks at it and picks the steps for you. You can change its pick.")}
      action={<ButtonLink to="/models/build/data" search={{ kind }}>{t("Start")}</ButtonLink>}
    >
      <Grid min={280}>
        <Kind icon={<IconHistory size={18} />} title={t("Many rows about the same things over time")} hint={t("Such as orders, machine readings, visits or logins, with an id that repeats and a date. mimir adds up the recent past and finds the answers in what happened next. No answer column needed.")} />
        <Kind icon={<IconTable size={18} />} title={t("One row per example, with the answer in it")} hint={kind === "number"
          ? t("Such as one row per house with its price, where a column already holds the number to predict.")
          : t("Such as one row per loan application, where a column already says yes or no.")} />
      </Grid>
      <Grid min={180}>
        <Stat k={t("You'll want")} v={n.amount} />
        <Stat k={t("Takes about")} v={n.time} />
        <Stat k={t("You'll get")} v={n.answer} />
      </Grid>
    </PathOption>
  ) : (
    <PathOption
      key="own"
      best={matching.length === 0}
      title={shape === "photos" ? t("Start from your own photos") : shape === "sounds" ? t("Start from your own sounds") : shape === "text" ? t("Start from your own texts") : t("Start from your own data")}
      hint={ownData[shape]}
      action={<ButtonLink variant={matching.length === 0 ? "filled" : "default"} to="/models/teach" search={{ data: shape, answer: kind }}>{t("Start")}</ButtonLink>}
    >
      <Grid min={180}>
        <Stat k={t("You'll want")} v={n.amount} />
        <Stat k={t("Takes about")} v={n.time} />
        <Stat k={t("You'll get")} v={n.answer} />
      </Grid>
    </PathOption>
  );

  return (
    <>
      <Pane title={anyTable ? t("One quick question so we can point you the right way") : t("Two quick questions so we can point you the right way")}>
        <Side min={280}>
          <Stack gap={6}>
            <Small>{t("What does one example look like?")}</Small>
            <Pills label={t("What does one example look like?")} data={kind === "number" ? shapes.filter((x) => x.value !== "sounds") : shapes} value={shape} onChange={(v) => set({ shape: v })} />
          </Stack>
          {!anyTable && <Stack gap={6}>
            <Small>{t("Do you already have answers for past examples?")}</Small>
            <Switcher label={t("Do you already have answers for past examples?")} data={[{ value: "yes", label: t("Yes, labelled") }, { value: "no", label: t("Not yet") }]} value={labelled ? "yes" : "no"} onChange={(v) => set({ labelled: v === "yes" })} />
          </Stack>}
        </Side>
      </Pane>
      {!labelled && !anyTable && (
        <Note tone="look" title={t("It learns from past answers")}>
          <Text size="sm" component="span">{t("A model can't learn")}{" "}{answers}{" "}{t("it has never seen. Write down the answer for")}{" "}{kind === "group" ? t("about 100 examples per group") : t("a few hundred past examples")}{" "}{t("first, in a column next to each one")}{shape === "photos" ? t(", or sort the photos into one folder per group") : ""}.
            {" "}{t("Without answers, a model can still")}{" "}<AnchorLink to="/models/build/$goal" params={{ goal: "segments" }} size="sm">{t("find groups")}</AnchorLink>{" "}{t("of similar examples or")}{" "}<AnchorLink to="/models/build/$goal" params={{ goal: "odd_one" }} size="sm">{t("spot the odd one")}</AnchorLink>.
          </Text>
          {shape === "table" && (kind === "group" || kind === "yes_no") && (
            <Text size="sm" mt="xs" component="span" className="block">{t("Have answers for only some of them, like 300 sorted out of 20,000? Leave the rest empty and")}{" "}<AnchorLink to="/models/teach" search={{ data: "table", arch: "few-answers" }} size="sm">{t("learn from a few answers")}</AnchorLink>{t(": it learns from the empty rows too.")}</Text>
          )}
        </Note>
      )}
      <Title order={2}>{t("Ways to build it")}</Title>
      {matching.length > 0 && !anyTable ? [template, own] : [own, template]}
      <PathOption
        title={t("Bring a trained model")}
        hint={t("Trained it in PyTorch or elsewhere? Export it to ONNX and upload it.")}
        action={<ButtonLink variant="default" to="/models/new" search={{ kind: "mim" }}>{t("Upload")}</ButtonLink>}
      />
    </>
  );
}

// Kind is one of the two kinds of table Start from your data takes.
function Kind({ icon, title, hint }: { icon: ReactNode; title: string; hint: string }) {
  return (
    <Box icon={icon} title={title} text={hint} />
  );
}

// Learn is the guide for goals a built-in model type teaches from a
// table: what the table holds, an example of one, and where to start.
function Learn({ goal }: { goal: Goal }) {
  const l = goal.learn!;
  const sample = goal.sample;
  const data = goal.data ?? "table";
  const boxes = data === "boxes";
  const photos = boxes || data === "photos";
  return (
    <>
      <PathOption
        best
        title={photos ? t("Start from your own photos") : t("Start from your own table")}
        hint={l.data}
        action={<ButtonLink to="/models/teach" search={{ data, arch: goal.arch }}>{t("Start")}</ButtonLink>}
      >
        <Grid min={180}>
          <Stat k={t("You'll want")} v={l.amount} />
          <Stat k={t("Takes about")} v={l.time} />
          <Stat k={t("You'll get")} v={l.answer} />
        </Grid>
      </PathOption>
      {goal.files && (
        <Pane title={<>{t("A ZIP laid out like this")}</>}>
          <Stack gap={2}>
            {goal.files.map((f) => (
              <Text key={f.path} size="sm"><span className="font-mono">{f.path}</span>{f.note && <Text span c="dimmed" size="sm">{" "}{f.note}</Text>}</Text>
            ))}
          </Stack>
        </Pane>
      )}
      {sample && (
      <Pane title={<>{boxes ? t("A boxes.csv shaped like this, next to the photos") : t("A table shaped like this")}</>}>
        <Wide label={t("Example data")}>
          <Table fz="xs" verticalSpacing={4}>
            <Table.Thead><Table.Tr>{sample.columns.map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
            <Table.Tbody>
              {sample.rows.map((r, i) => <Table.Tr key={i}>{r.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}
            </Table.Tbody>
          </Table>
        </Wide>
        <Button variant="default" size="sm" mt="sm" className="self-start" leftSection={<IconDownload size={16} />} onClick={() => download(sample.name, "text/csv", csv(sample))}>{t("Download example CSV")}</Button>
      </Pane>
      )}
      <PathOption
        title={t("Write your own model")}
        hint={t("Need something this doesn't do? A developer can write the model in Rust and connect it as a worker.")}
        action={<ButtonLink variant="default" to="/models/build/code" search={{ goal: goal.id }}>{t("See how")}</ButtonLink>}
      />
    </>
  );
}

// Write is the guide for language models, which are brought, not taught.
function Write() {
  return (
    <>
      <PathOption
        best
        title={t("Bring a language model")}
        hint={t("Upload a GGUF file. It runs here, chats in Try a model, and answers apps through the OpenAI-compatible API.")}
        action={<ButtonLink to="/models/new" search={{ kind: "language-model" }}>{t("Upload a GGUF file")}</ButtonLink>}
      >
        <Grid min={180}>
          <Stat k={t("Works with")} v={t("Llama, Mistral, SmolLM, Qwen 2 and 3, Gemma 2 and 3, Phi 3 and 4")} />
          <Stat k={t("Pick the file ending")} v={t("Q4_K_M or Q8_0")} />
          <Stat k={t("A good start")} v={t("1 to 3 billion parameters")} />
        </Grid>
      </PathOption>
      <Pane title={<>{t("Make it yours without retraining")}</>}>
        <Text size="sm" c="dimmed">{t("Give it instructions on its page: who it is, how to talk and what to stick to. Every chat and app gets them unless it sends its own. Teaching a language model on your own texts isn't something this server does yet.")}</Text>
      </Pane>
      <Pane title={t("Already using OpenAI in an app?")} intro={t("Point it here instead. Same requests, a model that runs on your own server.")}
        actions={<ButtonLink variant="default" to="/apps" rightSection={<IconArrowRight size={16} />}>{t("Connect your apps")}</ButtonLink>} />
    </>
  );
}

// Code is the guide for goals mimir can't teach by itself yet.
function Code({ goal }: { goal: Goal }) {
  const sample = goal.sample!;
  return (
    <>
      <Note tone="info" title={t("mimir can't teach this one by itself yet")}>{t("You can still run it here. A developer writes the model in Rust and connects it as a worker. mimir then handles the rest: keys, limits, the Try page, usage and retraining on new data.")}</Note>
      <Side min={300}>
        <Pane grow={2} title={<>{t("What it takes")}</>}>
          <Stepper active={-1} orientation="vertical" size="sm" iconSize={30}>
            {goal.steps!.map((st) => <Stepper.Step key={st.label} label={st.label} description={st.hint} />)}
          </Stepper>
        </Pane>
        <Stack>
          <Pane title={<>{t("Example data")}</>}>
            <Wide label={t("Example data")}>
              <Table fz="xs" verticalSpacing={4}>
                <Table.Thead><Table.Tr>{sample.columns.map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
                <Table.Tbody>
                  {sample.rows.slice(0, 3).map((r, i) => <Table.Tr key={i}>{r.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}
                </Table.Tbody>
              </Table>
            </Wide>
            <Button variant="default" size="sm" mt="sm" leftSection={<IconDownload size={16} />} onClick={() => download(sample.name, "text/csv", csv(sample))}>{t("Download example CSV")}</Button>
          </Pane>
          <ButtonLink size="lg" to="/models/build/code" search={{ goal: goal.id }} rightSection={<IconArrowRight size={18} />}>{t("Start: write your own model")}</ButtonLink>
          <Text size="xs" c="dimmed">{t("Not a developer? Send this page to one. Everything they need is on the next screen.")}</Text>
        </Stack>
      </Side>
    </>
  );
}
