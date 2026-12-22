import { Checkbox, NumberInput, Stack, Switch, Text } from "@mantine/core";
import { IconGift, IconListNumbers, IconMapPin, IconMessage2, IconRepeat, IconShoppingBag, IconStars, IconUser } from "@tabler/icons-react";
import { useEffect } from "react";

import { locale, t } from "../i18n";
import { nameColumn, nameFor } from "../lib/rowlook";
import { ListPart, listReady, listSays, useListColumns, useListTitle, type ExtraList } from "./ListSource";
import { below, guess, idNames, itemNames, type Result } from "./ResultShape";
import { SayEditor } from "./SayEditor";
import { Col, IdFields, idSays, num } from "./solution/fields";
import { Section, Two } from "./solution/Section";

// The name the list of who has what goes by.
export const hasListName = "What each one has";

// The columns that usually hold each of these.
const amountNames = ["quantity", "qty", "amount", "units", "volume", "total"];
const sameNames = ["customer_category", "category", "segment", "customer_type", "type", "channel", "class", "industry", "kind", "group"];
const latNames = ["latitude", "lat"];
const lonNames = ["longitude", "lon", "lng", "long"];
const kmNames = ["radius_km", "km", "radius", "distance_km"];
const forecastNames = ["forecast", "units_next_month", "qty_next_month", "quantity_next_month", "next_order_qty", "predicted_qty", "prediction"];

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
  const key = r.key || guess(listColumns, ...idNames);
  return {
    fromList: hasListName, key, keyName: r.key ? r.keyName : nameFor(key, listColumns),
    same: r.same || guess(listColumns, ...sameNames),
    lat: r.lat || guess(listColumns, ...latNames),
    lon: r.lon || guess(listColumns, ...lonNames),
    nearKm: r.nearKm || guess(listColumns, ...kmNames) || "5",
    top: r.top || 10,
  };
}

const isKm = (v: string) => Number.isFinite(Number(v));

