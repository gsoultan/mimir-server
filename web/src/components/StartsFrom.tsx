import { Alert, Anchor, Group, Stack, Text } from "@mantine/core";
import { IconDownload } from "@tabler/icons-react";

import type { ReadyMade } from "../api/gen/mimir/v1/model_pb";
import { t } from "../i18n";
import { bytes } from "../lib/format";

// StartsFrom tells of the ready-made network a kind of model starts from,
// before anyone teaches one: who made it, that it is downloaded, and the
// license it comes with, which isn't mimir's.
export function StartsFrom({ of }: { of: ReadyMade }) {
  const link = (href: string, text: string) => <Anchor href={href} target="_blank" rel="noreferrer" size="sm">{text}</Anchor>;
  return (
    <Alert mt="md" color="blue" icon={<IconDownload size={16} />} title={t("It starts from {name}, a network made by {maker}", { name: of.name, maker: of.madeBy })}>
      <Stack gap="xs">
        <Text size="sm">{t("It isn't part of mimir. The machine that teaches your model downloads it the first time, {size}, and keeps it. Your photos stay with you.", { size: bytes(Number(of.sizeBytes)) })}</Text>
        <Text size="sm">{t("It comes under its own license, {license}, and it learned from {source}, which has terms of its own: its photos are for research that isn't commercial. If you use your model for a business, read both first.", { license: of.license, source: of.learnedFrom })}</Text>
        <Group gap="md">
          {link(of.page, t("About {name}", { name: of.name }))}
          {link(of.licensePage, t("Its license"))}
          {link(of.termsPage, t("Terms of {source}", { source: of.learnedFrom }))}
        </Group>
      </Stack>
    </Alert>
  );
}
