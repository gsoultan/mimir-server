import { Stack, Text } from "@mantine/core";
import { Dropzone } from "@mantine/dropzone";
import { notifications } from "@mantine/notifications";

import { bytes } from "../lib/format";
import { t } from "../i18n";

// CsvFile is a .csv file read in the browser.
export type CsvFile = { name: string; csv: Uint8Array };

// CsvDrop takes one .csv file, dropped or picked.
export function CsvDrop({ file, onFile, hint }: { file?: CsvFile; onFile: (f: CsvFile) => void; hint: string }) {
  return (
    <Dropzone accept={["text/csv", ".csv"]} multiple={false} maxSize={64 << 20}
      onDrop={async ([f]) => f && onFile({ name: f.name, csv: new Uint8Array(await f.arrayBuffer()) })}
      onReject={() => notifications.show({ color: "red", message: t("Choose a .csv file of up to 64 MB.") })}>
      <Stack align="center" gap={2} py="md" className="pointer-events-none">
        <Text fw={600}>{file ? file.name : t("Drop your .csv file here")}</Text>
        <Text size="sm" c="dimmed" ta="center">{file ? bytes(file.csv.length) : hint}</Text>
      </Stack>
    </Dropzone>
  );
}
