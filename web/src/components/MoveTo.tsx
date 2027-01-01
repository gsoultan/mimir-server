import { Button, Menu, ScrollArea, TextInput } from "@mantine/core";
import { IconChevronDown, IconFolder, IconFolderPlus, IconTrashX } from "@tabler/icons-react";
import { useState } from "react";

import { t } from "../i18n";

// From this many folders on, the list to move to can be searched.
const many = 9;

// MoveTo lists the folders photos or sounds may belong in, with a new one and
// leaving them out where those are offered.
export function MoveTo({ folders, busy, label, onPick, onNew, onLeaveOut }: {
  folders: string[];
  busy: boolean;
  label?: string;
  onPick: (folder: string) => void;
  onNew?: () => void;
  onLeaveOut?: () => void;
}) {
  const [q, setQ] = useState("");
  const shown = folders.filter((f) => f.toLowerCase().includes(q.trim().toLowerCase()));
  return (
    <Menu position="bottom-end" withinPortal onClose={() => setQ("")}>
      <Menu.Target>
        <Button size={label ? "compact-sm" : "xs"} variant={label ? "subtle" : undefined} color={label ? "gray" : undefined} loading={busy} className="shrink-0" rightSection={<IconChevronDown size={14} />}>{label ?? t("Move to")}</Button>
      </Menu.Target>
      <Menu.Dropdown maw={320}>
        {folders.length >= many && <TextInput size="xs" mb={4} placeholder={t("Find a folder")} aria-label={t("Find a folder")} value={q} onChange={(e) => setQ(e.currentTarget.value)} />}
        <ScrollArea.Autosize mah={260}>
          {shown.map((f) => <Menu.Item key={f} leftSection={<IconFolder size={16} />} onClick={() => onPick(f)}>{f}</Menu.Item>)}
        </ScrollArea.Autosize>
        {shown.length > 0 && (onNew || onLeaveOut) && <Menu.Divider />}
        {onNew && <Menu.Item leftSection={<IconFolderPlus size={16} />} onClick={onNew}>{t("A new folder…")}</Menu.Item>}
        {onLeaveOut && <Menu.Item leftSection={<IconTrashX size={16} />} onClick={onLeaveOut}>{t("Leave out")}</Menu.Item>}
      </Menu.Dropdown>
    </Menu>
  );
}
