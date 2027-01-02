import { Button, TextInput } from "@mantine/core";
import { IconChartBar, IconDatabase, IconFileText, IconListCheck, IconPin, IconPinFilled, IconPlus, IconRoute, IconSearch } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";

import { listCollections, listModels, listSolutionPins, listSolutions, listVisitForecasts, listVisitPlans, whoAmI } from "../../../api/queries";
import { Acts, Entry, GoCard, Grid, Lines, Note, Page, Pane, Pills, Says, Side, Small, Tag } from "../../../components/kit";
import { ButtonLink } from "../../../components/links";
import { ToneTag } from "../../../components/UseParts";
import { t } from "../../../i18n";
import { pinKey, SolutionLinkTo, solutionKinds, usePins, useSolutions, type Solution } from "../../../lib/solutions";

const search = z.object({ kind: z.enum(["own", "forecast", "visits", "documents", "ask", "menu"]).optional(), q: z.string().optional(), open: z.string().optional() });

export const Route = createFileRoute("/_app/solutions/")({
  validateSearch: search,
  loader: ({ context }) => Promise.all([
    context.queryClient.ensureQueryData(listSolutions),
    context.queryClient.ensureQueryData(listVisitPlans),
    context.queryClient.ensureQueryData(listVisitForecasts),
    context.queryClient.ensureQueryData(listCollections),
    context.queryClient.ensureQueryData(listModels),
    context.queryClient.ensureQueryData(listSolutionPins),
  ]),
  component: Solutions,
});

function Solutions() {
  const s = Route.useSearch();
  const navigate = Route.useNavigate();
  const set = (patch: z.infer<typeof search>) => void navigate({ search: (cur) => ({ ...cur, ...patch }), replace: true });
  const { data: me } = useSuspenseQuery(whoAmI);
  const canMake = me.permissions.includes("models.write");
  const { solutions } = useSolutions();
  const pins = usePins();
  const q = (s.q ?? "").trim().toLowerCase();
  const inKind = (x: Solution) => !s.kind || (s.kind === "menu" ? pins.pinned(x.kind, x.ref) : x.kind === s.kind);
  const shown = solutions.filter((x) => inKind(x) && (!q || x.name.toLowerCase().includes(q)));
  const tabs = [
    { value: "all", label: t("All"), n: solutions.length },
    { value: "menu", label: t("In the menu"), n: solutions.filter((x) => pins.pinned(x.kind, x.ref)).length },
    ...solutionKinds.map((k) => ({ value: k.id, label: k.label, n: solutions.filter((x) => x.kind === k.id).length })),
  ].filter((c) => c.n > 0 || c.value === (s.kind ?? "all") || c.value === "menu");
  const open = shown.find((x) => pinKey(x.kind, x.ref) === s.open) ?? shown[0];

  return (
    <Page
      title={t("Solutions")}
      intro={t("Put answers to work: a list, a plan, or something your team can ask.")}
      actions={canMake && <ButtonLink to="/solutions/new" leftSection={<IconPlus size={18} />}>{t("New solution")}</ButtonLink>}
    >
      <Side min={320}>
        <Pane title={t("Yours")}>
          <Pills label={t("Kind of solution")} value={s.kind ?? "all"} onChange={(v) => set({ kind: v === "all" ? undefined : v as z.infer<typeof search>["kind"], open: undefined })} data={tabs.map((c) => ({ value: c.value, label: c.label }))} />
          {solutions.length > 6 && (
            <TextInput placeholder={t("Find a solution")} aria-label={t("Find a solution")} leftSection={<IconSearch size={18} />}
              value={s.q ?? ""} onChange={(e) => set({ q: e.currentTarget.value || undefined })} />
          )}
          {shown.length === 0
            ? <Says>{s.kind === "menu" ? t("Nothing is in the menu yet. Open a solution and put it in the menu, so it is one click away.") : t("No solution matches.")}</Says>
            : (
              <Lines label={t("Your solutions")}>
                {shown.map((x) => (
                  <Entry key={x.kind + x.ref} on={x === open} icon={<x.icon />} title={x.name} text={solutionKinds.find((k) => k.id === x.kind)?.label}
                    onPick={() => set({ open: pinKey(x.kind, x.ref) })} />
                ))}
              </Lines>
            )}
        </Pane>
        {open && <Opened key={open.kind + open.ref} x={open} pinned={pins.pinned(open.kind, open.ref)} onPin={() => pins.toggle(open.kind, open.ref)} busy={pins.busy} />}
      </Side>
      {canMake && (
        <>
          <Small>{t("Make a new one")}</Small>
          <Grid min={260}>
            <GoCard icon={<IconPlus />} title={t("Put together your own")} text={t("Your list, your questions, your rules. 4 small steps.")} to={{ to: "/solutions/build" }} />
            <GoCard icon={<IconChartBar />} title={t("Order forecast")} text={t("Who will order, and how much? Ready-made.")} to={{ to: "/visits/forecasts/new" }} />
            <GoCard icon={<IconRoute />} title={t("Plan visits")} text={t("Who goes where, and when? Ready-made.")} to={{ to: "/visits/new" }} />
            <GoCard icon={<IconFileText />} title={t("Ask your documents")} text={t("Add files, then ask. No teaching.")} to={{ to: "/documents", search: { new: true } }} />
            <GoCard icon={<IconDatabase />} title={t("Ask your data")} text={t("Ask your tables in normal words.")} to={{ to: "/ask" }} />
            <GoCard icon={<IconListCheck />} title={t("Ask about a whole list")} text={t("Just the answers, without rules.")} to={{ to: "/scoring" }} />
          </Grid>
        </>
      )}
    </Page>
  );
}

// Opened is the solution picked on the left: what it does, and its buttons.
function Opened({ x, pinned, onPin, busy }: { x: Solution; pinned: boolean; onPin: () => void; busy: boolean }) {
  const kind = solutionKinds.find((k) => k.id === x.kind)!;
  return (
    <Pane title={x.name} intro={x.about} grow={1.4}
      end={
        <Acts>
          <Button component={SolutionLinkTo} link={x.link} variant="light">{t("Open")}</Button>
          <Button variant="default" onClick={onPin} disabled={busy} leftSection={pinned ? <IconPinFilled size={18} /> : <IconPin size={18} />} aria-pressed={pinned}>
            {pinned ? t("Take out of the menu") : t("Put in the menu")}
          </Button>
        </Acts>
      }>
      <Acts><Tag>{kind.label}</Tag><ToneTag tone={x.tone}>{x.status}</ToneTag></Acts>
      {x.asks.length > 0 && (
        <div className="k-box">
          <b className="k-name">{t("What it does")}</b>
          <ul className="m-0 flex list-disc flex-col gap-1 pl-5">
            {x.asks.map((a) => <li key={a} className="k-says">{a}</li>)}
          </ul>
        </div>
      )}
      {x.out && <Note>{x.out}</Note>}
    </Pane>
  );
}
