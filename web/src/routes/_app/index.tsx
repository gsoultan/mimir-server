import { Progress } from "@mantine/core";
import { IconAlertTriangle, IconBooks, IconBox, IconChecklist, IconCircleCheck, IconFileText, IconLoader2, IconMessageCircle, IconPlugConnected, IconPlus, IconUpload, IconX } from "@tabler/icons-react";
import { useQueries, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState, type ReactNode } from "react";

import type { Model } from "../../api/gen/mimir/v1/model_pb";
import { JobStatus } from "../../api/gen/mimir/v1/training_pb";
import { listArchitectures, listJobs, listModels, modelQuality, modelReviews, whoAmI } from "../../api/queries";
import { EightSteps } from "../../components/EightSteps";
import { Acts, Box, GoCard, GoLine, Grid, Line, Lines, More, Page, Pane, Pills, Side, Tag } from "../../components/kit";
import { AnchorLink, ButtonLink } from "../../components/links";
import { shapeOf, weak } from "../../components/ModelSteps";
import { isSeen, isUnsure, saysChange } from "../../lib/changes";
import { ago } from "../../lib/format";
import { answerWord, rightWord } from "../../lib/models";
import { stepAt, steps } from "../../lib/steps";
import { active, progress, whyFailed } from "../../lib/training";
import { useUnfinished } from "../../lib/unfinished";
import { locale, t } from "../../i18n";

export const Route = createFileRoute("/_app/")({
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listArchitectures),
  ]),
  component: Home,
});

const day = 86_400_000;

function greeting() {
  const h = new Date().getHours();
  return h < 5 ? t("Good evening") : h < 12 ? t("Good morning") : h < 18 ? t("Good afternoon") : t("Good evening");
}

