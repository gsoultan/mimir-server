import type { GetModelQualityResponse } from "../api/gen/mimir/v1/model_pb";
import { locale, t } from "../i18n";

const day = 86_400_000;

// DayBars shows how often a model was asked on each of the last days, one
// column a day, with the first and the last day named under it.
export function DayBars({ quality, days = 7 }: { quality?: GetModelQualityResponse; days?: number }) {
  const byDay = new Map((quality?.days ?? []).map((d) => [Math.floor((Number(d.day?.seconds ?? 0n) * 1000) / day) * day, Number(d.answers)]));
  const today = Math.floor(Date.now() / day) * day;
  const span = Array.from({ length: days }, (_, i) => today - (days - 1 - i) * day);
  const counts = span.map((d) => byDay.get(d) ?? 0);
  const most = Math.max(1, ...counts);
  const name = new Intl.DateTimeFormat(locale, { weekday: "long" });
  const full = new Intl.DateTimeFormat(locale, { weekday: "long", day: "numeric", month: "long" });
  return (
    <figure className="m-0">
      <div role="img" aria-label={t("Asked each day: {list}", { list: span.map((d, i) => `${full.format(d)} ${counts[i]!.toLocaleString(locale)}`).join(", ") })}
        className="flex h-32 items-end gap-2 rounded-xl p-3" style={{ background: "var(--k-track)" }}>
        {counts.map((c, i) => (
          <span key={i} title={`${full.format(span[i]!)}: ${c.toLocaleString(locale)}`} className="min-w-0 flex-1 rounded-md"
            style={{ height: `${Math.max(3, (c / most) * 100)}%`, background: "var(--mantine-primary-color-filled)", opacity: c ? 0.6 : 0.15 }} />
        ))}
      </div>
      <figcaption className="mt-1"><div className="k-says justify-between gap-2" style={{ display: "flex" }}><span>{name.format(span[0]!)}</span><span>{name.format(span[span.length - 1]!)}</span></div></figcaption>
    </figure>
  );
}
