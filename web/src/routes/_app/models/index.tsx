import { TextInput } from "@mantine/core";
import { IconChartBar, IconLayoutGrid, IconListCheck, IconPhoto, IconPlus, IconSearch, IconTable, IconTrophy, IconTypography, IconUpload } from "@tabler/icons-react";
import { useQueries, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useDeferredValue, useState } from "react";
import { z } from "zod";

import type { Architecture, Model } from "../../../api/gen/mimir/v1/model_pb";
import type { VisitForecast } from "../../../api/gen/mimir/v1/visit_pb";
import { listArchitectures, listModels, listVisitForecasts, modelQuality, whoAmI } from "../../../api/queries";
import { DayBars } from "../../../components/DayBars";
import { Acts, Entry, Facts, Grid, GoCard, Lines, Note, Pane, Pills, Says, Side, Small, Tag } from "../../../components/kit";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { TeachAgain } from "../../../components/TeachAgain";
import { t } from "../../../i18n";
import { learnsWith } from "../../../lib/algorithms";
import { ago, bytes } from "../../../lib/format";
import { fromOrders } from "../../../lib/forecasts";
import { answerWord, rightWord } from "../../../lib/models";
import { shapeOf, weak } from "../../../components/ModelSteps";
import { usedBySummary, useUsedBy } from "../../../lib/usedby";

const filters = ["all", "fine", "look"] as const;
type Filter = (typeof filters)[number];

// Your models: find one on the left, see how it does on the right, and the
// other ways to work with models under it. The filter, the words looked
// for and the model picked are kept in the address.
export const Route = createFileRoute("/_app/models/")({
  validateSearch: z.object({ show: z.enum(filters).optional(), q: z.string().optional(), pick: z.string().optional() }),
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listArchitectures),
    context.queryClient.ensureQueryData(listVisitForecasts),
  ]),
  component: Models,
});

function Models() {
  const search = Route.useSearch();
  const navigate = useNavigate();
  const { data } = useSuspenseQuery(listModels);
  const { data: archs } = useSuspenseQuery(listArchitectures);
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: fdata } = useSuspenseQuery(listVisitForecasts);
  const usedBy = useUsedBy();
  const canWrite = me.permissions.includes("models.write");
  const [query, setQuery] = useState(search.q ?? "");
  const filter: Filter = search.show ?? "all";
  const go = (s: Partial<typeof search>) => void navigate({ to: "/models", search: { ...search, ...s }, replace: true });
  const q = useDeferredValue(query).trim().toLowerCase();
  const archOf = (m: Model) => archs.architectures.find((a) => a.name === m.architecture);
  // An order forecast is a ready-made solution made of two models. Both
  // show here, each saying which forecast it is part of.
  const partOf = new Map(fdata.forecasts.flatMap((f) => [[f.chanceModelId, f], [f.amountModelId, f]] as const).filter(([id]) => id !== ""));
  const models = data.models;
  const quality = useQueries({ queries: models.map((m) => ({ ...modelQuality(m.id), staleTime: 60_000 })) });
  const dropped = (i: number) => !!(quality[i]?.data?.dropped || quality[i]?.data?.dataChanged) || weak(models[i]!, shapeOf(models[i]!, archOf(models[i]!)));
  const looks = models.filter((_, i) => dropped(i)).length;
  const total = models.length;
  const shown = models
    .map((m, i) => ({ m, i }))
    .filter(({ m, i }) => (filter === "all" || (filter === "look") === dropped(i)) && (!q || m.name.toLowerCase().includes(q) || m.description.toLowerCase().includes(q)));
  const picked = shown.find(({ m }) => m.id === search.pick) ?? shown[0];

  return (
    <Page
      title={t("Your models")}
      intro={t("Everything you taught, and how well each one does.")}
      actions={canWrite && <ButtonLink to="/models/build" leftSection={<IconPlus size={18} />}>{t("Build a model")}</ButtonLink>}
    >
      {total === 0 ? (
        <Pane title={t("No models yet")} intro={canWrite ? t("Build one and it shows up here. We walk you through it.") : t("Ask an editor or admin to share one with you.")}
          end={canWrite && <ButtonLink to="/models/build" leftSection={<IconPlus size={18} />}>{t("Build a model")}</ButtonLink>} />
      ) : (
        <Side min={340}>
          <Pane grow={1} label={t("Your models")}>
            <TextInput label={t("Find a model")} leftSection={<IconSearch size={18} />} value={query}
              onChange={(e) => { setQuery(e.currentTarget.value); go({ q: e.currentTarget.value || undefined, pick: undefined }); }} />
            <Pills label={t("Show")} value={filter} onChange={(v) => go({ show: v, pick: undefined })} data={[
              { value: "all", label: t("All {n}", { n: total }) },
              { value: "fine", label: t("Doing fine {n}", { n: total - looks }) },
              ...(looks > 0 ? [{ value: "look" as const, label: t("Needs a look {n}", { n: looks }) }] : []),
            ]} />
            {shown.length === 0 ? <Says>{query ? t("No model matches \"{query}\".", { query }) : t("No model matches this filter.")}</Says> : (
              <Lines label={t("Your models")}>
                {shown.map(({ m, i }) => (
                  <Entry key={m.id} on={m.id === picked?.m.id} onPick={() => go({ pick: m.id })} icon={<KindMark arch={archOf(m)} />}
                    title={m.name} text={answerWord(archOf(m), m)}
                    right={dropped(i) ? <Tag tone="look">{t("Needs a look")}</Tag> : <Tag tone="good">{t("Ready")}</Tag>} />
                ))}
              </Lines>
            )}
          </Pane>
          {picked && <ModelPane key={picked.m.id} m={picked.m} arch={archOf(picked.m)} look={dropped(picked.i)} forecast={partOf.get(picked.m.id)} used={usedBySummary(usedBy.get(picked.m.id))} canWrite={canWrite} />}
        </Side>
      )}
      <Grid min={220}>
        {canWrite && <GoCard icon={<IconTrophy size={22} />} title={t("Put models side by side")} text={t("Which one gets the most right?")} to={{ to: "/benchmarks" }} />}
        {canWrite && <GoCard icon={<IconListCheck size={22} />} title={t("Ask about a whole list")} text={t("One answer for each row of a file.")} to={{ to: "/scoring" }} />}
        {canWrite && <GoCard icon={<IconUpload size={22} />} title={t("Bring a model")} text={t("Upload one that you made somewhere else.")} to={{ to: "/models/new" }} />}
        <GoCard icon={<IconLayoutGrid size={22} />} title={t("Start from a template")} text={t("Ready problems with example data.")} to={{ to: "/templates" }} />
      </Grid>
    </Page>
  );
}

