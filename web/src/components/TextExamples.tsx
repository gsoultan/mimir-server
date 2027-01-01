import { Alert, Anchor, Badge, Card, Group, Highlight, Loader, Pagination, Spoiler, Stack, Text, Title } from "@mantine/core";
import { IconAlertCircle, IconListSearch } from "@tabler/icons-react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../api/client";
import type { Dataset, TextExample } from "../api/gen/mimir/v1/training_pb";
import { datasetRows, profileDataset } from "../api/queries";
import { locale, t } from "../i18n";
import { asked, near, type Question } from "../lib/examples";
import { count } from "../lib/templates";

// How many examples a page shows.
const perPage = 10;

// TextExamples shows what a language model learns from a text dataset: each
// question with its answer, or each passage. finding picks those behind
// something that was found, which title says.
export function TextExamples({ d, finding, title, onAll }: { d: Dataset; finding: string; title: string; onAll: () => void }) {
  const [page, setPage] = useState(1);
  const { data, error, isPlaceholderData } = useQuery({
    ...datasetRows(d.id, (page - 1) * perPage, perPage, finding ? { finding, column: "", values: [] } : undefined),
    placeholderData: keepPreviousData,
  });
  // Plain text, such as a document, has paragraphs rather than examples.
  const plain = useQuery(profileDataset(d.id)).data?.profile?.text?.plain;
  const total = Number(data?.total ?? 0);
  const pages = Math.max(1, Math.ceil(total / perPage));
  const say = (n: number) => n.toLocaleString(locale);
  const range = { from: say((page - 1) * perPage + 1), to: say(Math.min(page * perPage, total)), total: say(total) };
  return (
    <Stack gap="sm">
      {finding && (
        <Alert color="blue" variant="light" icon={<IconListSearch />}>
          {plain ? t("Only the paragraphs behind “{title}”", { title }) : t("Only the examples behind “{title}”", { title })}{" "}
          <Anchor component="button" type="button" size="sm" fw={650} onClick={onAll}>{plain ? t("Show every paragraph") : t("Show every example")}</Anchor>
        </Alert>
      )}
      {error ? <Alert color="red" icon={<IconAlertCircle />}>{message(error)}</Alert> : !data ? (
        <Card padding="lg"><Group gap="xs"><Loader size="sm" /><Text size="sm" c="dimmed">{t("Reading the examples…")}</Text></Group></Card>
      ) : (
        <Card padding={0}>
          <Title order={3} fz="lg" px="lg" pt="lg" pb={4}>{plain ? (finding ? t("Only these paragraphs") : t("All paragraphs")) : finding ? t("Only these examples") : t("All examples")}</Title>
          <div className="divide-y divide-[var(--mimir-line)]" style={{ opacity: isPlaceholderData ? 0.6 : 1 }}>
            {asked(data.examples, finding === "clashes").map((q) => <Asked key={String(q.answers[0]!.place)} q={q} finding={finding} />)}
          </div>
          <Group justify="space-between" px="lg" py="sm" wrap="wrap" style={{ borderTop: "1px solid var(--mimir-line)" }}>
            <Text size="sm" c="dimmed">{total === 0 ? t("No examples match any more.") : finding === "clashes" ? t("{from} to {to} of {total} answers", range) : t("{from} to {to} of {total}", range)}</Text>
            {pages > 1 && <Pagination size="sm" total={pages} value={page} onChange={setPage} siblings={1} boundaries={1} />}
          </Group>
        </Card>
      )}
    </Stack>
  );
}

// Asked is a question with its answer, or with each of them where it has more.
function Asked({ q, finding }: { q: Question; finding: string }) {
  const first = q.answers[0]!;
  return (
    <div className="px-5 py-3.5">
      {first.question && (
        <div className="mb-3">
          <Label>{first.before > 0n ? t("Question, after {n}", { n: count(first.before, "earlier message") }) : t("Question")}</Label>
          <Words text={first.question} e={first} finding={finding} />
        </div>
      )}
      <Stack gap="sm">
        {q.answers.map((a) => (
          <div key={String(a.place)} className="border-l-2 pl-3" style={{ borderColor: a.goes ? "var(--mimir-line)" : "var(--mantine-color-teal-5)" }}>
            <Group gap={6} mb={2}>
              {a.question && <Label>{t("Answer")}</Label>}
              {finding === "clashes" && (a.goes ? <Badge size="sm" variant="light" color="gray">{t("Left out by the fix")}</Badge> : <Badge size="sm" variant="light" color="teal">{t("Stays")}</Badge>)}
              {a.times > 1n && <Badge size="sm" variant="light" color="blue">{t("There {n} times", { n: Number(a.times).toLocaleString(locale) })}</Badge>}
            </Group>
            <Words text={a.answer} e={a} finding={finding} end={finding === "cut"} />
          </div>
        ))}
      </Stack>
    </div>
  );
}

function Label({ children }: { children: string }) {
  return <Text size="xs" fw={650} c="dimmed">{children}</Text>;
}

// Words shows a text as it is written, folded where it is long. What was found
// in it is marked, and shown with what stands around it.
function Words({ text, e, finding, end }: { text: string; e: TextExample; finding: string; end?: boolean }) {
  const look = "whitespace-pre-wrap break-words";
  if (finding === "private" || finding === "own") return <Highlight size="sm" className={look} highlight={e.details}>{near(text, e.details)}</Highlight>;
  if (end) return <Text size="sm" className={look}>{near(text, [], true)}</Text>;
  if (!text.trim()) return <Text size="sm" c="dimmed" fs="italic">{t("Nothing")}</Text>;
  return (
    <Spoiler maxHeight={110} showLabel={t("Show all of it")} hideLabel={t("Show less")} styles={{ control: { fontSize: "var(--mantine-font-size-sm)" } }}>
      <Text size="sm" className={look}>{text}</Text>
    </Spoiler>
  );
}
