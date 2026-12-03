import { count } from "./templates";
import { locale, t } from "../i18n";

// roughly is a guessed time as people say it: under a minute, about 40
// minutes, about 3 hours.
export function roughly(seconds: number | bigint): string {
  const s = Number(seconds);
  if (s < 60) return t("under a minute");
  if (s < 90 * 60) return t("about {time}", { time: count(Math.round(s / 60), "minute") });
  if (s < 48 * 3600) return t("about {time}", { time: count(Math.round(s / 3600), "hour") });
  return t("about {time}", { time: count(Math.round(s / 86400), "day") });
}

// dollars is a cost in US dollars, to the cent.
export const dollars = (v: number) => v.toLocaleString(locale, { style: "currency", currency: "USD", minimumFractionDigits: 2 });
