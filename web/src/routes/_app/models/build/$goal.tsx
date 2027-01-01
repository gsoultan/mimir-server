import { Alert, Badge, Button, Card, Group, Paper, SegmentedControl, SimpleGrid, Stack, Stepper, Table, Text, ThemeIcon, Title } from "@mantine/core";
import { useMediaQuery } from "@mantine/hooks";
import { IconArrowLeft, IconArrowRight, IconDownload, IconHistory, IconTable } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { z } from "zod";

import { listTemplates } from "../../../../api/queries";
import { PathOption, Stat } from "../../../../components/Goals";
import { AnchorLink, ButtonLink } from "../../../../components/links";
import { Page } from "../../../../components/Page";
import { csv, goalOf, isTemplateKind, needs, ownData, shapes, type Goal } from "../../../../lib/goals";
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

function Back() {
  return (
    <div className="mx-auto w-full max-w-5xl">
      <AnchorLink to="/models/build" size="sm" c="teal.8" className="inline-flex items-center gap-1"><IconArrowLeft size={16} />{" "}{t("Build a model")}</AnchorLink>
    </div>
  );
}

function GoalGuide() {
  const { goal: id } = Route.useParams();
  const goal = goalOf(id)!;
  return (
    <Stack gap="xs">
      <Back />
      {isTemplateKind(goal.id) ? <NoCode goal={goal} kind={goal.id} /> : goal.learn ? <Learn goal={goal} /> : goal.ready === "file" ? <Write goal={goal} /> : <Code goal={goal} />}
    </Stack>
  );
}

// NoCode asks what one example looks like and whether past ones have
// answers, then ranks the ways to build it.
function NoCode({ goal, kind }: { goal: Goal; kind: "yes_no" | "group" | "number" }) {
  const { data } = useSuspenseQuery(listTemplates);
  const s = Route.useSearch();
  const navigate = Route.useNavigate();
  const shape: DataType = s.shape ?? "table";
  const labelled = s.labelled ?? true;
  const phone = useMediaQuery("(max-width: 48em)");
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
      <SimpleGrid cols={{ base: 1, md: 2 }} mt="sm" spacing="xs">
        <Kind icon={<IconHistory size={18} />} title={t("Many rows about the same things over time")} hint={t("Such as orders, machine readings, visits or logins, with an id that repeats and a date. mimir adds up the recent past and finds the answers in what happened next. No answer column needed.")} />
        <Kind icon={<IconTable size={18} />} title={t("One row per example, with the answer in it")} hint={kind === "number"
          ? t("Such as one row per house with its price, where a column already holds the number to predict.")
          : t("Such as one row per loan application, where a column already says yes or no.")} />
      </SimpleGrid>
      <SimpleGrid cols={{ base: 1, sm: 3 }} mt="xs" spacing="xs">
        <Stat k={t("You'll want")} v={n.amount} />
        <Stat k={t("Takes about")} v={n.time} />
        <Stat k={t("You'll get")} v={n.answer} />
      </SimpleGrid>
    </PathOption>
  ) : (
    <PathOption
      key="own"
      best={matching.length === 0}
      title={shape === "photos" ? t("Start from your own photos") : shape === "sounds" ? t("Start from your own sounds") : shape === "text" ? t("Start from your own texts") : t("Start from your own data")}
      hint={ownData[shape]}
      action={<ButtonLink variant={matching.length === 0 ? "filled" : "default"} to="/models/teach" search={{ data: shape, answer: kind }}>{t("Start")}</ButtonLink>}
    >
      <SimpleGrid cols={{ base: 1, sm: 3 }} mt="sm" spacing="xs">
        <Stat k={t("You'll want")} v={n.amount} />
        <Stat k={t("Takes about")} v={n.time} />
        <Stat k={t("You'll get")} v={n.answer} />
      </SimpleGrid>
    </PathOption>
  );

  return (
    <Page title={goal.title} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: goal.title }]} intro={goal.intro}>
      <Card withBorder radius="lg" padding="md">
        <Text fw={700} mb="xs">{anyTable ? t("One quick question so we can point you the right way") : t("Two quick questions so we can point you the right way")}</Text>
        <SimpleGrid cols={{ base: 1, md: 2 }}>
          <Stack gap={4}>
            <Text size="sm" fw={500}>{t("What does one example look like?")}</Text>
            <SegmentedControl data={kind === "number" ? shapes.filter((x) => x.value !== "sounds") : shapes} value={shape} onChange={(v) => set({ shape: v as DataType })} orientation={phone ? "vertical" : "horizontal"} fullWidth={phone} />
          </Stack>
          {!anyTable && <Stack gap={4}>
            <Text size="sm" fw={500}>{t("Do you already have answers for past examples?")}</Text>
            <SegmentedControl data={[{ value: "yes", label: t("Yes, labelled") }, { value: "no", label: t("Not yet") }]} value={labelled ? "yes" : "no"} onChange={(v) => set({ labelled: v === "yes" })} className="self-start" />
          </Stack>}
        </SimpleGrid>
      </Card>
      {!labelled && !anyTable && (
        <Alert color="yellow" variant="light" title={t("It learns from past answers")}>
          <Text size="sm">{t("A model can't learn")}{" "}{answers}{" "}{t("it has never seen. Write down the answer for")}{" "}{kind === "group" ? t("about 100 examples per group") : t("a few hundred past examples")}{" "}{t("first, in a column next to each one")}{shape === "photos" ? t(", or sort the photos into one folder per group") : ""}.
            {" "}{t("Without answers, a model can still")}{" "}<AnchorLink to="/models/build/$goal" params={{ goal: "segments" }} size="sm">{t("find groups")}</AnchorLink>{" "}{t("of similar examples or")}{" "}<AnchorLink to="/models/build/$goal" params={{ goal: "odd_one" }} size="sm">{t("spot the odd one")}</AnchorLink>.
          </Text>
          {shape === "table" && (kind === "group" || kind === "yes_no") && (
            <Text size="sm" mt="xs">{t("Have answers for only some of them, like 300 sorted out of 20,000? Leave the rest empty and")}{" "}<AnchorLink to="/models/teach" search={{ data: "table", arch: "few-answers" }} size="sm">{t("learn from a few answers")}</AnchorLink>{t(": it learns from the empty rows too.")}</Text>
          )}
        </Alert>
      )}
      <Title order={2} fz="lg">{t("Ways to build it")}</Title>
      {matching.length > 0 && !anyTable ? [template, own] : [own, template]}
      <PathOption
        title={t("Bring a trained model")}
        hint={t("Trained it in PyTorch or elsewhere? Export it to ONNX and upload it.")}
        action={<ButtonLink variant="default" to="/models/new" search={{ kind: "mim" }}>{t("Upload")}</ButtonLink>}
      />
    </Page>
  );
}

