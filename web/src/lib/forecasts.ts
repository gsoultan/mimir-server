import { JobStatus } from "../api/gen/mimir/v1/training_pb";
import type { VisitForecast } from "../api/gen/mimir/v1/visit_pb";
import { t } from "../i18n";

// forecastTeaching says a forecast's runs are still going.
export const forecastTeaching = (f: VisitForecast) => f.status === JobStatus.QUEUED || f.status === JobStatus.RUNNING;

// forecastState is a forecast's state in a few words.
export function forecastState(f: VisitForecast): string {
  if (f.error) return f.error;
  switch (f.status) {
    case JobStatus.QUEUED:
      return t("Waiting to learn");
    case JobStatus.RUNNING:
      return t("Learning");
    case JobStatus.FAILED:
      if (f.question !== "") return f.ready ? t("The last teaching failed; solutions use the model before") : t("Teaching failed");
      return f.ready ? t("The last teaching failed; plans use the one before") : t("Teaching failed");
    case JobStatus.SUCCEEDED:
      return f.question !== "" ? t("Ready for solutions") : t("Ready for plans");
  }
  return f.findings?.problem ? t("Not enough history yet") : t("Read, not taught yet");
}

// forecastTone colours a forecast's state.
export function forecastTone(f: VisitForecast): "ok" | "busy" | "bad" | "warn" | "idle" {
  if (forecastTeaching(f)) return "busy";
  if (f.error || f.status === JobStatus.FAILED) return f.ready ? "warn" : "bad";
  if (f.ready) return "ok";
  return f.findings?.problem ? "warn" : "idle";
}

// fromOrders says f is one model taught from orders ("Will they order?"
// or "How much?"), not an order forecast, which is a solution.
export const fromOrders = (f: VisitForecast) => f.question !== "";

// forecastModels are the models order forecasts taught. Plans pick them
// through their forecast, which reads the amount model's answer as money;
// picked alone, it would be read as days until the next order.
export const forecastModels = (fs: VisitForecast[]) =>
  new Set(fs.flatMap((f) => [f.chanceModelId, f.amountModelId]).filter((id) => id !== ""));

// leanWords names a forecast column in plain words. A model from orders
// can look back other numbers of days, which its columns name, as
// orders_last_45d.
export function leanWords(column: string): string {
  const days = /^(orders_last|order_total_last|visits_last|visits_without_order|avg_order_amount|avg_days_between_orders)_(\d+)d$/.exec(column);
  if (days && !["orders_last_30d", "orders_last_90d", "order_total_last_90d", "visits_last_30d", "visits_without_order_90d"].includes(column)) {
    const n = Number(days[2]);
    switch (days[1]) {
      case "orders_last": return t("Orders in the last {n} days", { n });
      case "order_total_last": return t("Money spent in the last {n} days", { n });
      case "visits_last": return t("Visits in the last {n} days", { n });
      case "visits_without_order": return t("Visits without an order in the last {n} days", { n });
      case "avg_order_amount": return t("Their usual order size over the last {n} days", { n });
      case "avg_days_between_orders": return t("How often they usually order, over the last {n} days", { n });
    }
  }
  switch (column) {
    case "days_since_last_order":
      return t("Days since their last order");
    case "avg_days_between_orders":
      return t("How often they usually order");
    case "orders_last_30d":
      return t("Orders in the last 30 days");
    case "orders_last_90d":
      return t("Orders in the last 90 days");
    case "order_total_last_90d":
      return t("Money spent in the last 90 days");
    case "avg_order_amount":
      return t("Their usual order size");
    case "trend_pct":
      return t("Whether they are buying more or less lately");
    case "due_ratio":
      return t("How overdue they are");
    case "days_since_last_visit":
      return t("Days since the last visit");
    case "visits_last_30d":
      return t("Visits in the last 30 days");
    case "visits_without_order_90d":
      return t("Visits without an order in the last 90 days");
    case "orders_same_weeks_last_year":
      return t("Orders in the same weeks last year");
    case "promo_days_in_window":
      return t("Promo days coming up for them");
    case "joined_promos_share":
      return t("How many past promos they joined");
    case "promo_order_ratio":
      return t("How much more they order in promos");
    case "working_days_in_window":
      return t("How many working days the window has");
    case "days_to_next_day_off":
      return t("How soon the next day off is");
    case "days_since_last_day_off":
      return t("How long since the last day off");
  }
  return column;
}
