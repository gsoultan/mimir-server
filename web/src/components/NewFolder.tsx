import { Button, Group, Modal, Stack, Text, TextInput } from "@mantine/core";
import { useState } from "react";

import { t } from "../i18n";
import { sameFolder } from "../lib/folders";

// NewFolder asks for the name of a folder to move photos or sounds to.
export function NewFolder({ what, taken, busy, error, onName, onClose }: { what: string; taken: string[]; busy: boolean; error?: string; onName: (name: string) => void; onClose: () => void }) {
  const [name, setName] = useState("");
  const same = sameFolder(name, taken);
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{t("Move {what} to a new folder", { what })}</Text>} radius="lg" centered>
      <form onSubmit={(e) => { e.preventDefault(); if (name.trim()) onName(same ?? name.trim()); }}>
        <Stack gap="md">
          <TextInput data-autofocus label={t("Name of the folder")} description={same ? t("There is a folder with this name, so they are added to it.") : t("It becomes an answer models can learn to give.")}
            maxLength={100} value={name} error={error} onChange={(e) => setName(e.currentTarget.value)} />
          <Group justify="flex-end">
            <Button variant="default" onClick={onClose}>{t("Cancel")}</Button>
            <Button type="submit" loading={busy} disabled={!name.trim()}>{t("Move")}</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}
