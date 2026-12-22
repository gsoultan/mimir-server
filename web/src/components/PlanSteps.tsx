import { NumberInput, Stack, Switch, Text, TextInput } from "@mantine/core";
import { IconCalendarEvent, IconCar, IconGauge, IconSortDescending, IconUsers } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";

import { companyDaysOff, whoAmI } from "../api/queries";
import { locale, t } from "../i18n";
import { weekdays } from "../lib/visits";
import { Choices } from "./Choices";
import { localToday, offDates } from "./DaysOff";
import { AnchorLink } from "./links";
import { ListPart, listReady, listSays, useListColumns, useListTitle, type ExtraList } from "./ListSource";
import { below, guess, Order, People, type Result } from "./ResultShape";
import { byOrder, Col, num } from "./solution/fields";
import { Section, Two } from "./solution/Section";

// The names a plan's extra lists go by.
export const peopleListName = "People";
export const daysOffListName = "Days off";

// The columns of a list of days off typed in the builder.
export const daysOffHeader = ["person", "date", "end"];

// The columns that usually say whose a row is, and their person's name.
export const ownerColumns = ["salesperson_id", "salesperson", "sales_id", "sales", "owner_id", "owner", "assigned_to", "person_id", "employee_id", "agent_id", "rep_id"];
export const ownerNameColumns = ["salesperson_name", "sales_name", "owner_name", "person_name", "employee_name", "agent_name", "rep_name"];

type Props = {
  r: Result; set: (p: Partial<Result>) => void;
  // all are the row's columns: the list's, every answer's and the steps'.
  all: string[];
  people: ExtraList; onPeople: (l: ExtraList) => void;
  off: ExtraList; onOff: (l: ExtraList) => void;
  canConnect: boolean; self?: string;
  // children is what each visit offers, after the drive.
  children?: ReactNode;
};

// PlanSections are the settings of a plan by day.
export function PlanSections(p: Props) {
  return (
    <>
      <WhoSection {...p} />
      <DaysSection {...p} />
      <FirstSection {...p} />
      <CapSection {...p} />
      <DriveSection {...p} />
      {p.children}
    </>
  );
}

