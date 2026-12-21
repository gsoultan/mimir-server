import { Card, Chip, Group, NumberInput, SegmentedControl, Select, Stack, Switch, Text, TextInput } from "@mantine/core";
import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";

import { companyDaysOff, whoAmI } from "../api/queries";

import { t } from "../i18n";
import { weekdays } from "../lib/visits";
import { localToday, offDates } from "./DaysOff";
import { AnchorLink } from "./links";
import { ListSource, useListColumns, type ExtraList } from "./ListSource";
import { below, guess, Order, People, Settings, type Result } from "./ResultShape";

// The names a plan's extra lists go by.
export const peopleListName = "People";
export const daysOffListName = "Days off";

// The columns of a list of days off typed in the builder.
export const daysOffHeader = ["person", "date", "end"];

type PlanProps = {
  r: Result; set: (p: Partial<Result>) => void;
  // all are the row's columns: the list's, every answer's and the steps'.
  all: string[];
  list: ExtraList; onList: (l: ExtraList) => void;
  canConnect: boolean; self?: string;
};

// The columns that usually say whose a row is, and their person's name.
export const ownerColumns = ["salesperson_id", "salesperson", "sales_id", "sales", "owner_id", "owner", "assigned_to", "person_id", "employee_id", "agent_id", "rep_id"];
export const ownerNameColumns = ["salesperson_name", "sales_name", "owner_name", "person_name", "employee_name", "agent_name", "rep_name"];

const pick = (cols: string[]) => [...new Set(cols)].map((c) => ({ value: c, label: c }));

function Section({ title, hint, children }: { title: string; hint: string; children: ReactNode }) {
  return (
    <Stack gap="sm">
      <div>
        <Text fw={650}>{title}</Text>
        <Text size="sm" c="dimmed">{hint}</Text>
      </div>
      {children}
    </Stack>
  );
}

