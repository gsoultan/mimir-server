import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Card, Group, SegmentedControl, Stack, Text, ThemeIcon, Title } from "@mantine/core";
import { IconAlertCircle, IconArrowLeft, IconArrowRight, IconCalendar, IconCircleCheck, IconHistory, IconListNumbers, IconRepeat, IconSparkles, IconTable } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import type { DataProfile } from "../../../../api/gen/mimir/v1/profile_pb";
import { DatasetService } from "../../../../api/gen/mimir/v1/training_pb";
import { whoAmI } from "../../../../api/queries";
import { ConnectionPicker } from "../../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { ProfileView } from "../../../../components/DataProfile";
import { Page } from "../../../../components/Page";
import { QueryEditor } from "../../../../components/QueryBuilder";
import { goalOf } from "../../../../lib/goals";
import { answerOf, handOff, wayOf, type Way } from "../../../../lib/handoff";
import { locale, t } from "../../../../i18n";

// /models/build/data is where a table model starts from people's own
// data. They bring one table; mimir profiles it, says whether it reads as
// a history (many rows about the same things over time) or a table with
// the answer in it, shows the profile, and then hands the table to the
// steps that fit.
export const Route = createFileRoute("/_app/models/build/data")({
  validateSearch: z.object({
    kind: z.enum(["yes_no", "number"]).optional(),
  }),
  component: FromData,
});

