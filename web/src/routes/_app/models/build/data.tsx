import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Group, Stack, Text, ThemeIcon } from "@mantine/core";
import { IconAlertCircle, IconCalendar, IconCircleCheck, IconCopy, IconDatabase, IconFile, IconHistory, IconListNumbers, IconRepeat, IconSparkles, IconTable } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";
import { z } from "zod";

import { message } from "../../../../api/client";
import type { DataProfile } from "../../../../api/gen/mimir/v1/profile_pb";
import { DatasetService, type ModelData } from "../../../../api/gen/mimir/v1/training_pb";
import { listModelData, whoAmI } from "../../../../api/queries";
import { ConnectionPicker, kindOf } from "../../../../components/Connections";
import { CsvDrop, type CsvFile } from "../../../../components/CsvDrop";
import { ProfileView } from "../../../../components/DataProfile";
import { Lines, Pane, Pick, Says, Side, StepPage } from "../../../../components/kit";
import { count } from "../../../../lib/templates";
import { QueryEditor } from "../../../../components/QueryBuilder";
import { ago } from "../../../../lib/format";
import { goalOf } from "../../../../lib/goals";
import { answerOf, handOff, wayOf, type Way } from "../../../../lib/handoff";
import { joined } from "../../../../lib/history";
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
  const [from, setFrom] = useState<"upload" | "database" | "model">("upload");
  // like is the model whose rows were picked to start from, if any: its
  // query fills the database fields, and how it read them is kept.
  const [like, setLike] = useState<ModelData>();
  const reused = useQuery({ ...listModelData, enabled: canConnect });
  const others = reused.data?.data ?? [];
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
    await readFrom(source(), like);
  };
  // readFrom reads the rows. Rows picked from a model are read the way
  // that model read them, with its answer column or its who and when.
  const readFrom = async (src: ReturnType<typeof source>, m?: ModelData) => {
    let res = await look.mutateAsync(src);
    const p = res.profile!;
    const w = m ? (m.who && m.when ? "history" : m.answer ? "table" : wayOf(p)) : wayOf(p);
    const a = w === "table" ? (m?.answer || answerOf(p, kind)) : "";
    if (a) res = await look.mutateAsync({ ...src, answer: a });
    setProfile(res.profile);
    setWay(w);
    setAnswer(a);
  };
  const clear = () => { setProfile(undefined); setWay(undefined); look.reset(); };
  // changed drops the model the rows were picked from once they change.
  const changed = () => { setLike(undefined); clear(); };
  const reuse = (m: ModelData) => {
    setFrom("database");
    setLike(m);
    setConnId(m.connectionId);
    setConnKind(m.connectionKind);
    setQuery(m.query);
    clear();
    void readFrom({ connection: { connectionId: m.connectionId }, query: m.query }, m).catch(() => undefined);
  };

  const next = () => {
    const token = handOff({
      file: fromDB ? undefined : file,
      connectionId: fromDB ? connId : undefined,
      connectionKind: fromDB ? connKind : undefined,
      query: fromDB ? query : undefined,
      who: way === "history" ? (like?.who || profile?.who) : undefined,
      also: way === "history" && like?.who ? like.also : undefined,
      when: way === "history" ? (like?.when || profile?.when) : undefined,
      answer: way === "table" ? answer : undefined,
    });
    if (way === "history") void navigate({ to: "/models/build/history", search: { kind, handoff: token } });
    else void navigate({ to: "/models/teach", search: { data: "table", answer: kind, handoff: token } });
  };

  const name = fromDB ? (like ? t("the rows of {model}", { model: like.modelName }) : t("your query")) : file?.name ?? "";
  const ways = [
    { value: "upload" as const, icon: <IconFile size={22} />, title: t("A file on my computer"), text: t("A CSV with a header row") },
    ...(canConnect ? [{ value: "database" as const, icon: <IconDatabase size={22} />, title: t("A database"), text: t("Rows from a saved connection, read again whenever it learns.") }] : []),
    ...(canConnect && (others.length > 0 || from === "model") ? [{ value: "model" as const, icon: <IconCopy size={22} />, title: t("The same rows as a model"), text: t("Start from the rows a model you have was taught from.") }] : []),
  ];
  const about = <>{goal?.title}{profile ? <>{" · "}{count(Number(profile.rows), "row")}{" · "}{count(profile.columns.length, "column")}</> : null}</>;

  if (step === 2 && profile) {
    return (
      <StepPage step="collect" about={about} title={t("Look at your data")}
        intro={<>
          {way === "history"
            ? t("What's in {name}, before anything is taught. mimir reads it as a history of each {who}, by {when}.", { name, who: profile.who, when: profile.when })
            : t("What's in {name}, before anything is taught. mimir reads it as a table, one row per thing.", { name })}
          {" "}<Anchor component="button" type="button" fw={650} onClick={() => setStep(1)}>{t("Read it another way")}</Anchor>
        </>}
        back={{ onClick: () => setStep(1) }}
        next={{ label: way === "history" ? t("Next: what it's about") : t("Next: the answer"), onClick: next, why: t("You can change this later.") }}>
        <Pane title={t("Look inside your table")} intro={t("The data profile. mimir read every row for you.")}>
          <ProfileView p={profile} />
        </Pane>
      </StepPage>
    );
  }

  return (
    <StepPage step="collect" about={about} title={t("Add your data")}
      intro={t("Bring one table as it is, from a file or a database. mimir looks at it, picks the steps that fit, and shows you what's in it before anything is taught.")}
      back={{ onClick: () => void navigate({ to: "/models/build/$goal", params: { goal: kind } }) }}
      next={profile && way
        ? { label: t("Next: look at your data"), onClick: () => setStep(2), why: t("You can change this later.") }
        : { label: t("Look at it"), onClick: () => void read(), disabled: !ready || from === "model", loading: look.isPending, why: from === "model" ? t("Pick the model whose rows to use.") : !ready ? t("Add your data first.") : t("mimir reads it before anything is taught.") }}>
      {look.error && <Alert color="red" icon={<IconAlertCircle />}>{message(look.error)}</Alert>}
      <Side min={300}>
        <Pane grow={1} title={t("Where is your data?")} intro={t("Any table works: a log of things that happened, such as orders, readings or logins, or one row per example with the answer in a column.")}>
          <div role="radiogroup" aria-label={t("Where is your data?")}>
            <Lines>
              {ways.map((w) => <Pick key={w.value} on={from === w.value} onPick={() => { setFrom(w.value); clear(); }} icon={w.icon} title={w.title} text={w.text} />)}
            </Lines>
          </div>
        </Pane>
        <Pane grow={1} title={ways.find((w) => w.value === from)?.title} label={t("Your data")}>
          <Stack gap="sm">
            {from === "model" ? (
              <SameAs data={others} loading={reused.isPending} onPick={reuse} />
            ) : fromDB ? (
              <>
                {like && (
                  <Says>
                    {t("The same rows {model} was taught from. Change them below if you need to.", { model: like.modelName })}{" "}
                    <Anchor component="button" type="button" fw={650} onClick={() => { setFrom("model"); changed(); }}>{t("Pick another model")}</Anchor>
                  </Says>
                )}
                <ConnectionPicker only={["database"]} value={connId} onChange={(id, c) => { setConnId(id); setConnKind(c?.kind ?? ""); changed(); }} />
                {connId
                  ? <QueryEditor connectionId={connId} label={t("Where its rows come from")} minRows={3} query={query} onQuery={(q) => { setQuery(q); changed(); }} stacked />
                  : <Says>{t("Pick a connection above first.")}</Says>}
              </>
            ) : (
              <CsvDrop file={file} onFile={(f) => { setFile(f); clear(); }} hint={t("A CSV with a header row")} />
            )}
          </Stack>
        </Pane>
      </Side>
      {profile && way && <Pick2 p={profile} way={way} answer={answer} name={name} kind={kind} onSwitch={() => setWay(way === "history" ? "table" : "history")} />}
    </StepPage>
  );
}