// Kind is one of the two kinds of table Start from your data takes.
function Kind({ icon, title, hint }: { icon: ReactNode; title: string; hint: string }) {
  return (
    <Paper radius="md" p="sm" bg="var(--mantine-color-default-hover)">
      <Group gap="sm" wrap="nowrap" align="flex-start">
        <ThemeIcon variant="light" color="teal" radius="md" size={34}>{icon}</ThemeIcon>
        <div className="min-w-0">
          <Text size="sm" fw={650}>{title}</Text>
          <Text size="sm" c="dimmed">{hint}</Text>
        </div>
      </Group>
    </Paper>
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
    <Page title={goal.title} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: goal.title }]} intro={goal.intro}>
      <PathOption
        best
        title={photos ? t("Start from your own photos") : t("Start from your own table")}
        hint={l.data}
        action={<ButtonLink to="/models/teach" search={{ data, arch: goal.arch }}>{t("Start")}</ButtonLink>}
      >
        <SimpleGrid cols={{ base: 1, sm: 3 }} mt="sm" spacing="xs">
          <Stat k={t("You'll want")} v={l.amount} />
          <Stat k={t("Takes about")} v={l.time} />
          <Stat k={t("You'll get")} v={l.answer} />
        </SimpleGrid>
      </PathOption>
      {goal.files && (
        <Card withBorder radius="lg" padding="lg">
          <Text fw={700} mb={4}>{t("A ZIP laid out like this")}</Text>
          <Stack gap={2}>
            {goal.files.map((f) => (
              <Text key={f.path} size="sm"><span className="font-mono">{f.path}</span>{f.note && <Text span c="dimmed" size="sm">{" "}{f.note}</Text>}</Text>
            ))}
          </Stack>
        </Card>
      )}
      {sample && (
      <Card withBorder radius="lg" padding="lg">
        <Text fw={700} mb={4}>{boxes ? t("A boxes.csv shaped like this, next to the photos") : t("A table shaped like this")}</Text>
        <div className="overflow-x-auto">
          <Table fz="xs" verticalSpacing={4}>
            <Table.Thead><Table.Tr>{sample.columns.map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
            <Table.Tbody>
              {sample.rows.map((r, i) => <Table.Tr key={i}>{r.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}
            </Table.Tbody>
          </Table>
        </div>
        <Button variant="default" size="sm" mt="sm" className="self-start" leftSection={<IconDownload size={16} />} onClick={() => download(sample.name, "text/csv", csv(sample))}>{t("Download example CSV")}</Button>
      </Card>
      )}
      <PathOption
        title={t("Write your own model")}
        hint={t("Need something this doesn't do? A developer can write the model in Rust and connect it as a worker.")}
        action={<ButtonLink variant="default" to="/models/build/code" search={{ goal: goal.id }}>{t("See how")}</ButtonLink>}
      />
    </Page>
  );
}

// Write is the guide for language models, which are brought, not taught.
function Write({ goal }: { goal: Goal }) {
  return (
    <Page title={goal.title} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: goal.title }]} intro={goal.intro}>
      <PathOption
        best
        title={t("Bring a language model")}
        hint={t("Upload a GGUF file. It runs here, chats in Try a model, and answers apps through the OpenAI-compatible API.")}
        action={<ButtonLink to="/models/new" search={{ kind: "language-model" }}>{t("Upload a GGUF file")}</ButtonLink>}
      >
        <SimpleGrid cols={{ base: 1, sm: 3 }} mt="sm" spacing="xs">
          <Stat k={t("Works with")} v={t("Llama, Mistral, SmolLM, Qwen 2 and 3, Gemma 2 and 3, Phi 3 and 4")} />
          <Stat k={t("Pick the file ending")} v={t("Q4_K_M or Q8_0")} />
          <Stat k={t("A good start")} v={t("1 to 3 billion parameters")} />
        </SimpleGrid>
      </PathOption>
      <Card withBorder radius="lg" padding="lg">
        <Text fw={700} mb={4}>{t("Make it yours without retraining")}</Text>
        <Text size="sm" c="dimmed">{t("Give it instructions on its page: who it is, how to talk and what to stick to. Every chat and app gets them unless it sends its own. Teaching a language model on your own texts isn't something this server does yet.")}</Text>
      </Card>
      <Card withBorder radius="lg" padding="lg">
        <Group justify="space-between" wrap="wrap" gap="sm">
          <div>
            <Text fw={700}>{t("Already using OpenAI in an app?")}</Text>
            <Text size="sm" c="dimmed">{t("Point it here instead. Same requests, a model that runs on your own server.")}</Text>
          </div>
          <ButtonLink variant="default" to="/apps" rightSection={<IconArrowRight size={16} />}>{t("Connect your apps")}</ButtonLink>
        </Group>
      </Card>
    </Page>
  );
}

