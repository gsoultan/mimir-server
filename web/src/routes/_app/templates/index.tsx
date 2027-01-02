import { useMutation } from "@connectrpc/connect-query";
import { Alert, Badge, Button, CloseButton, Group, NativeSelect, Table, Text, TextInput } from "@mantine/core";
import { IconAlertCircle, IconAlignLeft, IconDownload, IconPhoto, IconPlus, IconSearch, IconTable, IconWaveSine } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { z } from "zod";

import { message } from "../../../api/client";
import { TemplateService, type Template } from "../../../api/gen/mimir/v1/template_pb";
import { listTemplates, whoAmI } from "../../../api/queries";
import { ButtonLink } from "../../../components/links";
import { Acts, Entry, Facts, Fold, Lines, Note, Page, Pane, Pills, Side, Small, Tag, Wide } from "../../../components/kit";
import { dataTypes, download, kindColor, kindLabel, kinds, matches, teamCategory } from "../../../lib/templates";
import { t } from "../../../i18n";

const search = z.object({
  kind: z.enum(["yes_no", "group", "number", "ranked"]).optional(),
  data: z.enum(["table", "text", "photos", "photo_table", "sounds", "boxes"]).optional(),
  cat: z.string().optional(),
  q: z.string().optional(),
  open: z.string().optional(),
});

export const Route = createFileRoute("/_app/templates/")({
  validateSearch: search,
  loader: ({ context }) => context.queryClient.ensureQueryData(listTemplates),
  component: Gallery,
});

function Gallery() {
  const { data } = useSuspenseQuery(listTemplates);
  const s = Route.useSearch();
  const navigate = Route.useNavigate();
  const set = (patch: z.infer<typeof search>) => void navigate({ search: (cur) => ({ ...cur, ...patch }), replace: true });
  const { data: me } = useSuspenseQuery(whoAmI);
  const canWrite = me.permissions.includes("models.write");
  // Templates people in the team made come first, as a group of their own.
  const categories = data.templates.some((tm) => tm.team) ? [teamCategory, ...data.categories] : data.categories;
  const label = (id: string) => categories.find((c) => c.id === id)?.label ?? id;

  const fits = (tm: Template, ignore?: "data" | "cat") =>
    (!s.kind || tm.kind === s.kind) &&
    (ignore === "data" || !s.data || tm.data === s.data) &&
    (ignore === "cat" || !s.cat || tm.category === s.cat) &&
    matches(tm, label(tm.category), s.q ?? "");
  // In the order of their groups, the team's own first.
  const shown = categories.flatMap((c) => data.templates.filter((tm) => tm.category === c.id && fits(tm)));
  const open = shown.find((tm) => tm.id === s.open) ?? shown[0];
  const kind = kinds.find((k) => k.id === s.kind);
  const types = [{ value: "all", label: t("All") }, ...dataTypes.filter((d) => data.templates.some((tm) => tm.data === d.id) || s.data === d.id).map((d) => ({ value: d.id as string, label: d.chip }))];
  return (
    <Page
      title={t("Start from a template")}
      intro={t("Real problems with example data. Bring data shaped like the example and we teach it.")}
      crumbs={[{ label: t("Build a model"), to: "/models/build" }, { label: t("Templates") }]}
      actions={<ButtonLink to="/models/teach" variant="default">{t("Start from scratch")}</ButtonLink>}
    >
      <Side min={340}>
        <Pane grow={1} label={t("Templates")}>
          <TextInput
            label={t("What do you want to know?")}
            leftSection={<IconSearch size={18} />}
            placeholder={t("What do you want to know? For example \"who will cancel\" or \"spot bad parts\"")}
            value={s.q ?? ""}
            onChange={(e) => set({ q: e.currentTarget.value || undefined, open: undefined })}
          />
          <Pills label={t("Your data")} value={s.data ?? "all"} onChange={(v) => set({ data: v === "all" ? undefined : v as z.infer<typeof search>["data"], open: undefined })} data={types} />
          <NativeSelect label={t("Your work")} value={s.cat ?? ""} onChange={(e) => set({ cat: e.currentTarget.value || undefined, open: undefined })}
            data={[{ value: "", label: t("All") }, ...categories.map((c) => ({ value: c.id, label: `${c.label} (${data.templates.filter((tm) => fits(tm, "cat") && tm.category === c.id).length})` }))]} />
          {kind && (
            <Group gap="xs">
              <Text size="sm" c="dimmed">{t("Only templates that answer")}</Text>
              <Badge size="lg" variant="light" color={kindColor(kind.id)} rightSection={<CloseButton size="xs" aria-label={t("Show every kind")} onClick={() => set({ kind: undefined })} />}>{kind.label}</Badge>
            </Group>
          )}
          {shown.length === 0 ? <Text c="dimmed" size="sm">{t("No template fits all of that. Clear a filter, or start from scratch below.")}</Text> : (
            <Lines label={t("Templates")}>
              {shown.map((tm) => <Entry key={tm.id} on={tm.id === open?.id} onPick={() => set({ open: tm.id })} icon={<KindIcon data={tm.data} />}
                title={tm.name} text={`${kindLabel(tm.kind)} · ${label(tm.category)}`}
                right={tm.team ? <Tag tone={tm.mine ? "good" : "plain"}>{tm.private ? t("Only you can see it") : tm.mine ? t("Made by you") : tm.madeBy ? t("Made by {name}", { name: tm.madeBy }) : t("Made by your team")}</Tag> : undefined} />)}
            </Lines>
          )}
        </Pane>
        {open ? <Summary tm={open} /> : <div />}
      </Side>
      <Fold title={t("Make your own template")} names={t("Save a model you have, or write one yourself. Your team can then do the same with their data.")}>
        <Acts>
          {canWrite && <ButtonLink to="/templates/new" leftSection={<IconPlus size={18} />}>{t("Make a template")}</ButtonLink>}
          <ButtonLink to="/models/teach" variant="default">{t("Start from scratch")}</ButtonLink>
        </Acts>
        <Text size="sm" c="dimmed">{t("Start from scratch with your own table, text, photos, or photos with details. We ask what your data looks like and guide you from there.")}</Text>
      </Fold>
    </Page>
  );
}