function KindMark({ arch }: { arch?: Architecture }) {
  if (arch?.output === "text" || arch?.input === "text") return <IconTypography size={20} />;
  if (arch?.input === "image" || arch?.input === "photo_table" || arch?.input === "scene") return <IconPhoto size={20} />;
  if (arch?.output === "number") return <IconChartBar size={20} />;
  return <IconTable size={20} />;
}

// ModelPane is the model picked on the left: how well it does, how often it
// is asked, and what to do with it next.
function ModelPane({ m, arch, look, forecast, used, canWrite }: { m: Model; arch?: Architecture; look: boolean; forecast?: VisitForecast; used: string; canWrite: boolean }) {
  const { data: quality } = useQuery(modelQuality(m.id));
  const checked = Number(quality?.weekFeedback ?? 0n);
  const right = rightWord(m, arch);
  const plain = arch?.output === "text" || arch?.output === "transcript" || arch?.output === "matches" || arch?.output === "embeddings" || arch?.output === "relevance";
  return (
    <Pane grow={1.2} title={<AnchorLink c="inherit" fz="inherit" fw="inherit" to="/models/$id" params={{ id: m.id }} className="break-words">{m.name}</AnchorLink>} intro={answerWord(arch, m)}
      actions={look ? <Tag tone="look">{t("Needs a look")}</Tag> : <Tag tone="good">{t("Ready")}</Tag>}
      end={
        <Acts>
          <ButtonLink variant="light" to="/models/$id" params={{ id: m.id }}>{t("Open")}</ButtonLink>
          <ButtonLink variant="default" to="/try" search={{ model: m.id }}>{t("Try it")}</ButtonLink>
          {canWrite && !plain && <ButtonLink variant="default" to="/scoring" search={{ model: m.id }}>{t("Score a list")}</ButtonLink>}
          {canWrite && !plain && m.jobId !== "" && <TeachAgain model={m} />}
        </Acts>
      }>
      <Facts min={130} items={[
        !!right && [t("Gets right"), right],
        !plain && [t("Asked this week"), Number(quality?.weekAnswers ?? 0n).toLocaleString()],
        [t("Last taught"), ago(m.updateTime ?? m.createTime)],
      ]} />
      {look && quality?.dropped && (
        <Note tone="look">{t("It got {then} right when you taught it, and {now} this week. Teach it again with newer rows.", { then: Math.round(m.accuracy * 100), now: Math.round((quality.weekAccuracy ?? 0) * 100) })}</Note>
      )}
      {look && !quality?.dropped && quality?.dataChanged && <Note tone="look">{t("The questions it gets now look different from the rows it learned from. Teach it again with newer rows.")}</Note>}
      {weak(m, shapeOf(m, arch)) && <Note tone="look">{arch?.output === "number" ? t("Only {n} of 100 answers are close, so don't trust it yet. More rows or other choices may help.", { n: Math.round(m.accuracy * 100) }) : t("Only {n} of 100 answers are right, so don't trust it yet. More rows or other choices may help.", { n: Math.round(m.accuracy * 100) })}</Note>}
      {m.description && <Says>{m.description}</Says>}
      {forecast && (
        <Says>
          {forecast.history ? t("Learns from a history:") : fromOrders(forecast) ? t("Learns from orders:") : t("Part of the order forecast")}{" "}
          <AnchorLink to="/visits/forecasts/$id" params={{ id: forecast.id }}>{forecast.name}</AnchorLink>
        </Says>
      )}
      {!plain && (
        <div>
          <Small>{t("Asked each day")}</Small>
          <DayBars quality={quality} />
        </div>
      )}
      <Facts min={130} items={[
        [t("Learns with"), learnsWith(arch)],
        !!m.version && m.version.length <= 12 && [t("Version"), m.version],
        [t("Size"), bytes(m.sizeBytes)],
        [t("Used by"), used || t("Nothing yet")],
        checked > 0 && [t("Right this week"), t("{n} of 100", { n: Math.round((quality?.weekAccuracy ?? 0) * 100) })],
      ]} />
    </Pane>
  );
}
