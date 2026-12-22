import { Alert, Anchor, Badge, Button, Group, Loader, Select, Stack, Switch, Table, Text, TextInput } from "@mantine/core";
import { IconAlertTriangle, IconCheck } from "@tabler/icons-react";
import { useEffect, useMemo, useState } from "react";

import { t } from "../i18n";
import { count } from "../lib/templates";
import { fieldTypes, fromName, keyProblem, pending, saveBody, suggestionText, typeName, v2, type FieldSetting, type FieldType } from "../lib/apifields";

// SolutionAPIFields lets the person pick what a solution's API gives:
// each field on or off, its key and its type. Mimir suggests turning off
// a field that repeats another, or giving a yes or no column as yes or
// no; nothing changes until Save.
export function SolutionAPIFields({ solutionId, onSaved }: { solutionId: string; onSaved?: () => void }) {
  const [fields, setFields] = useState<FieldSetting[]>();
  const [error, setError] = useState<string>();
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const url = `${v2(solutionId)}/fields`;
  const read = async (res: Response) => {
    const body = await res.json().catch(() => undefined) as { data?: FieldSetting[]; error?: { message?: string } } | undefined;
    if (!res.ok || !body?.data) throw new Error(body?.error?.message ?? t("Can't reach the server. Check that mimir-server is running."));
    return body.data;
  };
  useEffect(() => {
    let live = true;
    setFields(undefined); setError(undefined);
    fetch(url, { credentials: "same-origin" }).then(read).then((d) => { if (live) setFields(d); }, (e: Error) => { if (live) setError(e.message); });
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [url]);
  const change = (i: number, patch: Partial<FieldSetting>) => { setSaved(false); setFields((fs) => fs?.map((f, j) => (j === i ? { ...f, ...patch } : f))); };
  const problems = useMemo(() => (fields ?? []).map((f, i) => keyProblem(f.key, (fields ?? []).filter((_, j) => j !== i).map((o) => o.key))), [fields]);
  if (error) return <Alert color="orange" icon={<IconAlertTriangle />}>{error}</Alert>;
  if (!fields) return <Group justify="center" p="lg"><Loader size="sm" /></Group>;
  const open = pending(fields);
  const on = fields.filter((f) => f.on).length;
  const save = async () => {
    setSaving(true); setError(undefined);
    try {
      setFields(await read(await fetch(url, { method: "PUT", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: saveBody(fields) })));
      setSaved(true);
      onSaved?.();
    } catch (e) {
      setError((e as Error).message);
    }
    setSaving(false);
  };
  const types = fieldTypes.map((v) => ({ value: v, label: typeName(v) }));
  return (
    <Stack gap="sm">
      {open.length > 0 && (
        <Alert color="yellow" variant="light" icon={<IconAlertTriangle />} title={count(open.length, "suggestion", "suggestions")}>
          {t("Mimir only suggests. Nothing changes until you save.")}
        </Alert>
      )}
      <Text size="sm" c="dimmed">{t("Pick what your app gets and what each key is called. Mimir still shows people the names on the right, and the results table and downloads keep every column.")}</Text>
      <Table.ScrollContainer minWidth={860}>
        <Table fz="sm" verticalSpacing={6}>
          <Table.Thead>
            <Table.Tr>
              <Table.Th w={64}>{t("In API")}</Table.Th>
              <Table.Th className="whitespace-nowrap">{t("Key in the JSON")}</Table.Th>
              <Table.Th>{t("Name people see")}</Table.Th>
              <Table.Th className="whitespace-nowrap">{t("Comes from")}</Table.Th>
              <Table.Th w={160}>{t("Type")}</Table.Th>
            </Table.Tr>
          </Table.Thead>
          <Table.Tbody>
            {fields.map((f, i) => {
              const sug = open.includes(f) ? f.suggestion : undefined;
              return (
                <Table.Tr key={f.column} style={{ opacity: f.on ? 1 : 0.55, boxShadow: sug ? "inset 3px 0 0 var(--mantine-color-yellow-filled)" : undefined }}>
                  <Table.Td><Switch checked={f.on} onChange={(e) => change(i, { on: e.currentTarget.checked })} aria-label={t("Give {name} in the API", { name: f.label })} /></Table.Td>
                  <Table.Td>
                    <TextInput size="xs" miw={170} value={f.key} onChange={(e) => change(i, { key: e.currentTarget.value.trim() })} error={problems[i] || undefined}
                      styles={{ input: { fontFamily: "var(--mantine-font-family-monospace)" } }} aria-label={t("Key for {name}", { name: f.label })} />
                  </Table.Td>
                  <Table.Td>
                    <Group gap={6} wrap="nowrap"><Text size="sm">{f.label}</Text>{f.main && <Badge size="xs" variant="light">{t("Answer")}</Badge>}</Group>
                    {f.values.length > 0 && <Text size="xs" c="dimmed" lineClamp={1}>{f.values.join(", ")}</Text>}
                    {sug && (
                      <Text size="xs" c="var(--mantine-color-orange-text)" mt={2}>
                        {suggestionText(sug)}{" "}
                        {sug.kind === "repeats"
                          ? <Anchor component="button" size="xs" onClick={() => change(i, { on: false })}>{t("Turn off")}</Anchor>
                          : <Anchor component="button" size="xs" onClick={() => change(i, { type: sug.type! })}>{t("Switch to yes or no")}</Anchor>}
                        {" · "}
                        <Anchor component="button" size="xs" c="dimmed" onClick={() => change(i, { kept: true })}>{t("Keep")}</Anchor>
                      </Text>
                    )}
                  </Table.Td>
                  <Table.Td><Badge variant="light" color={f.from === "question" ? "violet" : f.from === "result" ? "teal" : "gray"} tt="none" maw="none" styles={{ label: { overflow: "visible" } }}>{fromName(f)}</Badge></Table.Td>
                  <Table.Td><Select size="xs" data={types} value={f.type} allowDeselect={false} onChange={(v) => v && change(i, { type: v as FieldType })} aria-label={t("Type of {name}", { name: f.label })} /></Table.Td>
                </Table.Tr>
              );
            })}
          </Table.Tbody>
        </Table>
      </Table.ScrollContainer>
      <Group justify="space-between">
        <Text size="sm" c="dimmed">{t("{on} of {all} fields in the API", { on, all: fields.length })}</Text>
        <Group gap="xs">
          {saved && <Group gap={4}><IconCheck size={16} color="var(--mantine-color-teal-6)" /><Text size="sm" c="teal.7">{t("Saved")}</Text></Group>}
          <Button onClick={save} loading={saving} disabled={problems.some(Boolean)}>{t("Save")}</Button>
        </Group>
      </Group>
    </Stack>
  );
}
