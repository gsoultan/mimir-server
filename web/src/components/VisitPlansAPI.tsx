import { Badge, Card, Group, Stack, Tabs, Text, Title } from "@mantine/core";

import { CodeBlock } from "./CodeBlock";
import { t } from "../i18n";

// VisitPlansAPI shows how an app reads and makes visit plans: the calls,
// who may make them, and an example of each kind.
export function VisitPlansAPI() {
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
    ["GET /api/visit-plans/{id}/visits.csv", t("Every visit in a plan as a CSV file. Add ?salesperson_id= for one salesperson's visits."), t("Viewer")],
    ["SimulateVisitPlan", t("Makes a plan now and returns it, saving nothing. Up to 20,000 customers and 100 salespeople."), t("Editor")],
    ["CreateVisitPlan", t("Saves a plan and makes it in the background, once or on a schedule."), t("Editor")],
    ["RunVisitPlan · CancelVisitPlan · SetVisitPlanRepeat · DeleteVisitPlan", t("Make a saved plan again now, stop it, change when it repeats, or delete it."), t("Editor")],
    ["PlanVisits", t("Plans routes for stops you send, with priorities you already have. Nothing is saved."), t("Viewer")],
    ["GetVisitPlanExample", t("Made-up customers and salespeople that go together, to try the other calls with."), t("Viewer")],
  ];

  return (
    <Stack gap="lg">
      <Card withBorder padding="lg">
        <Title order={2} mb={4}>{t("Visit plans from your apps")}</Title>
        <Text size="sm" c="dimmed" mb="md">{t("A salesperson's app can show today's visits, and your own systems can make plans. Every call is an HTTP POST with JSON, or gRPC, with a key in the Authorization header. The key's role decides which calls it may make.")}</Text>
        <Stack gap={0}>
          {calls.map(([name, what, role]) => (
            <div key={name} className="border-t border-[var(--mantine-color-default-border)] py-2.5">
              <Group justify="space-between" gap="xs" wrap="nowrap" align="flex-start">
                <Text size="sm" ff="monospace" fw={600} className="min-w-0 break-words">{name}</Text>
                <Badge variant="light" color={role === t("Viewer") ? "gray" : "blue"} className="shrink-0">{role}</Badge>
              </Group>
              <Text size="sm" c="dimmed" mt={2}>{what}</Text>
            </div>
          ))}
        </Stack>
      </Card>

      <Card withBorder padding="lg">
        <Title order={2} mb="sm">{t("Examples")}</Title>
        <Tabs defaultValue="mine">
          <Tabs.List>
            <Tabs.Tab value="mine">{t("A salesperson's plan")}</Tabs.Tab>
            <Tabs.Tab value="make">{t("Make a plan")}</Tabs.Tab>
            <Tabs.Tab value="schedule">{t("Every morning")}</Tabs.Tab>
            <Tabs.Tab value="once">{t("Plan stops once")}</Tabs.Tab>
            <Tabs.Tab value="example">{t("Example data")}</Tabs.Tab>
          </Tabs.List>
          <Tabs.Panel value="mine" pt="sm">
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Their newest plan, by their id alone:")}</Text>
              <CodeBlock code={mine} />
              <Text size="sm" c="dimmed">{t("Or from one plan:")}</Text>
              <CodeBlock code={byPlan} />
            </Stack>
          </Tabs.Panel>
          <Tabs.Panel value="make" pt="sm">
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Send the customers as a CSV file (base64 in JSON), from a dataset by its id, or from a database query. Send the salespeople as a list like this, a CSV file or a query.")}</Text>
              <CodeBlock code={make} />
              <Text size="sm" c="dimmed">{t("It answers with the plan's id. Ask GetVisitPlan until its status is JOB_STATUS_SUCCEEDED, then read each salesperson's plan.")}</Text>
            </Stack>
          </Tabs.Panel>
          <Tabs.Panel value="schedule" pt="sm">
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Make a plan from a database again at 06:00 every day but Sunday, with fresh rows:")}</Text>
              <CodeBlock code={schedule} />
            </Stack>
          </Tabs.Panel>
          <Tabs.Panel value="once" pt="sm">
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("When you already have each customer's priority, plan their routes straight away:")}</Text>
              <CodeBlock code={once} />
            </Stack>
          </Tabs.Panel>
          <Tabs.Panel value="example" pt="sm">
            <Stack gap="xs">
              <Text size="sm" c="dimmed">{t("Get made-up customers and salespeople to try the calls with. Add a modelId to get the columns that model reads too.")}</Text>
              <CodeBlock code={example} />
            </Stack>
          </Tabs.Panel>
        </Tabs>
      </Card>
    </Stack>
  );
}
