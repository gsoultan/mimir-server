import { Stack, Text } from "@mantine/core";
import { useState } from "react";

import { CodeBlock } from "./CodeBlock";
import { Line, Lines, Pane, Pills, Side, Tag } from "./kit";
import { t } from "../i18n";

// VisitPlansAPI shows how an app reads and makes visit plans: the calls,
// who may make them, and an example of each kind.
export function VisitPlansAPI() {
  const [part, setPart] = useState<"mine" | "make" | "schedule" | "once" | "example">("mine");
  const base = `${location.origin}/mimir.v1.VisitService`;
  const call = (method: string, body: string) => `curl ${base}/${method} \\
  -H 'Authorization: Bearer mimir_...' \\
  -H 'Content-Type: application/json' \\
  -d '${body}'`;

  const mine = call("GetSalespersonPlan", `{"salespersonId": "S-01"}`);
  const byPlan = call("GetSalespersonPlan", `{"planId": "<plan id>", "salespersonId": "S-01"}`);
  const make = call("CreateVisitPlan", `{
    "name": "Next week",
    "settings": {
      "modelId": "<visit model id, or leave out to use the priority column>",
      "customersCsv": "<the customers CSV, base64>",
      "salespeople": [
        {"id": "S-01", "name": "Andi", "startLatitude": -6.138, "startLongitude": 106.865,
         "dayStartMinute": 480, "dayEndMinute": 1020, "maxVisits": 8}
      ],
      "days": 5, "timeZone": "Asia/Jakarta", "skipWeekdays": [0]
    }
  }`);
  const schedule = call("SetVisitPlanRepeat", `{"id": "<plan id>", "schedule": {"atMinute": 360, "weekdays": [1, 2, 3, 4, 5, 6]}}`);
  const once = call("PlanVisits", `{
    "days": 1,
    "stops": [
      {"id": "C-0001", "latitude": -6.15, "longitude": 106.86, "priority": 0.9},
      {"id": "C-0002", "latitude": -6.13, "longitude": 106.88, "priority": 0.4, "mustVisit": true}
    ],
    "salespeople": [{"id": "S-01", "startLatitude": -6.138, "startLongitude": 106.865}]
  }`);
  const example = call("GetVisitPlanExample", `{}`);

  const calls: [string, string, string][] = [
    ["GetSalespersonPlan", t("One salesperson's days of visits, in order, with arrival times and the map points. Leave out planId to get their newest plan."), t("Viewer")],
    ["ListVisitPlans · GetVisitPlan", t("The saved plans, or one plan's totals and status."), t("Viewer")],
    ["ListPlanSalespeople", t("A plan's salespeople a page at a time, by area, search or those that need a look."), t("Viewer")],
    ["GET /api/visit-plans/PLAN_ID/visits.csv", t("Every visit in a plan as a CSV file. Add ?salesperson_id= for one salesperson's visits."), t("Viewer")],
    ["SimulateVisitPlan", t("Makes a plan now and returns it, saving nothing. Up to 20,000 customers and 100 salespeople."), t("Editor")],
    ["CreateVisitPlan", t("Saves a plan and makes it in the background, once or on a schedule."), t("Editor")],
    ["RunVisitPlan · CancelVisitPlan · SetVisitPlanRepeat · DeleteVisitPlan", t("Make a saved plan again now, stop it, change when it repeats, or delete it."), t("Editor")],
    ["PlanVisits", t("Plans routes for stops you send, with priorities you already have. Nothing is saved."), t("Viewer")],
    ["GetVisitPlanExample", t("Made-up customers and salespeople that go together, to try the other calls with."), t("Viewer")],
  ];

  return (
    <Side min={320}>
      <Pane title={t("Visit plans from your apps")} intro={t("A salesperson's app can show today's visits, and your own systems can make plans. Every call is an HTTP POST with JSON, or gRPC, with a key in the Authorization header. The key's role decides which calls it may make.")}>
        <Lines>
          {calls.map(([name, what, role]) => (
            <Line key={name} title={<span className="font-mono text-[15px]">{name.split("/").map((bit, i) => <span key={i}>{i > 0 && <>/<wbr /></>}{bit}</span>)}</span>} text={what}><Tag tone={role === t("Viewer") ? "plain" : "good"}>{role}</Tag></Line>
          ))}
        </Lines>
      </Pane>
      <Pane title={t("Examples")}>
        <Pills label={t("Examples")} value={part} onChange={setPart} data={[
          { value: "mine", label: t("A salesperson's plan") },
          { value: "make", label: t("Make a plan") },
          { value: "schedule", label: t("Every morning") },
          { value: "once", label: t("Plan stops once") },
          { value: "example", label: t("Example data") },
        ]} />
          {part === "mine" && (
              <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Their newest plan, by their id alone:")}</Text>
              <CodeBlock code={mine} />
              <Text size="sm" c="dimmed">{t("Or from one plan:")}</Text>
              <CodeBlock code={byPlan} />
            </Stack>
          )}
          {part === "make" && (
              <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Send the customers as a CSV file (base64 in JSON), from a dataset by its id, or from a database query. Send the salespeople as a list like this, a CSV file or a query.")}</Text>
              <CodeBlock code={make} />
              <Text size="sm" c="dimmed">{t("It answers with the plan's id. Ask GetVisitPlan until its status is JOB_STATUS_SUCCEEDED, then read each salesperson's plan.")}</Text>
            </Stack>
          )}
          {part === "schedule" && (
              <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Make a plan from a database again at 06:00 every day but Sunday, with fresh rows:")}</Text>
              <CodeBlock code={schedule} />
            </Stack>
          )}
          {part === "once" && (
              <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("When you already have each customer's priority, plan their routes straight away:")}</Text>
              <CodeBlock code={once} />
            </Stack>
          )}
          {part === "example" && (
              <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Get made-up customers and salespeople to try the calls with. Add a modelId to get the columns that model reads too.")}</Text>
              <CodeBlock code={example} />
            </Stack>
          )}
      </Pane>
    </Side>
  );
}
