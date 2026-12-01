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
      return f.ready ? t("The last teaching failed; plans use the one before") : t("Teaching failed");
    case JobStatus.SUCCEEDED:
      return t("Ready for plans");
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

// forecastModels are the models sales forecasts taught. Plans pick them
// through their forecast, which reads the amount model's answer as money;
// picked alone, it would be read as days until the next order.
export const forecastModels = (fs: VisitForecast[]) =>
  new Set(fs.flatMap((f) => [f.chanceModelId, f.amountModelId]).filter((id) => id !== ""));