function FromData() {
  const search = Route.useSearch();
  const kind = search.kind ?? "yes_no";
  const goal = goalOf(kind);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canConnect = me.permissions.includes("databases.query");
  const navigate = useNavigate();

  const [step, setStep] = useState(1);
  const [from, setFrom] = useState<"upload" | "database">("upload");
  const [file, setFile] = useState<CsvFile>();
  const [connId, setConnId] = useState("");
  const [connKind, setConnKind] = useState("");
  const [query, setQuery] = useState("");
  const [profile, setProfile] = useState<DataProfile>();
  const [way, setWay] = useState<Way>();
  const [answer, setAnswer] = useState("");

  const look = useMutation(DatasetService.method.profileData);
  const fromDB = from === "database";
  const ready = fromDB ? !!connId && query.trim() !== "" : !!file;
  const source = () => (fromDB ? { connection: { connectionId: connId }, query } : { csv: file!.csv });

  // read profiles the table and picks the way; a table is profiled once
  // more with its answer column, so the profile shows what goes with it.
  const read = async () => {
    setProfile(undefined);
    let res = await look.mutateAsync(source());
    const p = res.profile!;
    const w = wayOf(p);
    const a = w === "table" ? answerOf(p, kind) : "";
    if (a) res = await look.mutateAsync({ ...source(), answer: a });
    setProfile(res.profile);
    setWay(w);
    setAnswer(a);
  };
  const clear = () => { setProfile(undefined); setWay(undefined); look.reset(); };

  const next = () => {
    const token = handOff({
      file: fromDB ? undefined : file,
      connectionId: fromDB ? connId : undefined,
      connectionKind: fromDB ? connKind : undefined,
      query: fromDB ? query : undefined,
      who: way === "history" ? profile?.who : undefined,
      when: way === "history" ? profile?.when : undefined,
      answer: way === "table" ? answer : undefined,
    });
    if (way === "history") void navigate({ to: "/models/build/history", search: { kind, handoff: token } });
    else void navigate({ to: "/models/teach", search: { data: "table", answer: kind, handoff: token } });
  };

  const name = fromDB ? t("your query") : file?.name ?? "";
  return (
    <Page
      title={t("Start from your data")}
      crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: goal?.title ?? "", to: `/models/build/${kind}` }, { label: t("Start from your data") }]}
      intro={t("Bring one table as it is, from a file or a database. mimir looks at it, picks the steps that fit, and shows you what's in it before anything is taught.")}
    >
      <Steps step={step} way={way} onStep={(n) => n < step && setStep(n)} />
      {look.error && <Alert color="red" icon={<IconAlertCircle />}>{message(look.error)}</Alert>}

      {step === 1 && (
        <>
          <Card withBorder radius="lg" padding="lg">
            <Stack gap="md">
              <div>
                <Title order={2}>{t("Where is your data?")}</Title>
                <Text size="sm" c="dimmed">{t("Any table works: a log of things that happened, such as orders, readings or logins, or one row per example with the answer in a column.")}</Text>
              </div>
              {canConnect && (
                <SegmentedControl className="self-start" value={from} onChange={(v) => { setFrom(v as "upload" | "database"); clear(); }} data={[
                  { value: "upload", label: t("Upload a file") },
                  { value: "database", label: t("From a database") },
                ]} />
              )}
              {fromDB ? (
                <>
                  <ConnectionPicker only={["database"]} value={connId} onChange={(id, c) => { setConnId(id); setConnKind(c?.kind ?? ""); clear(); }} />
                  {connId
                    ? <QueryEditor connectionId={connId} label={t("Where its rows come from")} minRows={3} query={query} onQuery={(q) => { setQuery(q); clear(); }} stacked />
                    : <Text size="sm" c="dimmed">{t("Pick a connection above first.")}</Text>}
                </>
              ) : (
                <CsvDrop file={file} onFile={(f) => { setFile(f); clear(); }} hint={t("A CSV with a header row")} />
              )}
              {!profile && (
                <Button className="self-start" variant="light" disabled={!ready} loading={look.isPending} leftSection={<IconSparkles size={18} />} onClick={() => void read()}>{t("Look at it")}</Button>
              )}
            </Stack>
          </Card>
          {profile && way && <Pick p={profile} way={way} answer={answer} name={name} kind={kind} onSwitch={() => setWay(way === "history" ? "table" : "history")} />}
          <Footer
            back={() => void navigate({ to: "/models/build/$goal", params: { goal: kind } })}
            next={<Button rightSection={<IconArrowRight size={18} />} disabled={!profile || !way} onClick={() => setStep(2)}>{t("Next: look at your data")}</Button>}
          />
        </>
      )}

      {step === 2 && profile && (
        <>
          <ProfileView p={profile} intro={
            <Text size="sm" c="dimmed">
              {way === "history"
                ? t("A profile of {name}: is it complete, what's odd, and how it moves over time. mimir reads it as a history of each {who} by {when}.", { name, who: profile.who, when: profile.when })
                : t("A profile of {name}: what's in each column, what's odd, and what goes with the answer.", { name })}
              {" "}<Anchor component="button" type="button" size="sm" onClick={() => setStep(1)}>{t("Read it another way")}</Anchor>
            </Text>
          } />
          <Footer
            back={() => setStep(1)}
            next={<Button rightSection={<IconArrowRight size={18} />} onClick={next}>{way === "history" ? t("Next: what it's about") : t("Next: the answer")}</Button>}
          />
        </>
      )}
    </Page>
  );
}

