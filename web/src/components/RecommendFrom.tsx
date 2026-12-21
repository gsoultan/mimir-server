import { Alert, Checkbox, Group, NumberInput, SegmentedControl, Select, Stack, Switch, Text } from "@mantine/core";
import { IconMapPin } from "@tabler/icons-react";
import { useEffect, type ReactNode } from "react";

import { t } from "../i18n";
import { ListSource, useListColumns, type ExtraList } from "./ListSource";
import { below, guess, Settings, type Result } from "./ResultShape";
import { SayEditor } from "./SayEditor";

// The name the list of who has what goes by.
export const hasListName = "What each one has";

// The columns that usually hold each of these.
const idNames = ["customer_id", "customer", "client_id", "account_id", "outlet_id", "store_id", "id"];
const itemNames = ["product", "product_name", "product_id", "item", "sku", "item_name", "article", "material"];
const amountNames = ["quantity", "qty", "amount", "units", "volume", "total"];
const sameNames = ["customer_category", "category", "segment", "customer_type", "type", "channel", "class", "industry", "kind", "group"];
const latNames = ["latitude", "lat"];
const lonNames = ["longitude", "lon", "lng", "long"];
const kmNames = ["radius_km", "km", "radius", "distance_km"];
const forecastNames = ["forecast", "units_next_month", "qty_next_month", "quantity_next_month", "next_order_qty", "predicted_qty", "prediction"];

const pick = (cols: string[]) => [...new Set(cols)].map((c) => ({ value: c, label: c }));

type Props = {
  r: Result; set: (p: Partial<Result>) => void;
  // listColumns are the list's own columns; all adds every answer's.
  listColumns: string[]; all: string[];
  list: ExtraList; onList: (l: ExtraList) => void;
  canConnect: boolean; self?: string;
  // forPlan sets up what each visit of a plan offers, instead of a
  // recommendation of its own.
  forPlan?: boolean;
};

// fromSimilarFor fills in what a recommendation from similar ones needs,
// from the columns' names, so people only check it.
export function fromSimilarFor(r: Result, listColumns: string[]): Partial<Result> {
  return {
    fromList: hasListName,
    key: r.key || guess(listColumns, ...idNames),
    same: r.same || guess(listColumns, ...sameNames),
    lat: r.lat || guess(listColumns, ...latNames),
    lon: r.lon || guess(listColumns, ...lonNames),
    nearKm: r.nearKm || guess(listColumns, ...kmNames) || "5",
    top: r.top || 10,
  };
}

function Part({ n, title, hint, children }: { n: number; title: string; hint: string; children: ReactNode }) {
  return (
    <Stack gap="sm">
      <div>
        <Text fw={650}>{n}. {title}</Text>
        <Text size="sm" c="dimmed">{hint}</Text>
      </div>
      {children}
    </Stack>
  );
}

