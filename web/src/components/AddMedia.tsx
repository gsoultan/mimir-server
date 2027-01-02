import { Alert, Button, Group, Modal, Stack, Text } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { IconAlertCircle, IconFolder } from "@tabler/icons-react";
import { useRef, useState } from "react";

import { message } from "../api/client";
import { t } from "../i18n";
import { bytes } from "../lib/format";
import { discard } from "../lib/upload";
import { MaxZip, packed } from "../lib/zip";
import { Sending, useSending } from "./Sending";
import { Shrinking, useSmaller } from "./Shrinking";

// AddMedia takes more photos or sounds for a dataset: some files, a folder of
// them or a ZIP. Photos that are too large together are made smaller first.
export function AddMedia({ photos, onAdd, onClose }: { photos: boolean; onAdd: (upload: string) => Promise<void>; onClose: () => void }) {
  const folder = useRef<HTMLInputElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const small = useSmaller();
  const send = useSending();
  const pick = async (files: File[]) => {
    const size = files.reduce((n, f) => n + f.size, 0);
    if (files.length === 0) return;
    const large = size > MaxZip;
    if (large && !photos) return setError(t("Those files come to {total}. The limit is {MaxZip}.", { total: bytes(size), MaxZip: bytes(MaxZip) }));
    setError(undefined);
    setBusy(true);
    try {
      const zip = large ? (await small.run(files))?.bytes : await packed(files);
      const upload = zip && await send.run(new Blob([zip as BlobPart]));
      if (upload) await onAdd(upload).catch((err) => { discard(upload); throw err; });
    } catch (err) { setError(message(err)); }
    setBusy(false);
  };
  return (
    <Modal opened onClose={onClose} title={<Text fw={700} size="lg">{photos ? t("Add photos") : t("Add sounds")}</Text>} radius="lg" size="lg" centered closeOnClickOutside={!busy}>
      <Stack gap="md">
        <Text size="sm">{photos
          ? t("Photos inside a folder go into the folder with the same name here. All the others wait until you sort them, and mimir helps with that.")
          : t("Sounds inside a folder go into the folder with the same name here. All the others wait until you give them one.")}</Text>
        <Dropzone onDrop={(files) => void pick(files)} onReject={() => setError(photos ? t("Those aren't photos mimir can read. JPG, PNG and GIF files work, and a .zip of them.") : t("Those aren't sounds mimir can read. WAV files work, and a .zip of them."))}
          loading={busy && !small.making && !send.sending} disabled={busy} multiple maxFiles={100_000} radius="md"
          accept={photos ? ["application/zip", ".zip", "image/jpeg", "image/png", "image/gif"] : ["application/zip", ".zip", "audio/wav", "audio/x-wav", ".wav"]}>
          <Stack align="center" gap={2} py="xl" className="pointer-events-none text-center">
            <Text fw={600}>{photos ? t("Drop photos, a folder or a .zip file here") : t("Drop sounds, a folder or a .zip file here")}</Text>
            <Text size="sm" c="dimmed">{t("or click to choose some")}</Text>
          </Stack>
        </Dropzone>
        {small.making && <Shrinking making={small.making} onStop={small.stop} />}
        {send.sending && <Sending sending={send.sending} onStop={send.stop} />}
        {error && <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>}
        <input ref={folder} type="file" multiple hidden {...{ webkitdirectory: "" }} onChange={(e) => { const files = Array.from(e.currentTarget.files ?? []); e.currentTarget.value = ""; void pick(files); }} />
        <Group justify="space-between">
          <Button variant="default" leftSection={<IconFolder size={18} />} disabled={busy} onClick={() => folder.current?.click()}>{t("Choose a folder instead")}</Button>
          <Button variant="default" onClick={onClose} disabled={busy}>{t("Cancel")}</Button>
        </Group>
      </Stack>
    </Modal>
  );
}