function Home() {
  const { data } = useSuspenseQuery(listModels);
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  const models = data.models;
  const archOf = (m: Model) => archs.architectures.find((a) => a.name === m.architecture);
  const first = (me.user?.name ?? "").split(" ")[0] ?? "";

  // Runs, for editors: live ones and those that ended in the last day.
  const [allNews, setAllNews] = useState(false);
  const { data: jobs } = useQuery({ ...listJobs, enabled: canWrite, refetchInterval: (q) => (q.state.data?.jobs.some(active) ? 3000 : false) });
  // How each model does in use, to spot ones getting fewer answers right.
  const shown = models.slice(0, 12);
  const quality = useQueries({ queries: shown.map((m) => ({ ...modelQuality(m.id), staleTime: 60_000 })) });
  const qualityOf = (id: string) => quality[shown.findIndex((m) => m.id === id)]?.data;

  // Answers a model wasn't sure of wait for someone to check them.
  const checked = canWrite ? shown.filter((m) => m.reviewBelow > 0) : [];
  const reviews = useQueries({ queries: checked.map((m) => ({ ...modelReviews(m.id), staleTime: 60_000 })) });
  const toCheck = checked.map((m, i) => ({ m, n: Number(reviews[i]?.data?.waiting ?? 0) })).filter((x) => x.n > 0);
  const [unfinished, forget] = useUnfinished();

  if (models.length === 0) return <FirstRun canWrite={canWrite} name={first} />;

  const recent = (t?: { seconds: bigint }) => !!t && Date.now() - Number(t.seconds) * 1000 < day;
  const attention: ReactNode[] = [];
  for (const m of shown) {
    const q = qualityOf(m.id);
    if (q?.dropped) {
      attention.push(
        <Line key={"drop" + m.id} tone="look" icon={<IconAlertTriangle size={20} />}
          title={t("{name} is getting fewer answers right", { name: m.name })}
          text={t("{n1} of 100 right this week, against {n2} when it was taught. Newer examples would help.", { n1: Math.round(q.weekAccuracy * 100), n2: Math.round(m.accuracy * 100) })}>
          <ButtonLink size="sm" variant="default" to="/models/$id" params={{ id: m.id }}>{t("Look into it")}</ButtonLink>
        </Line>,
      );
    }
    if (q?.dataChanged) {
      const big = q.dataChanges.filter((c) => c.aLot);
      const cols = big.map((c) => saysChange(c).title);
      const seen = big.find(isSeen), unsure = big.every(isUnsure);
      attention.push(
        <Line key={"data" + m.id} tone="look" icon={<IconAlertTriangle size={20} />}
          title={unsure ? t("{name} is less sure of its answers", { name: m.name })
            : seen?.of === "photo" ? t("{name} is being sent different photos", { name: m.name })
            : seen ? t("{name} is being sent different sounds", { name: m.name })
            : t("{name} is being asked different questions", { name: m.name })}
          text={unsure ? t("Something it is asked about may be new to it.")
            : seen ? t("{change}, so its answers may be less reliable.", { change: saysChange(seen).title })
            : cols.length === 1
            ? t("{columns} looks different from the examples it learned from, so its answers may be less reliable.", { columns: cols[0] })
            : t("{columns} look different from the examples it learned from, so its answers may be less reliable.", { columns: cols.join(", ") })}>
          <ButtonLink size="sm" variant="default" to="/models/$id" params={{ id: m.id }}>{t("Look into it")}</ButtonLink>
        </Line>,
      );
    }
  }
  for (const j of jobs?.jobs ?? []) {
    if (active(j)) {
      attention.push(
        <Line key={j.id} icon={<IconLoader2 size={20} className="animate-spin [animation-duration:2s]" />}
          title={j.status === JobStatus.QUEUED ? t("{name} is waiting to start", { name: j.name }) : t("{name} is learning", { name: j.name })}
          text={<>{t("Pass {n1} of {n2} · started {createTime}", { n1: Math.min(j.epoch + 1, j.settings?.epochs ?? 1), n2: j.settings?.epochs ?? 1, createTime: ago(j.createTime) })}<Progress value={progress(j)} size="sm" mt={8} maw={380} animated aria-label={t("Progress")} /></>}>
          <ButtonLink size="sm" variant="default" to="/training/$id" params={{ id: j.id }}>{t("Watch")}</ButtonLink>
        </Line>,
      );
    } else if (j.status === JobStatus.SUCCEEDED && recent(j.endTime)) {
      attention.push(
        <Line key={j.id} icon={<IconCircleCheck size={20} />} title={t("{name} finished learning", { name: j.name })}
          text={t("Gets {n1} of 100 right · {endTime}", { n1: Math.round(j.accuracy * 100), endTime: ago(j.endTime) })}>
          <ButtonLink size="sm" variant="default" to="/try" search={{ model: j.modelId }}>{t("Try it")}</ButtonLink>
        </Line>,
      );
    } else if (j.status === JobStatus.FAILED && recent(j.endTime ?? j.createTime)) {
      attention.push(
        <Line key={j.id} tone="look" icon={<IconX size={20} />} title={t("{name} didn't finish", { name: j.name })} text={j.error ? whyFailed(j.error) : t("It stopped with an error.")}>
          <ButtonLink size="sm" variant="default" to="/training/$id" params={{ id: j.id }}>{t("See why")}</ButtonLink>
        </Line>,
      );
    }
  }
  const needsLook = (m: Model) => { const q = qualityOf(m.id); return !!q && (q.dropped || q.dataChanged) || weak(m, shapeOf(m, archOf(m))); };
  const dropped = shown.filter(needsLook).length;
  const ready = models.length === 1 ? t("1 model is ready to answer.") : t("{n} models are ready to answer.", { n: models.length.toLocaleString(locale) });
  const look = dropped === 0 ? "" : dropped === 1 ? t("One needs a look.") : t("{n} need a look.", { n: dropped.toLocaleString(locale) });
  const summary = look ? `${ready} ${look}` : ready;

  // What is worth a look, what went wrong first; the rest is under Models.
  const news = attention.slice(0, 8);
  const openPlaces = (unfinished ? 1 : 0) + toCheck.length;

  return (
    <Page title={`${greeting()}${first ? `, ${first}` : ""}`} intro={summary}>
      {canWrite && <MakeOne />}

      {(attention.length > 0 || openPlaces > 0) && (
        <Side>
          {attention.length > 0 && (
            <Pane title={t("Worth a look")} intro={t("mimir watches your models and tells you what changed.")} grow={openPlaces ? 1.6 : 1}>
              <Lines>{news.slice(0, allNews ? undefined : 3)}</Lines>
              {news.length > 3 && <More onClick={() => setAllNews(!allNews)}>{allNews ? t("Show fewer") : t("Show all {n}", { n: news.length })}</More>}
            </Pane>
          )}
          {openPlaces > 0 && (
            <Pane title={t("Go on where you stopped")} grow={1}>
              <Lines>
                {unfinished && (
                  <Box title={unfinished.name} text={t("Step {n} of 8: {step}", { n: stepAt(unfinished.step) + 1, step: steps[stepAt(unfinished.step)]?.name })}
                    end={<Acts><ButtonLink size="sm" variant="light" to={unfinished.href}>{t("Go on")}</ButtonLink><ButtonLink size="sm" variant="subtle" color="gray" to="/" onClick={forget}>{t("Forget it")}</ButtonLink></Acts>}>
                    <div className="k-eight" aria-hidden>{steps.map((st, i) => <span key={st.id} data-on={i <= stepAt(unfinished.step) || undefined} />)}</div>
                  </Box>
                )}
                {toCheck.slice(0, 3).map(({ m, n }) => (
                  <Line key={m.id} icon={<IconChecklist />} title={n === 1 ? t("1 answer to check") : t("{n} answers to check", { n: n.toLocaleString(locale) })} text={t("{name} was not sure. Your answers teach it.", { name: m.name })}>
                    <ButtonLink size="sm" variant="default" to="/models/$id" params={{ id: m.id }} search={{ tab: "review" }}>{t("Check them")}</ButtonLink>
                  </Line>
                ))}
              </Lines>
            </Pane>
          )}
        </Side>
      )}

      <Pane title={t("Your models")} intro={t("What they answer, how many they get right, and how often people ask.")}
        actions={<ButtonLink size="sm" variant="default" to="/models">{models.length > 6 ? t("See all {n}", { n: models.length.toLocaleString(locale) }) : t("See all")}</ButtonLink>}>
        <Lines>
          {models.slice(0, 6).map((m) => {
            const arch = archOf(m), q = qualityOf(m.id), right = rightWord(m, arch);
            return (
              <div key={m.id} className="k-line k-model">
                <span className="k-icon"><IconBox /></span>
                <span className="min-w-0"><AnchorLink to="/models/$id" params={{ id: m.id }} c="inherit" className="k-name">{m.name}</AnchorLink><span className="k-says">{answerWord(arch, m)}</span></span>
                <b className="k-model-right">{right || "–"}</b>
                <span className="k-says k-model-asked">{!q || q.weekAnswers === 0n ? t("Not asked this week") : t("{n} this week", { n: Number(q.weekAnswers).toLocaleString(locale) })}</span>
                <span className="k-model-tag"><Tag tone={needsLook(m) ? "look" : "good"}>{needsLook(m) ? t("Needs a look") : t("Ready")}</Tag></span>
                <ButtonLink size="sm" variant="default" to="/try" search={{ model: m.id }}>{t("Try")}</ButtonLink>
              </div>
            );
          })}
        </Lines>
      </Pane>

      <Grid min={230}>
        <GoCard to={{ to: "/try" }} icon={<IconMessageCircle />} title={t("Ask a model")} text={t("Type a question or add a photo, and see the answer.")} />
        {canWrite && <GoCard to={{ to: "/templates" }} icon={<IconBooks />} title={t("Start from a template")} text={t("Ready problems with example data.")} />}
        <GoCard to={{ to: "/documents" }} icon={<IconFileText />} title={t("Ask your documents")} text={t("Answers from your own files, with the page they came from.")} />
        <GoCard to={{ to: "/apps" }} icon={<IconPlugConnected />} title={t("Connect an app")} text={t("Make a key and copy a ready question.")} />
      </Grid>
    </Page>
  );
}

