import { Badge, Group, Text } from "@mantine/core";

import type { PlannedCustomer } from "../api/gen/mimir/v1/visit_pb";
import { t } from "../i18n";
import { reasonText } from "../lib/reasons";

// OfferToo shows what a planned customer could be offered besides their
// usual order: products in teal, promos in amber, and why, in the app's
// language.
export function OfferToo({ c, size = "xs", why = true }: { c: PlannedCustomer; size?: "xs" | "sm"; why?: boolean }) {
  const promos = c.suggestPromos ?? [];
  if (c.suggestProducts.length === 0 && promos.length === 0) return null;
  const because = why ? reasonText(c.offerParts) : "";
  return (
    <div>
      <Group gap={4} mt={4}>
        <Text size={size} c="dimmed">{t("Offer too:")}</Text>
        {c.suggestProducts.map((p) => <Badge key={p} size={size} variant="light" color="teal">{p}</Badge>)}
        {promos.map((p) => <Badge key={"promo " + p} size={size} variant="light" color="yellow">{t("Promo: {name}", { name: p })}</Badge>)}
      </Group>
      {because && <Text size={size} c="dimmed" mt={2}>{because}</Text>}
    </div>
  );
}