// WhoSection is who does the work: a column of the list, typed here or
// another list, and which rows each takes.
function WhoSection({ r, set, all, people: list, onPeople, canConnect, self }: Props) {
  const fromRows = r.peopleFromRows, fromList = !fromRows && !!r.peopleList;
  const mode = fromRows ? "rows" : fromList ? "list" : "typed";
  // Changing where the people come from starts their columns over: a
  // column of a list of people isn't one of the rows'.
  const setMode = (v: string) => set({
    peopleFromRows: v === "rows", peopleList: v === "list" ? list.name : "",
    peopleName: "", peopleMatch: "", peopleLat: "", peopleLon: "", peopleStart: "", peopleEnd: "", peopleLimit: "",
    ...(v === "rows" && !r.matchColumn ? { matchColumn: guess(all, ...ownerColumns) } : {}),
    ...(v === "rows" ? { peopleName: guess(all, ...ownerNameColumns) } : {}),
  });
  const info = useListColumns(fromList ? list : undefined, []);
  const title = useListTitle(list);
  const typed = r.people.filter((x) => x.name.trim()).length;
  const need = fromRows ? !r.matchColumn : fromList ? !listReady(list, []) : typed === 0;
  const who = fromRows ? (r.matchColumn ? t("One person for each {name}", { name: r.peopleName || r.matchColumn }) : t("Pick the column that says whose each row is"))
    : fromList ? (need ? t("Pick the list of people") : listSays(title, info)) : typed === 0 ? t("Add the people who do the work") : typed === 1 ? t("1 person") : t("{n} people", { n: typed });
  const says = !fromRows && !need && r.matchColumn ? t("{people}, matched by {name}", { people: who, name: r.matchColumn }) : who;
  const from = fromRows ? all : info.columns;
  const optional = fromRows ? t("Not in the list") : undefined;
  const at = (label: string, key: "peopleLat" | "peopleLon" | "peopleStart" | "peopleEnd", names: string[], hint?: string) =>
    <Col label={label} hint={hint} value={r[key]} data={from} onChange={(v) => set({ [key]: v })} placeholder={optional ?? t("Not in the list")} names={fromRows ? undefined : names} />;
  const starts = r.route && <>
    {at(t("Starts at latitude"), "peopleLat", ["lat", "latitude", "start_lat", "start_latitude"], t("Empty starts in the middle of their rows."))}
    {at(t("Starts at longitude"), "peopleLon", ["lon", "lng", "long", "longitude", "start_lon", "start_longitude"])}
    {at(t("Works from"), "peopleStart", ["start", "starts", "start_time", "from"], t("Such as 08:00."))}
    {at(t("Works until"), "peopleEnd", ["end", "ends", "end_time", "finish", "until"], t("Such as 17:00."))}
  </>;
  return (
    <Section icon={IconUsers} title={t("Who does the work")} says={says} need={need}>
      <Stack gap="md">
        <Choices label={t("Where the people come from")} min={120} value={mode} onChange={setMode}
          data={[{ value: "rows", label: t("A column here") }, { value: "typed", label: t("Type them") }, { value: "list", label: t("Another list") }]} />
        {fromRows && (
          <Two>
            <Col label={t("Whose each row is")} hint={t("Each value becomes one person, such as salesperson_id.")} value={r.matchColumn} data={all} onChange={(matchColumn) => set({ matchColumn })} required />
            <Col label={t("Their name")} hint={t("Empty shows the value itself.")} placeholder={t("The value itself")} value={r.peopleName} data={all} onChange={(peopleName) => set({ peopleName })} />
            {starts}
          </Two>
        )}
        {mode === "typed" && <People value={r.people} matching={!!r.matchColumn} places={r.route} onChange={(v) => set({ people: v })} />}
        {fromList && <>
          <ListPart info={info} value={list} onChange={onPeople} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={self} hint={t("One person a row: their name, and what they take, such as their area.")} />
          {info.columns.length > 0 && (
            <Two>
              <Col label={t("Name")} hint={t("Each person's name.")} value={r.peopleName} data={info.columns} onChange={(peopleName) => set({ peopleName })} names={["name", "salesperson", "person", "employee"]} />
              <Col label={t("Takes rows with")} hint={t("The value each person takes, such as their area.")} placeholder={t("Not in the list")} value={r.peopleMatch} data={info.columns} onChange={(peopleMatch) => set({ peopleMatch })} names={["area", "region", "territory", "zone"]} />
              <Col label={t("At most")} hint={t("The most rows each takes in the whole plan.")} placeholder={t("Not in the list")} value={r.peopleLimit} data={info.columns} onChange={(peopleLimit) => set({ peopleLimit })} names={["limit", "most", "max", "max_visits"]} />
              {starts}
            </Two>
          )}
        </>}
        {!fromRows && <Col label={t("Match people by")} hint={t("Each person then only takes rows with their value, such as their region.")} placeholder={t("Anyone takes any row")} value={r.matchColumn} data={all} onChange={(matchColumn) => set({ matchColumn })} />}
      </Stack>
    </Section>
  );
}