// Summary is the template picked on the left: what it answers, what data it
// needs, and the ways to start.
function Summary({ tm }: { tm: Template }) {
  const photos = tm.data === "photos";
  const copyable = tm.data !== "photos" && tm.data !== "photo_table";
  const example = useMutation(TemplateService.method.getTemplateExample, { onSuccess: (res) => download(res.fileName, res.contentType, res.data) });
  return (
    <Pane grow={1.3} title={tm.name} intro={tm.question}
      end={<>
        {example.error && <Alert color="red" icon={<IconAlertCircle />} mb="sm">{message(example.error)}</Alert>}
        <Acts>
          {!tm.team && <ButtonLink to="/models/teach" search={{ template: tm.id, example: true }}>{t("Try it with the example data first")}</ButtonLink>}
          <ButtonLink to="/models/teach" search={{ template: tm.id }} variant={tm.team ? "filled" : "default"}>{t("Use this template")}</ButtonLink>
          <Button variant="default" leftSection={<IconDownload size={16} />} loading={example.isPending} onClick={() => example.mutate({ templateId: tm.id })}>{t("Download the example")}</Button>
          {copyable && <ButtonLink variant="default" to="/templates/new" search={{ from: tm.id }}>{t("Make a copy")}</ButtonLink>}
          <ButtonLink variant="default" to="/templates/$id" params={{ id: tm.id }}>{t("See all of it")}</ButtonLink>
        </Acts>
      </>}>
      <Facts min={400} items={[[t("The model answers"), tm.predicts]]} />
      <Facts items={[
        [photos ? t("One photo is") : t("One row is"), tm.rowMeans],
        [t("How much data?"), photos ? t("{n1}+ photos each", { n1: tm.rowsMin.toLocaleString() }) : t("{n1}+ rows", { n1: tm.rowsMin.toLocaleString() })],
      ]} />
      {photos ? (
        <>
          <Small>{t("The answers")}</Small>
          <Group gap={6}>{tm.folders.map((f) => <Tag key={f.name}>{f.name}</Tag>)}</Group>
        </>
      ) : (
        <>
          <Small>{t("The data you need")}</Small>
          <Wide label={t("The data you need")}>
            <Table verticalSpacing={8} fz="sm">
              <Table.Thead><Table.Tr><Table.Th>{t("Column")}</Table.Th><Table.Th>{t("Example")}</Table.Th></Table.Tr></Table.Thead>
              <Table.Tbody>{[...tm.columns.slice(0, 7), ...(tm.columns.length > 7 ? [tm.columns[tm.columns.length - 1]!] : [])].map((c) => <Table.Tr key={c.name}><Table.Td className="break-words">{c.name}{c === tm.columns[tm.columns.length - 1] && <> · <b>{t("The answer")}</b></>}</Table.Td><Table.Td className="break-words">{c.examples[0]}</Table.Td></Table.Tr>)}</Table.Tbody>
            </Table>
          </Wide>
          {tm.columns.length > 8 && <Text size="sm" c="dimmed">{t("And {n} more columns on its own page.", { n: tm.columns.length - 8 })}</Text>}
          <Note>{t("Names can differ in your file; we help you match them later.")}</Note>
        </>
      )}
    </Pane>
  );
}

function KindIcon({ data }: { data: string }) {
  return data === "photos" || data === "photo_table" || data === "boxes" ? <IconPhoto size={20} /> : data === "text" ? <IconAlignLeft size={20} /> : data === "sounds" ? <IconWaveSine size={20} /> : <IconTable size={20} />;
}
