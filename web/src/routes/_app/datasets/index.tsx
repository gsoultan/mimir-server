import { Badge, Card, Group, SegmentedControl, Text, TextInput, ThemeIcon } from "@mantine/core";
import { IconSearch, IconTable } from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useState } from "react";

import type { Dataset, DatasetUse } from "../../../api/gen/mimir/v1/training_pb";
import { listDatasets } from "../../../api/queries";
import { fromSource, kindIcon, kindText, madeByMimir, OriginBadge, rowsText, usesText } from "../../../components/Datasets";
import { AnchorLink, ButtonLink } from "../../../components/links";
import { Page } from "../../../components/Page";
import { Row, RowList } from "../../../components/ui";
import { ago, bytes } from "../../../lib/format";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/datasets/")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listDatasets),
  component: Datasets,
});

type Show = "yours" | "mimir";

function Datasets() {
  const { data } = useSuspenseQuery(listDatasets);
  const usesOf = new Map<string, DatasetUse[]>();
  for (const u of data.uses) usesOf.set(u.datasetId, [...(usesOf.get(u.datasetId) ?? []), u]);
  const yours = data.datasets.filter((d) => !madeByMimir(d));
  const mimirs = data.datasets.filter(madeByMimir);
  const [show, setShow] = useState<Show>("yours");
  const [q, setQ] = useState("");
  const list = (show === "yours" ? yours : mimirs).filter((d) => d.name.toLowerCase().includes(q.trim().toLowerCase()));

  return (
    <Page
      title={t("Datasets")}
      intro={t("Every set of examples saved on this server. Open one to see what is in it and what uses it, or to delete it.")}
    >
      {data.datasets.length === 0 ? (
        <Card withBorder padding="xl" className="text-center">
          <ThemeIcon size={44} radius="xl" variant="light" mx="auto" mb="sm"><IconTable size={22} /></ThemeIcon>
          <Text fw={650}>{t("No datasets yet")}</Text>
          <Text c="dimmed" mb="md">{t("When you teach a model, the examples you give it are saved here, so other models can learn from them too.")}</Text>
          <Group justify="center"><ButtonLink to="/models/build">{t("Build a model")}</ButtonLink></Group>
        </Card>
      ) : (
        <>
          <Group gap="sm" wrap="wrap">
            <SegmentedControl value={show} onChange={(v) => setShow(v as Show)} data={[
              { value: "yours", label: t("Yours ({n})", { n: yours.length }) },
              { value: "mimir", label: t("Made by mimir ({n})", { n: mimirs.length }) },
            ]} />
            <TextInput className="min-w-[200px] flex-1" leftSection={<IconSearch size={16} />} placeholder={t("Find by name")} value={q} onChange={(e) => setQ(e.currentTarget.value)} aria-label={t("Find by name")} />
          </Group>
          {show === "mimir" && (
            <Text size="sm" c="dimmed">{t("mimir makes these itself. An order forecast saves two tables each time it learns, and a model keeps its own copy of examples it shared when it learns again. Old ones can go once nothing needs them.")}</Text>
          )}
          {list.length === 0 ? (
            <Card withBorder padding="lg"><Text c="dimmed" size="sm">{q.trim() ? t("No dataset here has that in its name.") : show === "yours" ? t("Everything here was made by mimir.") : t("mimir hasn't made any tables of its own.")}</Text></Card>
          ) : (
            <RowList>
              {list.map((d) => <DatasetRow key={d.id} d={d} uses={usesOf.get(d.id) ?? []} />)}
            </RowList>
          )}
        </>
      )}
    </Page>
  );
}

function DatasetRow({ d, uses }: { d: Dataset; uses: DatasetUse[] }) {
  const Icon = kindIcon(d);
  return (
    <Row
      tone={uses.length > 0 ? "ok" : "idle"}
      icon={<Icon size={20} />}
      title={<Group gap="xs" wrap="nowrap"><AnchorLink fw={650} truncate to="/datasets/$id" params={{ id: d.id }} c="inherit">{d.name}</AnchorLink><OriginBadge d={d} /></Group>}
      detail={<>
        {[kindText[d.kind], rowsText(d), d.sizeBytes > 0n ? bytes(d.sizeBytes) : "", t("saved {when}", { when: ago(d.createTime) })].filter(Boolean).join(" · ")}
        {fromSource(d) && d.refreshTime && <>{" · "}{t("last read {when}", { when: ago(d.refreshTime) })}</>}
        <br />{usesText(uses)}
      </>}
    >
      {uses.length === 0 && <Badge variant="light" color="gray" visibleFrom="sm">{t("Unused")}</Badge>}
      <ButtonLink size="xs" variant="default" to="/datasets/$id" params={{ id: d.id }}>{t("Open")}</ButtonLink>
    </Row>
  );
}