// DaysSection is which days, and who is off on which.
function DaysSection({ r, set, off: list, onOff, canConnect, self }: Props) {
  const off = !!r.daysOffList;
  const info = useListColumns(off ? list : undefined, daysOffHeader);
  const typed = list.source === "typed";
  const need = off && !listReady(list, daysOffHeader);
  const start = r.start ? new Date(`${r.start}T00:00:00`).toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short" }) : "";
  const says = need ? t("Add the days off, or turn them off")
    : r.days === 1 ? (start ? t("1 working day, {date}", { date: start }) : t("1 working day, tomorrow"))
    : start ? t("{n} working days from {date}", { n: r.days, date: start }) : t("{n} working days from tomorrow", { n: r.days });
  const toggle = (d: number) => set({ weekdays: (r.weekdays.includes(d) ? r.weekdays.filter((x) => x !== d) : [...r.weekdays, d]).sort() });
  return (
    <Section icon={IconCalendarEvent} title={t("Which days")} says={says} need={need} start>
      <Stack gap="md">
        <Two>
          <TextInput {...below} type="date" label={t("Start on")} description={t("Empty starts tomorrow, so a daily run always plans ahead.")} value={r.start} onChange={(e) => set({ start: e.currentTarget.value })} />
          <NumberInput {...below} label={t("Working days")} description={t("How many to plan.")} min={1} max={60} value={r.days} onChange={(v) => set({ days: num(v, 5) })} />
        </Two>
        <div>
          <Text size="sm" fw={500} mb={6}>{t("Days worked")}</Text>
          <div className="days" role="group" aria-label={t("Days worked")}>
            {[1, 2, 3, 4, 5, 6, 0].map((d) => <button key={d} type="button" className="day" aria-pressed={r.weekdays.includes(d)} data-on={r.weekdays.includes(d) || undefined} onClick={() => toggle(d)}>{weekdays[d]}</button>)}
          </div>
        </div>
        <CompanyDays r={r} set={set} />
        <Switch label={t("Some people have days off")} description={t("Nobody is planned on their day off. Their rows go to someone else or wait.")} checked={off} onChange={(e) => set({ daysOffList: e.currentTarget.checked ? list.name : "" })} />
        {off && <>
          <ListPart info={info} value={list} onChange={onOff} typedHeader={daysOffHeader} typedLabels={[t("Person (empty: everyone)"), t("From"), t("To (optional)")]}
            canConnect={canConnect} exclude={self} hint={t("One day off a row: the person, the date, and the last date for a longer leave.")} />
          {!typed && info.columns.length > 0 && (
            <Two>
              <Col label={t("Person")} hint={t("Empty rows are everyone's, such as a holiday.")} placeholder={t("Not in the list")} value={r.daysOffPerson} data={info.columns} onChange={(daysOffPerson) => set({ daysOffPerson })} names={["person", "name", "salesperson", "employee", "who"]} />
              <Col label={t("From")} hint={t("The day off, or its first day.")} placeholder={t("Not in the list")} value={r.daysOffDate} data={info.columns} onChange={(daysOffDate) => set({ daysOffDate })} names={["date", "day_off", "start_date", "from", "leave_date"]} />
              <Col label={t("To")} hint={t("The last day of a longer leave.")} placeholder={t("Not in the list")} value={r.daysOffEnd} data={info.columns} onChange={(daysOffEnd) => set({ daysOffEnd })} names={["end", "end_date", "to", "until", "last_day"]} />
            </Two>
          )}
        </>}
      </Stack>
    </Section>
  );
}

// CompanyDays turns the company's days off from Settings on or off for
// this plan, and says what they are.
function CompanyDays({ r, set }: { r: Result; set: (p: Partial<Result>) => void }) {
  const q = useQuery(companyDaysOff);
  const me = useQuery(whoAmI);
  if (!q.data) return null;
  const owner = !!me.data?.permissions.includes("settings.manage");
  const today = localToday();
  const coming = q.data.days.filter((d) => (d.endDate || d.date) >= today);
  if (!q.data.daysOff?.source || q.data.problem) {
    return (
      <Text size="sm" c="dimmed">
        {q.data.problem ? t("The company's days off can't be read: {problem}", { problem: q.data.problem }) + " " : t("The company has no days off set yet.") + " "}
        {owner ? <AnchorLink to="/settings" search={{ tab: "daysoff" }}>{t("Set them in Settings")}</AnchorLink> : t("An owner can set them in Settings.")}
      </Text>
    );
  }
  const next = coming[0];
  return (
    <Stack gap={4}>
      <Switch label={t("Use the company's days off")} checked={!r.ignoreCompanyDaysOff} onChange={(e) => set({ ignoreCompanyDaysOff: !e.currentTarget.checked })} />
      <Text size="xs" c="dimmed" pl={54}>
        {coming.length === 0 ? t("None from today on.") : coming.length === 1 ? t("1 coming, on {date}.", { date: offDates(next!) })
          : t("{n} coming; the next is {date}.", { n: coming.length, date: offDates(next!) + (next!.name ? ` (${next!.name})` : "") })}
        {owner && <>{" "}<AnchorLink to="/settings" search={{ tab: "daysoff" }}>{t("See them in Settings")}</AnchorLink></>}
      </Text>
    </Stack>
  );
}