// PlanPeople is step 5: who does the work, typed here or read from a
// list, and which rows each takes.
export function PlanPeople({ r, set, all, list, onList, canConnect, self }: PlanProps) {
  const fromRows = r.peopleFromRows;
  const fromList = !fromRows && !!r.peopleList;
  const mode = fromRows ? "rows" : fromList ? "list" : "typed";
  // Changing where the people come from starts their columns over: a
  // column of a list of people isn't one of the rows'.
  const setMode = (v: string) => set({
    peopleFromRows: v === "rows", peopleList: v === "list" ? list.name : "",
    peopleName: "", peopleMatch: "", peopleLat: "", peopleLon: "", peopleStart: "", peopleEnd: "", peopleLimit: "",
    ...(v === "rows" && !r.matchColumn ? { matchColumn: guess(all, ...ownerColumns) } : {}),
    ...(v === "rows" ? { peopleName: guess(all, ...ownerNameColumns) } : {}),
  });
  // A picker of the rows' own columns, for people taken from the rows.
  const rowCol = (label: string, hint: string, key: keyof Result) => (
    <Select {...below} label={label} description={hint} data={pick(all)} value={(r[key] as string) || null} searchable clearable
      placeholder={t("Not in the list")} onChange={(x) => set({ [key]: x ?? "" } as Partial<Result>)} />
  );
  const info = useListColumns(fromList ? list : undefined, []);
  const cols = info.columns;
  // A column picker that says which column was found for it.
  const col = (label: string, hint: string, key: keyof Result, names: string[], required?: boolean) => {
    const found = guess(cols, ...names);
    const v = r[key] as string;
    return (
      <Select {...below} label={label} description={hint} data={pick(cols)} value={v || null} searchable clearable={!required}
        placeholder={found ? t("Found: {name}", { name: found }) : t("Not in the list")}
        onChange={(x) => set({ [key]: x ?? "" } as Partial<Result>)} />
    );
  };
  return (
    <Stack gap="lg">
      <Section title={t("Who does the work")} hint={t("The people the rows go to. Type a few, or read them from a list that stays up to date.")}>
        <SegmentedControl value={mode} onChange={setMode}
          data={[{ value: "rows", label: t("From your list") }, { value: "typed", label: t("Type them") }, { value: "list", label: t("From another list") }]} className="self-start" />
        {fromRows && <>
          <Text size="sm" c="dimmed">{t("Each different value in the column you pick becomes one person, who only takes the rows with their value. Nothing else to upload.")}</Text>
          <Settings>
            <Select {...below} withAsterisk label={t("Whose each row is")} description={t("Such as salesperson_id.")} data={pick(all)} value={r.matchColumn || null} searchable
              placeholder={t("Pick a column")} onChange={(x) => set({ matchColumn: x ?? "" })} />
            {rowCol(t("Their name"), t("Optional: a column with each person's name. Empty shows the value itself."), "peopleName")}
            {r.route && <>
              {rowCol(t("Starts at latitude"), t("Optional: where their day starts. Empty starts each day in the middle of their own rows."), "peopleLat")}
              {rowCol(t("Longitude"), t("Optional: where their day starts."), "peopleLon")}
              {rowCol(t("Works from"), t("Optional: when their day starts, such as 08:00."), "peopleStart")}
              {rowCol(t("Works until"), t("Optional: when their day ends, such as 17:00."), "peopleEnd")}
            </>}
          </Settings>
        </>}
        {mode === "typed" && <People value={r.people} matching={!!r.matchColumn} places={r.route} onChange={(people) => set({ people })} />}
        {fromList && <>
          <ListSource value={list} onChange={onList} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={self}
            hint={t("One person a row: their name, and what they take, such as their area.")} />
          {cols.length > 0 && (
            <Settings>
              {col(t("Name"), t("Each person's name."), "peopleName", ["name", "salesperson", "person", "employee"], true)}
              {col(t("Takes rows with"), t("Optional: the value each person takes, such as their area."), "peopleMatch", ["area", "region", "territory", "zone"])}
              {col(t("At most"), t("Optional: the most rows each person takes in the whole plan."), "peopleLimit", ["limit", "most", "max", "max_visits"])}
              {r.route && <>
                {col(t("Starts at latitude"), t("Where each person's day starts."), "peopleLat", ["lat", "latitude"])}
                {col(t("Longitude"), t("Where each person's day starts."), "peopleLon", ["lon", "lng", "long", "longitude"])}
                {col(t("Works from"), t("Optional: when their day starts, such as 08:00."), "peopleStart", ["start", "starts", "start_time", "from"])}
                {col(t("Works until"), t("Optional: when their day ends, such as 17:00."), "peopleEnd", ["end", "ends", "end_time", "finish", "until"])}
              </>}
            </Settings>
          )}
        </>}
      </Section>
      {!fromRows && <Section title={t("Which rows each person takes")} hint={t("Optional. Pick the column that says whose a row is, such as its region; each person then only takes rows with their value.")}>
        <Settings>
          <Select {...below} label={t("Match people by")} description={t("Empty: anyone takes any row.")} placeholder={t("Anyone takes any row")} clearable data={pick(all)}
            value={r.matchColumn || null} onChange={(v) => set({ matchColumn: v ?? "" })} searchable />
          <div />
        </Settings>
      </Section>}
    </Stack>
  );
}