// RecommendFrom sets up recommendations: by a number in each row, or,
// with no model at all, from what similar ones have, such as products
// that customers of the same kind within a few km buy.
export function RecommendFrom({ r, set, listColumns, all, list, onList, canConnect, self, forPlan }: Props) {
  const fromSimilar = !!r.fromList;
  const info = useListColumns(fromSimilar ? list : undefined, []);
  const cols = info.columns;
  const kmIsColumn = !!r.nearKm && !Number.isFinite(Number(r.nearKm));
  const km = kmIsColumn ? 0 : Number(r.nearKm) || 0;
  // A picker of the list of who has what's columns that says what it found.
  const hasCol = (label: string, hint: string, key: "fromKey" | "item" | "fromAmount", names: string[], required: boolean) => {
    const found = guess(cols, ...names);
    return (
      <Select {...below} withAsterisk={required} label={label} description={hint} data={pick(cols)} value={r[key] || null} searchable clearable={!required}
        placeholder={found ? t("Found: {name}", { name: found }) : t("Pick a column")} onChange={(x) => set({ [key]: x ?? "" })} />
    );
  };
  // Picked columns of the list of who has what are checked here, since
  // they aren't the rows' own.
  const fill = (cs: string[]) => {
    const p: Partial<Result> = {};
    if (!r.item || !cs.includes(r.item)) p.item = guess(cs, ...itemNames);
    if (!r.fromAmount || !cs.includes(r.fromAmount)) p.fromAmount = guess(cs, ...amountNames);
    if (r.fromKey && !cs.includes(r.fromKey)) p.fromKey = "";
    if (!r.fromKey && r.key && !cs.some((c) => c.toLowerCase() === r.key.toLowerCase())) p.fromKey = guess(cs, ...idNames);
    return p;
  };
  // Once a list's columns are read, the picks are filled in from their
  // names; picks of columns it doesn't have are taken out.
  const colsKey = cols.join("\u0000");
  useEffect(() => {
    if (!fromSimilar || cols.length === 0) return;
    const p = fill(cols);
    if ((Object.keys(p) as (keyof Result)[]).some((k) => p[k] !== r[k])) set(p);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fromSimilar, colsKey]);
  const reorder = !!(r.reorderItem || r.reorderBy);
  const keyInList = !r.key || cols.some((c) => c.toLowerCase() === r.key.toLowerCase());
  return (
    <Stack gap="lg">
      {forPlan ? (
        <Switch checked={fromSimilar} label={t("Offer products at each visit")}
          description={t("Each visit lists what to reorder, from a forecast, and what to try, from what similar customers nearby buy. Leads get what to try.")}
          onChange={(e) => set(e.currentTarget.checked ? { ...fromSimilarFor(r, listColumns), top: 3 } : { fromList: "", reorderItem: "", reorderBy: "", reorderTop: 0 })} />
      ) : <Stack gap={4}>
        <Text size="sm" fw={500}>{t("Recommend by")}</Text>
        <SegmentedControl className="self-start" value={fromSimilar ? "similar" : "number"}
          onChange={(v) => set(v === "similar" ? fromSimilarFor(r, listColumns) : { fromList: "" })}
          data={[{ value: "similar", label: t("What similar ones have") }, { value: "number", label: t("A number in each row") }]} />
        <Text size="xs" c="dimmed">{fromSimilar
          ? t("No model needed: for each row, it counts what others like it have and it doesn't yet, such as the products that customers of the same kind nearby buy.")
          : t("Each row is one id and one item, with a number that says how good the item is, such as a model's answer.")}</Text>
      </Stack>}

      {!fromSimilar && !forPlan && (
        <Settings>
          <Select {...below} label={t("What to recommend")} description={t("The column with each item: a product, a course…")} placeholder={t("Pick a column")} data={pick(all)} value={r.item || null} onChange={(v) => set({ item: v ?? "" })} searchable required />
          <Select {...below} label={t("Best by")} description={t("The number that says which items are best: higher is better.")} placeholder={t("Pick a number")} data={pick(all)} value={r.by || null} onChange={(v) => set({ by: v ?? "" })} searchable required />
          <NumberInput {...below} label={t("How many for each")} description={t("Items to recommend for each id.")} min={1} max={100} value={r.top || 3} onChange={(v) => set({ top: typeof v === "number" ? v : 3 })} />
        </Settings>
      )}

      {fromSimilar && <>
        <Part n={1} title={t("Who to recommend for")} hint={t("Your list from step 1, one row for each customer, with where they are and what kind they are. To get them for one customer, look them up by id once it has run.")}>
          <Settings>
            <Select {...below} withAsterisk label={t("Each row's id")} description={t("Such as customer_id. It must be the same id as in the list below.")} data={pick(listColumns)} value={r.key || null} searchable
              placeholder={t("Pick a column")} onChange={(x) => set({ key: x ?? "" })} />
            <Select {...below} label={t("Similar when they share")} description={t("Optional: only others with the same value count, such as the same customer_category. Empty compares with everyone.")} data={pick(all)} value={r.same || null} searchable clearable
              placeholder={t("Everyone")} onChange={(x) => set({ same: x ?? "" })} />
          </Settings>
        </Part>

        <Part n={2} title={t("What each one has")} hint={t("A list of who bought what, such as order lines: one row each time, with who, the product, and how many. Read again on every run.")}>
          <ListSource value={list} onChange={onList} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={self}
            hint={t("Columns like customer_id, product and quantity.")} />
          {cols.length > 0 && (
            <Settings>
              {hasCol(t("What to recommend"), t("Such as product."), "item", itemNames, true)}
              {hasCol(t("How many"), t("Optional: such as quantity. Shows how much the others usually take an order. A negative one is a return: when all of it went back, they don't count as having it."), "fromAmount", amountNames, false)}
              {!keyInList && hasCol(t("Whose each row is"), t("This list has no {name} column. Pick the one with the same ids.", { name: r.key }), "fromKey", idNames, true)}
            </Settings>
          )}
        </Part>

        <Part n={3} title={t("How near")} hint={t("Only others within this distance of each row count, measured in a straight line on the map. With nobody that close, it compares with everyone similar and says so.")}>
          <Settings>
            <NumberInput {...below} label={t("Within")} rightSection={<Text size="sm" c="dimmed" pr="sm">km</Text>} rightSectionWidth={40} min={0} max={20000} decimalScale={2}
              description={kmIsColumn ? t("Each row's own distance, from {name}.", { name: r.nearKm }) : t("Such as 5 for a city district or 50 for a region. 0 looks at any distance.")}
              disabled={kmIsColumn} value={km || ""} placeholder={kmIsColumn ? r.nearKm : t("Any distance")}
              onChange={(v) => set({ nearKm: typeof v === "number" && v > 0 ? String(v) : "" })} />
            <Select {...below} label={t("Or each row's own distance")} description={t("Optional: a column of km, such as radius_km, so each customer can have their own.")} data={pick(all)} value={kmIsColumn ? r.nearKm : null} searchable clearable
              placeholder={t("The same for everyone")} onChange={(x) => set({ nearKm: x ?? "5" })} />
            {r.nearKm && <>
              <Select {...below} withAsterisk label={t("Latitude")} description={t("In degrees, as maps show them, such as -6.2088. Decimal commas work too.")} data={pick(all)} value={r.lat || null} searchable
                placeholder={guess(all, ...latNames) ? t("Found: {name}", { name: guess(all, ...latNames) }) : t("Pick a column")} onChange={(x) => set({ lat: x ?? "" })} />
              <Select {...below} withAsterisk label={t("Longitude")} description={t("Such as 106.8456. If the two look swapped, the run says so.")} data={pick(all)} value={r.lon || null} searchable
                placeholder={guess(all, ...lonNames) ? t("Found: {name}", { name: guess(all, ...lonNames) }) : t("Pick a column")} onChange={(x) => set({ lon: x ?? "" })} />
            </>}
          </Settings>
          {r.nearKm && cols.length > 0 && !cols.some((c) => [r.lat, r.lon].includes(c)) && (
            <Alert variant="light" color="gray" icon={<IconMapPin size={18} />}>
              {t("Places come from your list in step 1, so keep every customer in it. The preview only compares with its first 20 rows; the run compares with all of them. Customers who are only in the list of who has what are compared too when it has the same latitude and longitude columns.")}
            </Alert>
          )}
        </Part>

        <Part n={4} title={t("How many to recommend")} hint={t("The best first: what the most similar ones have, then what they take most of.")}>
          <Group align="flex-start" gap="lg">
            <NumberInput label={t("For each row")} min={1} max={100} w={160} value={r.top || 10} onChange={(v) => set({ top: typeof v === "number" ? v : 10 })} />
            <NumberInput label={t("Only when at least")} description={t("Of the similar ones, such as 80% for 8 of 10. Empty keeps all.")} min={0} max={100} suffix="%" w={220}
              value={r.minShare || ""} placeholder={t("Any share")} onChange={(v) => set({ minShare: typeof v === "number" ? Math.min(100, Math.max(0, Math.round(v))) : 0 })} />
            <Checkbox mt={30} checked={r.keepOwned} onChange={(e) => set({ keepOwned: e.currentTarget.checked })}
              label={t("Also recommend what they already have")} description={t("Off: only what is new to them.")} />
          </Group>
        </Part>

        <Part n={5} title={t("Reorder too")} hint={t("Optional. Put what each one already takes first, ranked by a forecast, such as a model's answer in step 2. Each row is then one product a customer takes; the first row of a customer gives its place and kind.")}>
          <Switch checked={reorder} label={t("Also show what to reorder")} description={t("A lead, with no products yet, gets only what similar ones have.")}
            onChange={(e) => set(e.currentTarget.checked
              ? { reorderItem: guess(all, ...itemNames) || r.item, reorderBy: guess(all, ...forecastNames), reorderTop: 5 }
              : { reorderItem: "", reorderBy: "", reorderTop: 0 })} />
          {reorder && (
            <Settings>
              <Select {...below} withAsterisk label={t("Product in each row")} description={t("What the customer already takes, such as product.")} data={pick(all)} value={r.reorderItem || null} searchable
                placeholder={t("Pick a column")} onChange={(x) => set({ reorderItem: x ?? "" })} />
              <Select {...below} withAsterisk label={t("Rank them by")} description={t("Such as the forecast of how much they'll order. More than 0 counts; the most first.")} data={pick(all)} value={r.reorderBy || null} searchable
                placeholder={t("Pick a column")} onChange={(x) => set({ reorderBy: x ?? "" })} />
              <NumberInput {...below} label={t("How many to reorder")} description={t("For each customer.")} min={1} max={100} value={r.reorderTop || 5} onChange={(v) => set({ reorderTop: typeof v === "number" ? v : 5 })} />
            </Settings>
          )}
        </Part>

        {!forPlan && <Part n={6} title={t("How each pick reads")} hint={t("Optional. Say it your way, in any language, and say it differently when more of them have it. With no lines, cards use the usual wording.")}>
          <SayEditor lines={r.say} onChange={(say) => set({ say })} withUsual={!!r.fromAmount} km={r.nearKm ? (Number.isNaN(Number(r.nearKm)) ? "5" : r.nearKm) : ""} />
        </Part>}
      </>}
    </Stack>
  );
}