// SameAs lists the database tables people's models were taught from, so a
// new model can start from the same rows without writing the query again.
function SameAs({ data, loading, onPick }: { data: ModelData[]; loading: boolean; onPick: (m: ModelData) => void }) {
  if (loading) return <Text size="sm" c="dimmed">{t("Looking for your models' data…")}</Text>;
  if (data.length === 0) return <Text size="sm" c="dimmed">{t("None of your models was taught from a saved database connection yet. Models taught from an uploaded file aren't listed, as their rows can't be read again.")}</Text>;
  return (
    <Stack gap="xs">
      <Text size="sm" c="dimmed">{t("Start from the rows a model you have was taught from. mimir reads them again, so they're as new as the database.")}</Text>
      {data.map((m) => (
        <div key={`${m.connectionId} ${m.query}`} className="conn-row">
          <ThemeIcon variant="white" color="gray" size={38} radius="md" className="shrink-0">{m.who ? <IconHistory size={20} /> : <IconTable size={20} />}</ThemeIcon>
          <div className="min-w-0 flex-1">
            <Group gap={8} wrap="wrap">
              <Text fw={650} truncate>{m.modelName}</Text>
              <Badge variant="default" className="border-0">{m.connectionName}</Badge>
            </Group>
            <Text size="xs" c="dimmed" truncate>
              {m.who
                ? t("{kind} · a history of each {who} by {when} · taught {ago}", { kind: kindOf(m.connectionKind).label, who: joined([m.who, ...m.also]), when: m.when, ago: ago(m.createTime) })
                : m.answer
                  ? t("{kind} · answers {answer} · taught {ago}", { kind: kindOf(m.connectionKind).label, answer: m.answer, ago: ago(m.createTime) })
                  : t("{kind} · taught {ago}", { kind: kindOf(m.connectionKind).label, ago: ago(m.createTime) })}
            </Text>
            <Text size="xs" c="dimmed" truncate className="font-mono">{m.query.replace(/\s+/g, " ").trim()}</Text>
          </div>
          <Button variant="white" color="dark" size="sm" leftSection={<IconCopy size={16} />} onClick={() => onPick(m)}>{t("Use these rows")}</Button>
        </div>
      ))}
    </Stack>
  );
}

// Pick says how mimir read the table and why, with a way to read it the
// other way.
function Pick2({ p, way, answer, name, kind, onSwitch }: { p: DataProfile; way: Way; answer: string; name: string; kind: "yes_no" | "number"; onSwitch: () => void }) {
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
    <Pane title={way === "history" ? t("This looks like a log of things that happened") : t("This looks like a table with the answer in it")} intro={t("mimir's pick for {name}", { name })}>
        <Stack gap={6} className="min-w-0 flex-1">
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
    </Pane>
  );
}

// day shows a YYYY-MM-DD date as "3 Jun 2026".
const day = (s: string) => (s ? new Date(s + "T00:00:00").toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" }) : "");
