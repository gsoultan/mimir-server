import { Button, Code, CopyButton, Group, Text } from "@mantine/core";
import { IconCheck, IconCode, IconCopy, IconFolder } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { useLayoutEffect, useRef, useState } from "react";

import { listConnections } from "../api/queries";
import { t } from "../i18n";
import { dialectName } from "./SqlEditor";

// QueryText shows the query or path a model reads, as the query builder
// shows one: wrapped to the width, folded when long, and copyable.
export function QueryText({ text, connectionId, storage = false }: { text: string; connectionId: string; storage?: boolean }) {
  const conns = useQuery(listConnections);
  const kind = conns.data?.connections.find((c) => c.id === connectionId)?.kind;
  const [open, setOpen] = useState(false);
  const [folds, setFolds] = useState(false);
  const code = useRef<HTMLPreElement>(null);
  const body = text.trim();
  const lines = body.split("\n").length;
  useLayoutEffect(() => {
    const el = code.current;
    if (el && !open) setFolds(el.scrollHeight > el.clientHeight + 1);
  }, [body, open]);
  return (
    <div className="overflow-hidden rounded-xl border border-[var(--mimir-line)]">
      <div className="flex items-center gap-2 py-2 pl-4 pr-2">
        <Group gap={6} className="min-w-0 flex-1" wrap="wrap">
          {storage
            ? <><IconFolder size={16} className="opacity-70" /><Text size="xs" fw={650} c="dimmed">{t("Path in the bucket")}</Text></>
            : <><IconCode size={16} className="opacity-70" /><Text size="xs" fw={650} c="dimmed">{t("SQL · {dialect}", { dialect: dialectName(kind) })}</Text>
              <Text size="xs" c="dimmed">· {lines === 1 ? t("1 line") : t("{n} lines", { n: lines })}</Text></>}
        </Group>
        <CopyButton value={body}>
          {({ copied, copy }) => (
            <Button size="compact-sm" variant="subtle" color="gray" leftSection={copied ? <IconCheck size={14} /> : <IconCopy size={14} />} onClick={copy}>
              {copied ? t("Copied") : t("Copy")}
            </Button>
          )}
        </CopyButton>
      </div>
      <div className="q-peek !rounded-none">
        <Code block ref={code} className="q-peek-code" style={open ? { maxHeight: "none", color: "var(--mantine-color-text)" } : { color: "var(--mantine-color-text)" }}>{body}</Code>
        {folds && !open && (
          <div className="q-peek-more">
            <Button size="compact-xs" variant="subtle" onClick={() => setOpen(true)}>{t("Show it all")}</Button>
          </div>
        )}
      </div>
      {open && (
        <Group justify="center" py={6}>
          <Button size="compact-xs" variant="subtle" color="gray" onClick={() => setOpen(false)}>{t("Show less")}</Button>
        </Group>
      )}
    </div>
  );
}