// Pick says how mimir read the table and why, with a way to read it the
// other way.
function Pick({ p, way, answer, name, kind, onSwitch }: { p: DataProfile; way: Way; answer: string; name: string; kind: "yes_no" | "number"; onSwitch: () => void }) {
  const tp = p.time;
  const why: { icon: ReactNode; text: string }[] = [];
  const canHistory = !!p.who && !!p.when;
  if (way === "history") {
    if (canHistory && tp && tp.things > 0n) {
      const each = Math.round(Number(p.rows) / Number(tp.things));
      why.push({ icon: <IconRepeat size={16} />, text: t("{who} comes back on many rows, about {each} for each one, so each {who} has a history.", { who: p.who, each: each.toLocaleString() }) });
    }
    if (canHistory && tp) why.push({ icon: <IconCalendar size={16} />, text: t("{when} runs from {from} to {to}, so mimir can look back and then ahead.", { when: p.when, from: day(tp.from), to: day(tp.to) }) });
    if (!canHistory) why.push({ icon: <IconAlertCircle size={16} />, text: t("mimir didn't find a column that repeats with a date next to it. You'll pick the who and when columns next.") });
    why.push({ icon: <IconSparkles size={16} />, text: kind === "yes_no"
      ? t("No answer column is needed: mimir finds the answer in what happened next, such as whether a {who} has rows again.", { who: p.who || t("thing") })
      : t("No answer column is needed: mimir adds up what happened next, such as the total of a column for each {who}.", { who: p.who || t("thing") }) });
  } else {
    const id = p.columns.find((c) => c.kind === "id");
    if (id) why.push({ icon: <IconListNumbers size={16} />, text: t("Each {id} is on one row only, so every row is one example.", { id: id.name }) });
    else why.push({ icon: <IconListNumbers size={16} />, text: t("No column repeats with a date next to it, so every row reads as one example.") });
    why.push(answer
      ? { icon: <IconCircleCheck size={16} />, text: kind === "yes_no" ? t("{answer} holds two values, so it looks like the answer.", { answer }) : t("{answer} holds numbers, so it looks like the answer.", { answer }) }
      : { icon: <IconAlertCircle size={16} />, text: t("No column looks like the answer yet. You'll pick it next.") });
    const clues = p.columns.length - (answer ? 1 : 0) - (id ? 1 : 0);
    if (clues > 0) why.push({ icon: <IconSparkles size={16} />, text: clues === 1 ? t("The other column is the clue mimir learns from.") : t("The other {n} columns are the clues mimir learns from.", { n: clues }) });
  }
  return (
    <Card radius="lg" padding="lg" bg="var(--mantine-color-teal-light)">
      <Group align="flex-start" wrap="nowrap" gap="md">
        <ThemeIcon size={40} radius="md" variant="white" color="teal">{way === "history" ? <IconHistory size={22} /> : <IconTable size={22} />}</ThemeIcon>
        <Stack gap={6} className="min-w-0 flex-1">
          <Text size="xs" fw={700} tt="uppercase" c="var(--mantine-color-teal-text)">{t("mimir's pick for {name}", { name })}</Text>
          <Title order={3} fz="lg">{way === "history" ? t("This looks like a log of things that happened") : t("This looks like a table with the answer in it")}</Title>
          {why.map((w, i) => (
            <Group key={i} gap="xs" wrap="nowrap" align="flex-start">
              <Text c="var(--mantine-color-teal-text)" mt={2} className="shrink-0" component="span">{w.icon}</Text>
              <Text size="sm">{w.text}</Text>
            </Group>
          ))}
          <Text size="sm" mt={4}>
            {t("Not right?")}{" "}
            <Anchor component="button" type="button" size="sm" fw={650} onClick={onSwitch}>
              {way === "history" ? t("Use it as a table with the answer in it") : t("Use it as a log of things that happened")}
            </Anchor>
          </Text>
        </Stack>
      </Group>
    </Card>
  );
}

// day shows a YYYY-MM-DD date as "3 Jun 2026".
const day = (s: string) => (s ? new Date(s + "T00:00:00").toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" }) : "");

function Steps({ step, way, onStep }: { step: number; way?: Way; onStep: (n: number) => void }) {
  const names = [t("Your data"), t("Look at your data"), ...(way === "table" ? [t("The answer"), t("Check and teach")] : [t("What it's about"), t("What to predict"), t("Check and teach")])];
  return (
    <Group gap={6} wrap="wrap">
      {names.map((n, i) => (
        <Badge key={n} size="lg" radius="xl" tt="none" fw={600} variant={i + 1 === step ? "filled" : i + 1 < step ? "light" : "default"} color={i + 1 <= step ? "teal" : "gray"}
          className={i + 1 < step ? "cursor-pointer" : undefined} onClick={() => onStep(i + 1)} leftSection={i + 1 < step ? <IconCircleCheck size={14} /> : `${i + 1}`}>
          <span className={i + 1 === step ? undefined : "hidden sm:inline"}>{n}</span>
        </Badge>
      ))}
    </Group>
  );
}

function Footer({ back, next }: { back: () => void; next: ReactNode }) {
  return (
    <Group justify="space-between" wrap="wrap-reverse" gap="sm">
      <Button variant="subtle" color="gray" leftSection={<IconArrowLeft size={18} />} onClick={back}>{t("Back")}</Button>
      {next}
    </Group>
  );
}