// RecommendSections are the settings of recommendations: by a number in
// each row, or, with no model at all, from what similar ones have, such
// as products that customers of the same kind within a few km buy.
export function RecommendSections({ r, set, listColumns, all, list, onList, canConnect, self, forPlan }: Props) {
  const fromSimilar = !!r.fromList;
  const info = useListColumns(fromSimilar ? list : undefined, []);
  const title = useListTitle(list);
  const cols = info.columns;
  const has = (cs: string[], c: string) => cs.some((x) => x.toLowerCase() === c.toLowerCase());
  // Once the list of who has what is read, the picks of its columns are
  // filled in from their names, and picks of columns it doesn't have are
  // taken out.
  const colsKey = cols.join("\u0000");
  useEffect(() => {
    if (!fromSimilar || cols.length === 0) return;
    const p: Partial<Result> = {};
    if (!r.item || !has(cols, r.item)) {
      p.item = guess(cols, "product_id", "item_id", "sku", ...itemNames);
      p.itemName = nameColumn(p.item, cols) || nameColumn(p.item, all);
    } else if (r.itemName && !has(cols, r.itemName) && !has(all, r.itemName)) p.itemName = nameColumn(r.item, cols);
    if (!r.fromAmount || !has(cols, r.fromAmount)) p.fromAmount = guess(cols, ...amountNames);
    if (r.fromKey && !has(cols, r.fromKey)) p.fromKey = "";
    if (!r.fromKey && r.key && !has(cols, r.key)) p.fromKey = guess(cols, ...idNames);
    if ((Object.keys(p) as (keyof Result)[]).some((k) => p[k] !== r[k])) set(p);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fromSimilar, colsKey]);
  const onSwitch = forPlan && (
    <Section icon={IconGift} title={t("Offer products")} says={fromSimilar ? t("On, at each visit") : t("Off")}>
      <Switch checked={fromSimilar} label={t("Offer products at each visit")}
        description={t("Each visit lists what to reorder, from a forecast, and what to try, from what similar customers nearby buy. Leads get what to try.")}
        onChange={(e) => set(e.currentTarget.checked ? { ...fromSimilarFor(r, listColumns), top: 3 } : { fromList: "", item: "", itemName: "", reorderItem: "", reorderBy: "", reorderTop: 0 })} />
    </Section>
  );
  if (!fromSimilar) {
    if (forPlan) return onSwitch;
    return (
      <>
        <Section id="names" icon={IconUser} title={t("Who it's for")} need={!r.key} says={r.key ? idSays(r) : t("Pick the column with each row's id")}>
          <Two><IdFields r={r} set={set} columns={listColumns} required /></Two>
        </Section>
        <Section id="item-names" icon={IconShoppingBag} title={t("What to recommend")} need={!r.item} says={!r.item ? t("Pick the column with each item") : r.itemName ? t("{id}, shown as {name}", { id: r.item, name: r.itemName }) : r.item}>
          <Two>
            <Col label={t("What to recommend")} hint={t("The column with each item: a product, a course…")} value={r.item} data={all} onChange={(item) => set({ item, itemName: nameColumn(item, all) })} required />
            <Col label={t("Show as")} hint={t("The column with its name.")} placeholder={t("The id itself")} value={r.itemName} data={all.filter((c) => c !== r.item)} onChange={(itemName) => set({ itemName })} />
          </Two>
        </Section>
        <Section icon={IconStars} title={t("Best by")} need={!r.by} start says={r.by ? t("{name}, up to {n} for each", { name: r.by, n: r.top || 3 }) : t("Pick the number that says which items are best")}>
          <Two>
            <Col label={t("Best by")} hint={t("Higher is better.")} placeholder={t("Pick a number")} value={r.by} data={all} onChange={(by) => set({ by })} required />
            <NumberInput {...below} label={t("How many for each")} min={1} max={100} value={r.top || 3} onChange={(v) => set({ top: num(v, 3) })} />
          </Two>
        </Section>
      </>
    );
  }
  const kmIsColumn = !!r.nearKm && !isKm(r.nearKm);
  const km = kmIsColumn ? 0 : Number(r.nearKm) || 0;
  const keyInList = !r.key || has(cols, r.key);
  const reorder = !!(r.reorderItem || r.reorderBy);
  const listOk = listReady(list, []);
  const place = r.lat && r.lon ? t("by {lat} and {lon}", { lat: r.lat, lon: r.lon }) : "";
  const top = r.top || 10;
  return (
    <>
      {onSwitch}
      <Section id="names" icon={IconUser} title={forPlan ? t("Who is compared") : t("Who it's for")} need={!r.key}
        says={!r.key ? t("Pick the column with each row's id") : r.same ? t("{id}, compared with others of the same {column}", { id: r.keyName || r.key, column: r.same }) : t("{id}, compared with everyone", { id: r.keyName || r.key })}>
        <Two>
          <IdFields r={r} set={set} columns={listColumns} required />
          <div className="full">
            <Col label={t("Similar when they share")} hint={t("Such as customer_category. Empty compares with everyone.")} placeholder={t("Everyone")} value={r.same} data={all} onChange={(same) => set({ same })} />
          </div>
        </Two>
      </Section>
      <Section id="item-names" icon={IconShoppingBag} title={t("What each one has")} need={!listOk || !r.item || (cols.length > 0 && !keyInList && !r.fromKey)}
        says={listOk ? listSays(title, info) : t("Pick a list of who bought what, such as order lines")}>
        <Stack gap="md">
          <ListPart info={info} value={list} onChange={onList} typedHeader={[]} typedLabels={[]} canConnect={canConnect} exclude={self} hint={t("Columns like customer_id, product and quantity.")} />
          {cols.length > 0 && (
            <Two>
              <Col label={t("What to recommend")} hint={t("Such as product.")} value={r.item} data={cols} onChange={(item) => set({ item, itemName: nameColumn(item, cols) || nameColumn(item, all) })} required names={itemNames} />
              <Col label={t("Show as")} hint={t("The column with its name.")} placeholder={t("The id itself")} value={r.itemName} data={[...cols, ...(r.itemName ? [r.itemName] : [])].filter((c) => c !== r.item)} onChange={(itemName) => set({ itemName })} />
              {!keyInList && <Col label={t("Whose each row is")} hint={t("This list has no {name} column. Pick the one with the same ids.", { name: r.key })} value={r.fromKey} data={cols} onChange={(fromKey) => set({ fromKey })} required names={idNames} />}
              <Col label={t("Amount")} hint={t("Optional. Shows what others usually take an order. A negative one counts as a return.")} placeholder={t("No amount")} value={r.fromAmount} data={cols} onChange={(fromAmount) => set({ fromAmount })} />
            </Two>
          )}
        </Stack>
      </Section>
      <Section icon={IconMapPin} title={t("How near")} need={!!r.nearKm && (!r.lat || !r.lon)}
        says={!r.nearKm ? t("At any distance") : [kmIsColumn ? t("Each row's own distance, from {name}", { name: r.nearKm }) : t("Within {km} km", { km: km.toLocaleString(locale) }), place].filter(Boolean).join(", ")}>
        <Two>
          <NumberInput {...below} label={t("Within")} suffix=" km" min={0} max={20000} decimalScale={2} disabled={kmIsColumn} value={km || ""} placeholder={kmIsColumn ? r.nearKm : t("Any distance")}
            description={t("In a straight line. Empty looks at any distance.")} onChange={(v) => set({ nearKm: num(v) > 0 ? String(v) : "" })} />
          <Col label={t("Or each row's own distance")} hint={t("A column of km, such as radius_km.")} placeholder={t("The same for everyone")} value={kmIsColumn ? r.nearKm : ""} data={all} onChange={(v) => set({ nearKm: v || "5" })} />
          {r.nearKm && <>
            <Col label={t("Latitude")} value={r.lat} data={all} onChange={(lat) => set({ lat })} required names={latNames} />
            <Col label={t("Longitude")} value={r.lon} data={all} onChange={(lon) => set({ lon })} required names={lonNames} />
            <Text size="xs" c="dimmed" className="full">{t("With nobody that near, it compares with everyone similar and says so. The preview compares with the first 20 rows only; the run compares with all of them.")}</Text>
          </>}
        </Two>
      </Section>
      <Section icon={IconListNumbers} title={t("How many")}
        says={[r.keepOwned ? t("Up to {n}, also what they already have", { n: top }) : t("Up to {n}, only what is new to them", { n: top }), r.minShare ? t("when at least {n}% have it", { n: r.minShare }) : ""].filter(Boolean).join(", ")}>
        <Two>
          <NumberInput {...below} label={t("For each row")} min={1} max={100} value={top} onChange={(v) => set({ top: num(v, 10) })} />
          <NumberInput {...below} label={t("Only when at least")} description={t("Of the similar ones, such as 80% for 8 of 10.")} min={0} max={100} suffix="%" value={r.minShare || ""} placeholder={t("Any share")}
            onChange={(v) => set({ minShare: Math.min(100, Math.max(0, Math.round(num(v)))) })} />
          <Checkbox className="full" checked={r.keepOwned} onChange={(e) => set({ keepOwned: e.currentTarget.checked })} label={t("Also recommend what they already have")} />
        </Two>
      </Section>
      <Section icon={IconRepeat} title={t("Reorder first")} need={reorder && (!r.reorderItem || !r.reorderBy)}
        says={!reorder ? t("Off") : r.reorderBy ? t("Top {n}, by {name}", { n: r.reorderTop || 5, name: r.reorderBy }) : t("Pick what to rank them by")}>
        <Stack gap="md">
          <Switch checked={reorder} label={t("Also show what to reorder")} description={t("What each one already takes comes first, ranked by a forecast. Each row of your list is then one product a customer takes.")}
            onChange={(e) => set(e.currentTarget.checked
              ? { reorderItem: guess(all, r.item, ...itemNames) || r.item, reorderBy: guess(all, ...forecastNames) || all.filter((c) => !listColumns.includes(c)).at(-1) || "", reorderTop: 5 }
              : { reorderItem: "", reorderBy: "", reorderTop: 0 })} />
          {reorder && (
            <Two>
              <Col label={t("Product in each row")} hint={t("What the customer already takes.")} value={r.reorderItem} data={all} onChange={(reorderItem) => set({ reorderItem })} required />
              <Col label={t("Rank them by")} hint={t("Such as a forecast. The most comes first.")} value={r.reorderBy} data={all} onChange={(reorderBy) => set({ reorderBy })} required />
              <NumberInput {...below} label={t("How many to reorder")} min={1} max={100} value={r.reorderTop || 5} onChange={(v) => set({ reorderTop: num(v, 5) })} />
            </Two>
          )}
        </Stack>
      </Section>
      {!forPlan && (
        <Section icon={IconMessage2} title={t("Wording")} says={r.say.length === 0 ? t("The usual wording") : r.say.length === 1 ? t("1 line of your own") : t("{n} lines of your own", { n: r.say.length })}>
          <SayEditor lines={r.say} onChange={(say) => set({ say })} withUsual={!!r.fromAmount} km={r.nearKm ? (kmIsColumn ? "5" : r.nearKm) : ""} />
        </Section>
      )}
    </>
  );
}
