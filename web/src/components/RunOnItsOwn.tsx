import { Button, Card, Group, Select, Text, Title } from "@mantine/core";
import { IconDownload } from "@tabler/icons-react";
import { useState } from "react";

import type { Architecture, Model } from "../api/gen/mimir/v1/model_pb";
import { bytes } from "../lib/format";
import { t } from "../i18n";

// standaloneURL is where a model packed to run on its own downloads from.
export const standaloneURL = (id: string, target: string) => `/api/models/${encodeURIComponent(id)}/standalone?for=${encodeURIComponent(target)}`;

// standaloneRefusal says why a model can't run on its own, as the
// server's standaloneRefusal does, or "" when it can.
export function standaloneRefusal(arch: Architecture | undefined): string {
  if (!arch) return t("This model's type isn't available on this server anymore.");
  if (arch.custom) return t("Models in your own code run on the workers that have it, not on their own.");
  if (["text", "transcript", "matches", "outline", "details"].includes(arch.output)) return t("This kind of model runs on the server only for now.");
  return "";
}

// RunOnItsOwn downloads a model with a small program that answers with
// it over HTTP, for a place that can't run the whole server.
export function RunOnItsOwn({ model: m, arch }: { model: Model; arch?: Architecture }) {
  const [target, setTarget] = useState("docker");
  const why = standaloneRefusal(arch);
  const targets = [
    { value: "docker", label: t("Docker image") },
    { value: "windows-amd64", label: t("Windows") },
    { value: "darwin-arm64", label: t("Mac with Apple chip") },
    { value: "darwin-amd64", label: t("Mac with Intel chip") },
    { value: "linux-amd64", label: t("Linux") },
    { value: "linux-arm64", label: t("Linux on ARM, such as a Raspberry Pi") },
  ];
  return (
    <Card withBorder radius="lg" padding="lg">
      <Title order={2} mb={4}>{t("Run it on its own")}</Title>
      <Text size="sm" c="dimmed">{t("Download this model with a small program that answers over HTTP, for a place that can't run the whole server, like a shop PC or a machine on a factory line. It needs no database or internet, and its questions don't reach this server.")}</Text>
      {why ? (
        <Text size="xs" c="dimmed" mt="sm">{why}</Text>
      ) : (
        <>
          <Group mt="md" align="flex-end" gap="sm" wrap="wrap">
            <Select label={t("Where it will run")} data={targets} value={target} onChange={(v) => setTarget(v ?? "docker")} allowDeselect={false} className="w-full sm:w-64" />
            <Button component="a" href={standaloneURL(m.id, target)} download variant="default" leftSection={<IconDownload size={18} />}>{t("Download")}</Button>
          </Group>
          <Text size="xs" c="dimmed" mt="sm">
            {target === "docker"
              ? t("A folder with a Dockerfile: build it with docker build and run the image. The model is {size}.", { size: bytes(m.sizeBytes) })
              : t("A folder with the program and the model ({size}). Start the program in that folder; the README in it says how to ask.", { size: bytes(m.sizeBytes) })}
          </Text>
        </>
      )}
    </Card>
  );
}