// Code is the guide for goals mimir can't teach by itself yet.
function Code({ goal }: { goal: Goal }) {
  const sample = goal.sample!;
  return (
    <Page title={goal.title} crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: goal.title }]} intro={goal.intro}>
      <Alert color="grape" variant="light" title={t("mimir can't teach this one by itself yet")}>{t("You can still run it here. A developer writes the model in Rust and connects it as a worker. mimir then handles the rest: keys, limits, the Try page, usage and retraining on new data.")}</Alert>
      <SimpleGrid cols={{ base: 1, md: 3 }}>
        <Card withBorder radius="lg" padding="lg" className="md:col-span-2">
          <Text fw={700} mb="sm">{t("What it takes")}</Text>
          <Stepper active={-1} orientation="vertical" size="sm" iconSize={30}>
            {goal.steps!.map((st) => <Stepper.Step key={st.label} label={st.label} description={st.hint} />)}
          </Stepper>
        </Card>
        <Stack>
          <Card withBorder radius="lg" padding="lg">
            <Text fw={700} mb={4}>{t("Example data")}</Text>
            <div className="overflow-x-auto">
              <Table fz="xs" verticalSpacing={4}>
                <Table.Thead><Table.Tr>{sample.columns.map((c) => <Table.Th key={c}>{c}</Table.Th>)}</Table.Tr></Table.Thead>
                <Table.Tbody>
                  {sample.rows.slice(0, 3).map((r, i) => <Table.Tr key={i}>{r.map((v, j) => <Table.Td key={j}>{v}</Table.Td>)}</Table.Tr>)}
                </Table.Tbody>
              </Table>
            </div>
            <Button variant="default" size="sm" mt="sm" leftSection={<IconDownload size={16} />} onClick={() => download(sample.name, "text/csv", csv(sample))}>{t("Download example CSV")}</Button>
          </Card>
          <ButtonLink size="lg" to="/models/build/code" search={{ goal: goal.id }} rightSection={<IconArrowRight size={18} />}>{t("Start: write your own model")}</ButtonLink>
          <Text size="xs" c="dimmed">{t("Not a developer? Send this page to one. Everything they need is on the next screen.")}</Text>
        </Stack>
      </SimpleGrid>
    </Page>
  );
}
