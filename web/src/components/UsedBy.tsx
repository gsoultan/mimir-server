import { Card, Text, Title } from "@mantine/core";
import { IconChartLine, IconFileText, IconListCheck, IconRoute, IconSparkles, type Icon } from "@tabler/icons-react";

import { t } from "../i18n";
import { useKind, type Use } from "../lib/usedby";
import { AnchorLink } from "./links";
import { Row, RowList } from "./ui";

const icons: Record<Use["kind"], Icon> = { plan: IconRoute, scoring: IconListCheck, collection: IconFileText, forecast: IconChartLine, solution: IconSparkles };

// UsedBy lists what asks a model for answers, each linking to its page, so
// people see what changes when the model does.
export function UsedBy({ uses }: { uses: Use[] }) {
  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={2} mb={4}>{t("Used by")}</Title>
      <Text size="sm" c="dimmed" mb="sm">{t("What asks this model for answers. Changing or deleting it changes these.")}</Text>
      {uses.length === 0 ? (
        <Text size="sm" c="dimmed">{t("Nothing uses it yet. Apps can still call it with an API key.")}</Text>
      ) : (
        <RowList>
          {uses.map((u) => {
            const I = icons[u.kind];
            return <Row key={u.kind + u.id} icon={<I size={20} />} title={<UseLink use={u} />} detail={useKind(u)} />;
          })}
        </RowList>
      )}
    </Card>
  );
}

// UseLink is a use's name, linking to its page.
export function UseLink({ use: u, size, c = "inherit" }: { use: Use; size?: string; c?: string }) {
  const p = { fw: 650, c, truncate: true, size } as const;
  switch (u.kind) {
    case "plan": return <AnchorLink {...p} to="/visits/$id" params={{ id: u.id }}>{u.name}</AnchorLink>;
    case "scoring": return <AnchorLink {...p} to="/scoring/$id" params={{ id: u.id }}>{u.name}</AnchorLink>;
    case "collection": return <AnchorLink {...p} to="/documents/$id" params={{ id: u.id }}>{u.name}</AnchorLink>;
    case "forecast": return <AnchorLink {...p} to="/visits/forecasts/$id" params={{ id: u.id }}>{u.name}</AnchorLink>;
    case "solution": return <AnchorLink {...p} to="/solutions/$id" params={{ id: u.id }}>{u.name}</AnchorLink>;
  }
}