// FirstSection is what goes first and how much fits in a day.
function FirstSection({ r, set, all }: Props) {
  const order = byOrder(r.by, r.ascending);
  return (
    <Section icon={IconSortDescending} title={t("What goes first")} says={r.perDay === 1 ? t("{order}, 1 row a day each", { order }) : t("{order}, up to {n} rows a day each", { order, n: r.perDay })}>
      <Two>
        <Col label={t("Put first")} hint={t("When there are more rows than time, the rest wait.")} placeholder={t("In list order")} value={r.by} data={all} onChange={(by) => set({ by })} />
        <Order value={r.ascending} disabled={!r.by} onChange={(ascending) => set({ ascending })} />
        <NumberInput {...below} label={t("Rows a day each")} description={t("The most one person does in a day.")} min={1} max={200} value={r.perDay} onChange={(v) => set({ perDay: num(v, 8) })} />
        <Col label={t("Always plan")} hint={t("Rows with yes in this column go in before any other.")} placeholder={t("No must-do rows")} value={r.must} data={all} onChange={(must) => set({ must })} />
      </Two>
    </Section>
  );
}

// CapSection is a cap a day on some rows, such as new leads.
function CapSection({ r, set, all }: Props) {
  const need = r.capPerDay > 0 && (!r.capColumn || !r.capValue);
  return (
    <Section icon={IconGauge} title={t("Daily cap")} need={need} says={r.capPerDay === 0 ? t("No cap") : need ? t("Say which rows it counts") : t("At most {n} a day where {column} is {value}", { n: r.capPerDay, column: r.capColumn, value: r.capValue })}>
      <Stack gap="md">
        <NumberInput {...below} label={t("At most")} description={t("Such as 2 new leads a day, so existing customers still get visits. 0 has no cap.")} min={0} max={200} value={r.capPerDay} onChange={(v) => set({ capPerDay: num(v) })} />
        {r.capPerDay > 0 && (
          <Two>
            <Col label={t("Rows where")} value={r.capColumn} data={all} onChange={(capColumn) => set({ capColumn })} required />
            <TextInput {...below} withAsterisk label={t("Is")} description={t("The value they have, such as lead.")} value={r.capValue} onChange={(e) => set({ capValue: e.currentTarget.value })} />
          </Two>
        )}
      </Stack>
    </Section>
  );
}

// DriveSection plans each day as the shortest drive.
function DriveSection({ r, set, all }: Props) {
  const route = (on: boolean) => set(on
    ? { route: true, lat: r.lat || guess(all, "lat", "latitude"), lon: r.lon || guess(all, "lon", "lng", "long", "longitude"), minutesColumn: r.minutesColumn || guess(all, "minutes", "visit_minutes", "duration"), opens: r.opens || guess(all, "opens", "open", "open_time"), closes: r.closes || guess(all, "closes", "close", "close_time") }
    : { route: false });
  const need = r.route && (!r.lat || !r.lon);
  const minutes = r.minutes || 30;
  return (
    <Section icon={IconCar} title={t("Shortest drive")} need={need} says={!r.route ? t("Off") : need ? t("Pick the columns with each row's place") : r.minutesColumn ? t("On, time at each stop from {name}", { name: r.minutesColumn }) : minutes === 1 ? t("On, 1 minute at each stop") : t("On, {n} minutes at each stop", { n: minutes })}>
      <Stack gap="md">
        <Switch label={t("Plan each day as a route")} description={t("The order to go in, when each stop is reached, and the km driven.")} checked={r.route} onChange={(e) => route(e.currentTarget.checked)} />
        {r.route && (
          <Two>
            <Col label={t("Latitude")} value={r.lat} data={all} onChange={(lat) => set({ lat })} required />
            <Col label={t("Longitude")} value={r.lon} data={all} onChange={(lon) => set({ lon })} required />
            <NumberInput {...below} label={t("Minutes at each stop")} description={t("Used when a row doesn't say.")} min={1} max={600} value={minutes} onChange={(v) => set({ minutes: num(v, 30) })} />
            <Col label={t("Minutes from a column")} placeholder={t("The same for every stop")} value={r.minutesColumn} data={all} onChange={(minutesColumn) => set({ minutesColumn })} />
            <Col label={t("Opens at")} hint={t("A column with times such as 09:00.")} placeholder={t("Open all day")} value={r.opens} data={all} onChange={(opens) => set({ opens })} />
            <Col label={t("Closes at")} hint={t("A column with times such as 17:00.")} placeholder={t("Open all day")} value={r.closes} data={all} onChange={(closes) => set({ closes })} />
            <NumberInput {...below} label={t("Average speed, km/h")} description={t("Empty uses 30 km/h, a city's speed.")} min={0} max={150} value={r.speedKmh || ""} onChange={(v) => set({ speedKmh: num(v) })} />
          </Two>
        )}
      </Stack>
    </Section>
  );
}