// PlanDays is step 6: which days, and who is off on which.
export function PlanDays({ r, set, list, onList, canConnect, self }: PlanProps) {
  const off = !!r.daysOffList;
  const info = useListColumns(off ? list : undefined, daysOffHeader);
  const cols = info.columns;
  const typed = list.source === "typed";
  const col = (label: string, hint: string, key: keyof Result, names: string[]) => {
    const found = guess(cols, ...names);
    return (
      <Select {...below} label={label} description={hint} data={pick(cols)} value={(r[key] as string) || null} searchable clearable
        placeholder={found ? t("Found: {name}", { name: found }) : t("Not in the list")} onChange={(x) => set({ [key]: x ?? "" } as Partial<Result>)} />
    );
  };
  return (
    <Stack gap="lg">
      <Section title={t("Which days")} hint={t("The plan covers this many working days from the first one.")}>
        <Settings>
          <TextInput {...below} type="date" label={t("Start on")} description={t("Empty starts tomorrow, so a daily run always plans ahead.")} value={r.start} onChange={(e) => set({ start: e.currentTarget.value })} />
          <NumberInput {...below} label={t("Days")} description={t("Working days to plan.")} min={1} max={60} value={r.days} onChange={(v) => set({ days: typeof v === "number" ? v : 5 })} />
          <Stack gap={4} className="sm:col-span-2">
            <Text size="sm" fw={500}>{t("Working days")}</Text>
            <Chip.Group multiple value={r.weekdays.map(String)} onChange={(v) => set({ weekdays: v.map(Number).sort() })}>
              <Group gap={6}>{weekdays.map((d, i) => <Chip key={i} value={String(i)} size="sm">{d}</Chip>)}</Group>
            </Chip.Group>
            <Text size="xs" c="dimmed">{t("Days not picked are skipped, such as weekends.")}</Text>
          </Stack>
        </Settings>
      </Section>
      <Section title={t("Days off")} hint={t("Leave, training or public holidays. Nobody is planned on their day off, and their rows go to someone else or wait.")}>
        <CompanyDays r={r} set={set} />
        <Switch label={t("Some people have days off")} checked={off} onChange={(e) => set({ daysOffList: e.currentTarget.checked ? list.name : "" })} />
        {off && <>
          <ListSource value={list} onChange={onList} typedHeader={daysOffHeader} typedLabels={[t("Person (empty: everyone)"), t("From"), t("To (optional)")]}
            canConnect={canConnect} exclude={self} hint={t("One day off a row: the person, the date, and the last date for a longer leave.")} />
          {!typed && cols.length > 0 && (
            <Settings>
              {col(t("Person"), t("Whose day off. Empty rows are everyone's, such as a holiday."), "daysOffPerson", ["person", "name", "salesperson", "employee", "who"])}
              {col(t("From"), t("The day off, or its first day."), "daysOffDate", ["date", "day_off", "start_date", "from", "leave_date"])}
              {col(t("To"), t("Optional: the last day of a longer leave."), "daysOffEnd", ["end", "end_date", "to", "until", "last_day"])}
            </Settings>
          )}
        </>}
      </Section>
    </Stack>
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

// PlanOrder is step 7: what goes first, how much a day, and whether to
// plan the shortest drive.
export function PlanOrder({ r, set, all, people }: Omit<PlanProps, "list" | "onList" | "canConnect" | "self"> & { people?: ExtraList }) {
  // People from another list start where its columns say: asked here too,
  // under the switch that needs them, as well as in step 5.
  const fromList = !!r.peopleList && !r.peopleFromRows && !!people;
  const info = useListColumns(fromList && r.route ? people : undefined, []);
  const startCol = (label: string, hint: string, key: keyof Result, names: string[]) => {
    const found = guess(info.columns, ...names);
    return (
      <Select {...below} label={label} description={hint} data={pick(info.columns)} value={(r[key] as string) || null} searchable clearable
        placeholder={found ? t("Found: {name}", { name: found }) : t("Not in the list")} onChange={(x) => set({ [key]: x ?? "" } as Partial<Result>)} />
    );
  };
  const route = (on: boolean) => set(on
    ? { route: true, lat: r.lat || guess(all, "lat", "latitude"), lon: r.lon || guess(all, "lon", "lng", "long", "longitude"), minutesColumn: r.minutesColumn || guess(all, "minutes", "visit_minutes", "duration"), opens: r.opens || guess(all, "opens", "open", "open_time"), closes: r.closes || guess(all, "closes", "close", "close_time") }
    : { route: false });
  return (
    <Stack gap="lg">
      <Section title={t("What goes first")} hint={t("When there are more rows than time, the ones that come first are planned and the rest wait.")}>
        <Settings>
          <Select {...below} label={t("Put first")} description={t("Rows with the most of this are planned first, such as a priority or a score.")} placeholder={t("In list order")} clearable data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable />
          <Order value={r.ascending} disabled={!r.by} onChange={(ascending) => set({ ascending })} />
          <Select {...below} label={t("Always plan")} description={t("Optional: rows with yes in this column go in before any other.")} placeholder={t("No must-do rows")} clearable data={pick(all)} value={r.must || null} onChange={(v) => set({ must: v ?? "" })} searchable />
          <NumberInput {...below} label={t("Rows a day each")} description={t("The most one person does in a day.")} min={1} max={200} value={r.perDay} onChange={(v) => set({ perDay: typeof v === "number" ? v : 8 })} />
        </Settings>
      </Section>
      <Section title={t("A cap a day")} hint={t("Optional. For example at most 2 new leads a day, so existing customers still get visits.")}>
        <div className="grid items-start gap-3 sm:grid-cols-3">
          <NumberInput {...below} label={t("At most")} description={t("0 has no cap.")} min={0} max={200} value={r.capPerDay} onChange={(v) => set({ capPerDay: typeof v === "number" ? v : 0 })} />
          <Select {...below} label={t("Rows where")} description={t("The column to look at.")} placeholder={t("Pick a column")} clearable disabled={!r.capPerDay} data={pick(all)} value={r.capColumn || null} onChange={(v) => set({ capColumn: v ?? "" })} searchable />
          <TextInput {...below} label={t("Is")} description={t("The value they have, such as lead.")} disabled={!r.capPerDay} value={r.capValue} onChange={(e) => set({ capValue: e.currentTarget.value })} />
        </div>
      </Section>
      <Section title={t("The shortest drive")} hint={t("With each row's place, every day becomes a route: the order to go in, when each stop is reached, and the km driven.")}>
        <Switch label={t("Plan each day as a route")} checked={r.route} onChange={(e) => route(e.currentTarget.checked)} />
        {r.route && (
          <Settings>
            <Select {...below} label={t("Latitude")} description={t("Each row's latitude, such as -6.2.")} data={pick(all)} value={r.lat || null} onChange={(v) => set({ lat: v ?? "" })} searchable required />
            <Select {...below} label={t("Longitude")} description={t("Each row's longitude, such as 106.8.")} data={pick(all)} value={r.lon || null} onChange={(v) => set({ lon: v ?? "" })} searchable required />
            <NumberInput {...below} label={t("Minutes at each stop")} description={t("Used when a row doesn't say.")} min={1} max={600} value={r.minutes || 30} onChange={(v) => set({ minutes: typeof v === "number" ? v : 30 })} />
            <Select {...below} label={t("Minutes from a column")} description={t("Optional: how long each row takes.")} placeholder={t("The same for every stop")} clearable data={pick(all)} value={r.minutesColumn || null} onChange={(v) => set({ minutesColumn: v ?? "" })} searchable />
            <Select {...below} label={t("Opens at")} description={t("Optional: a column with times such as 09:00.")} placeholder={t("Open all day")} clearable data={pick(all)} value={r.opens || null} onChange={(v) => set({ opens: v ?? "" })} searchable />
            <Select {...below} label={t("Closes at")} description={t("Optional: a column with times such as 17:00.")} placeholder={t("Open all day")} clearable data={pick(all)} value={r.closes || null} onChange={(v) => set({ closes: v ?? "" })} searchable />
            <NumberInput {...below} label={t("Average speed, km/h")} description={t("Empty uses 30 km/h, a city's speed.")} min={0} max={150} value={r.speedKmh || ""} onChange={(v) => set({ speedKmh: typeof v === "number" ? v : 0 })} />
            <div />
          </Settings>
        )}
        {r.route && fromList && info.columns.length > 0 && (
          <Card withBorder radius="md" padding="md">
            <Text fw={650}>{t("Where each person starts the day")}</Text>
            <Text size="sm" c="dimmed" mb="sm">{t("From your list of people. Empty starts each person's day in the middle of their own rows.")}</Text>
            <Settings>
              {startCol(t("Starts at latitude"), t("Where each person's day starts."), "peopleLat", ["lat", "latitude", "start_lat", "start_latitude"])}
              {startCol(t("Longitude"), t("Where each person's day starts."), "peopleLon", ["lon", "lng", "long", "longitude", "start_lon", "start_longitude"])}
              {startCol(t("Works from"), t("Optional: when their day starts, such as 08:00."), "peopleStart", ["start", "starts", "start_time", "from"])}
              {startCol(t("Works until"), t("Optional: when their day ends, such as 17:00."), "peopleEnd", ["end", "ends", "end_time", "finish", "until"])}
            </Settings>
          </Card>
        )}
      </Section>
    </Stack>
  );
}