// MakeOne is the way into a new model: what people have, and the eight
// steps mimir takes them through.
function MakeOne() {
  const [have, setHave] = useState<"data" | "photos" | "text">("data");
  const says = { data: t("Add your lists"), photos: t("Add your photos"), text: t("Add your texts") }[have];
  const to = { data: "/models/build/data", photos: "/models/teach", text: "/models/finetune" }[have];
  return (
    <Pane title={t("Make a new model")} intro={t("What do you have? mimir then takes you through 8 small steps, one at a time.")}>
      <Pills label={t("What do you have?")} value={have} onChange={setHave} data={[{ value: "data", label: t("Your data") }, { value: "photos", label: t("Photos") }, { value: "text", label: t("Text") }]} />
      <EightSteps first={says} lit />
      <Acts>
        <ButtonLink to={to} search={have === "photos" ? { data: "photos" } : undefined}>{t("Start with step 1")}</ButtonLink>
        <ButtonLink variant="default" to="/templates">{t("I have nothing yet, show me an example")}</ButtonLink>
      </Acts>
    </Pane>
  );
}

// A server with no models yet: three ways to start.
function FirstRun({ canWrite, name }: { canWrite: boolean; name: string }) {
  if (!canWrite) {
    return (
      <Page title={name ? t("Welcome, {name}", { name }) : t("Welcome")} intro={t("No models have been shared with you yet. Ask an editor or admin to give you access.")}>
        <Pane title={t("While you wait")}>
          <GoLine icon={<IconFileText />} title={t("Ask your documents")} text={t("You can already ask questions of your team's documents.")} to={{ to: "/documents" }} />
        </Pane>
      </Page>
    );
  }
  return (
    <Page title={name ? t("Welcome to mimir, {name}", { name }) : t("Welcome to mimir")} intro={t("A model learns from your examples. Then it can answer for new ones.")}>
      <MakeOne />
      <Pane title={t("Other ways to begin")}>
        <Grid min={230}>
          <GoCard soft to={{ to: "/templates" }} icon={<IconBooks />} title={t("Look at an example")} text={t("Real problems with example data you can try right away. You can't break anything.")} />
          <GoCard soft to={{ to: "/models/build" }} icon={<IconPlus />} title={t("Help me choose")} text={t("Say what you want to know and we show the easiest way there, step by step.")} />
          <GoCard soft to={{ to: "/models/new" }} icon={<IconUpload />} title={t("I have a model file")} text={t("Upload a Mimir Model, ONNX or GGUF file, or a ZIP of a Hugging Face model folder. It takes a minute.")} />
        </Grid>
      </Pane>
    </Page>
  );
}
