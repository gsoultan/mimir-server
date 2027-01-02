import { Alert, Button, Loader, Select, Stack, Text, Textarea } from "@mantine/core";
import { Dropzone, type FileWithPath } from "@mantine/dropzone";
import { IconAlertCircle, IconDatabase, IconFile, IconFolder, IconPencil, IconPlus, IconSparkles, IconUpload } from "@tabler/icons-react";
import { useMutation } from "@connectrpc/connect-query";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { message } from "../../api/client";
import { ConnectionService } from "../../api/gen/mimir/v1/connection_pb";
import { DatasetKind, DatasetService } from "../../api/gen/mimir/v1/training_pb";
import { whoAmI } from "../../api/queries";
import { ConnectionPicker } from "../Connections";
import { QueryEditor } from "../QueryBuilder";

import type { Dataset } from "../../api/gen/mimir/v1/training_pb";
import { locale, t } from "../../i18n";
import { parse, type Parsed } from "../../lib/csv";
import { bytes } from "../../lib/format";
import { amount, guess, lines, pairsOf, type Pair } from "../../lib/writing";
import { Acts, Lines, Note, Pane, Pick, Side } from "../kit";

const MaxText = 64 * 1024 * 1024;

// Where the writing comes from: a file, a database, typed here, or saved
// earlier.
export type From = "file" | "type" | "saved" | "try" | "database";
// Writing is what was added: its name and the bytes the server reads.
export type Writing = { name: string; bytes: Uint8Array; n: number; chats: boolean };

// A few neutral questions with answers, to try it all with.
const samples = (): Pair[] => [
  [t("How do I change my password?"), t("Open Settings, then Security, and choose Change password.")],
  [t("I forgot my password. What now?"), t("Choose “Forgot password” where you sign in. We send you a link by email.")],
  [t("When are you open?"), t("We are open from 9 to 5, Monday to Friday.")],
  [t("Can I talk to a person?"), t("Of course. Leave your number here and someone calls you back today.")],
  [t("How long does it take?"), t("Most things are done within two working days.")],
  [t("Where can I see what I ordered?"), t("Open your account and choose Orders. The newest one is on top.")],
  [t("How do I send something back?"), t("Open the order and choose Send back. Print the label and bring it to the post office.")],
  [t("Can I change my order?"), t("Yes, until it leaves us. Open the order and choose Change.")],
  [t("How do I pay?"), t("By card or by bank transfer. Pick one at the end of your order.")],
  [t("Can I get an invoice?"), t("It is in the email we sent you, and in your account under Orders.")],
  [t("Is my data safe with you?"), t("Yes. It stays on our own server, and only our team can see it.")],
  [t("How do I close my account?"), t("Open Settings, then Account, and choose Close account. We are sorry to see you go.")],
].map(([ask, answer]) => ({ ask: ask!, answer: answer! }));

// AddWriting is the first step of a language model: where the text is, and
// the text itself. It tells onWriting what was added, undefined while there
// is nothing yet.
export function AddWriting({ saved, from, onFrom, existing, onExisting, writing, onWriting }: {
  saved: Dataset[]; from: From; onFrom: (f: From) => void; existing: string; onExisting: (id: string) => void; writing?: Writing; onWriting: (w?: Writing) => void;
}) {
  const { data: me } = useQuery(whoAmI);
  const canConnect = !!me?.permissions.includes("databases.query");
  const pick = (f: From) => { onFrom(f); if (f === "try") onWriting(made(t("Example questions"), samples())); else onWriting(undefined); };
  return (
    <Side>
      <div role="radiogroup" aria-label={t("Where is your text now?")} className="k-lines" style={{ "--k-grow": 0.85 } as React.CSSProperties}>
        <Pick on={from === "file"} onPick={() => pick("file")} icon={<IconFile />} title={t("A file on my computer")} text={t("A table as CSV, plain text, or chats as JSON Lines")} />
        {canConnect && <Pick on={from === "database"} onPick={() => pick("database")} icon={<IconDatabase />} title={t("A database")} text={t("Questions and answers from a table")} />}
        <Pick on={from === "type"} onPick={() => pick("type")} icon={<IconPencil />} title={t("I will type it here")} text={t("A good way to begin with a few")} />
        <Pick on={from === "saved"} onPick={() => pick("saved")} disabled={saved.length === 0} icon={<IconFolder />} title={t("Text I used before")} text={saved.length ? t("It is still in mimir") : t("There is none in mimir yet")} />
        <Pick on={from === "try"} onPick={() => pick("try")} icon={<IconSparkles />} title={t("I just want to try")} text={t("With a few example questions")} />
      </div>
      {from === "file" ? <FromFile writing={writing} onWriting={onWriting} />
        : from === "database" ? <FromDatabase writing={writing} onWriting={onWriting} />
        : from === "type" ? <Typed onWriting={onWriting} />
        : from === "saved" ? (
          <Pane title={t("Text I used before")} grow={1.15}>
            <Select label={t("Which one?")} searchable data={saved.map((d) => ({ value: d.id, label: `${d.name} · ${examples(Number(d.rows))}` }))} value={existing || null} onChange={(v) => v && onExisting(v)} allowDeselect={false} />
            <Note tone="good">{t("It is used as it is now, with what you fixed in it before.")}</Note>
          </Pane>
        ) : (
          <Pane title={t("A few example questions")} intro={t("Enough to see how it works. They are too few to make a model good.")} grow={1.15}>
            <div className="k-talk">{samples().slice(0, 2).map((p) => <div key={p.ask} className="contents"><p>{p.ask}</p><p data-me>{p.answer}</p></div>)}</div>
            <Note tone="good">{t("Ready. You can't break anything.")}</Note>
          </Pane>
        )}
    </Side>
  );
}

const examples = (n: number) => n === 1 ? t("1 example") : t("{n} examples", { n: n.toLocaleString(locale) });
const made = (name: string, pairs: Pair[]): Writing | undefined => {
  const text = lines(pairs);
  return text ? { name, bytes: new TextEncoder().encode(text), n: text.split("\n").length, chats: true } : undefined;
};

function FromFile({ writing, onWriting }: { writing?: Writing; onWriting: (w?: Writing) => void }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [table, setTable] = useState<{ name: string; data: Parsed; ask: string; answer: string }>();
  const use = (x: { name: string; data: Parsed; ask: string; answer: string }) => { setTable(x); onWriting(made(x.name, pairsOf(x.data, x.ask, x.answer))); };
  const take = async (files: FileWithPath[]) => {
    const f = files[0];
    if (!f) return;
    if (f.size > MaxText) { setError(t("That file is {size}; writing up to 64 MB works here.", { size: bytes(f.size) })); return; }
    setError(""); setBusy(true); setTable(undefined);
    try {
      const b = new Uint8Array(await f.arrayBuffer());
      const text = new TextDecoder().decode(b);
      if (/\.csv$/i.test(f.name)) {
        const data = parse(text);
        if (data.columns.length < 2 || !data.rows.length) { onWriting(undefined); setError(t("This table needs two columns: one with the questions and one with the answers.")); return; }
        use({ name: f.name.replace(/\.csv$/i, ""), data, ...guess(data) });
      } else {
        const { chats, n } = amount(text);
        onWriting({ name: f.name, bytes: b, n, chats });
      }
    } finally { setBusy(false); }
  };
  return (
    <Pane title={t("Add your file")} intro={t("Drag it here, or choose it from your computer.")} grow={1.15}>
      <Dropzone onDrop={take} onReject={() => setError(t("Pick one .csv, .txt, .md or .jsonl file."))} maxFiles={1} multiple={false}
        accept={["text/csv", "text/plain", "text/markdown", "application/json", "application/x-ndjson", ".csv", ".txt", ".md", ".jsonl", ".json"]} radius="md" aria-label={t("Add your file")}>
        <Stack align="center" gap={8} py="lg" className="pointer-events-none" ta="center">
          <span className="k-icon" data-big style={{ borderRadius: 99 }}>{busy ? <Loader size={22} color="currentColor" /> : <IconUpload />}</span>
          <Text fw={700} fz={18} className="break-words max-w-full">{writing ? writing.name : t("Drop your file here")}</Text>
          <Text fz={15} c="dimmed">{writing ? t("Click to choose another one") : t("or click to choose one")}</Text>
          <Text fz={14} c="dimmed">{t("Up to 64 MB. It stays on your own mimir server.")}</Text>
        </Stack>
      </Dropzone>
      {table && (
        <div className="k-grid" style={{ "--k-min": "180px" } as React.CSSProperties}>
          <Select label={t("The column with the question")} data={table.data.columns.filter((c) => c)} value={table.ask} allowDeselect={false} onChange={(v) => v && use({ ...table, ask: v })} />
          <Select label={t("The column with the answer")} data={table.data.columns.filter((c) => c)} value={table.answer} allowDeselect={false} onChange={(v) => v && use({ ...table, answer: v })} />
        </div>
      )}
      {error ? <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>
        : table && table.ask === table.answer ? <Note tone="look">{t("Pick two different columns.")}</Note>
        : writing ? <Note tone="good" title={writing.chats ? (writing.n === 1 ? t("1 example found.") : t("{n} examples found.", { n: writing.n.toLocaleString(locale) })) : (writing.n === 1 ? t("1 paragraph found.") : t("{n} paragraphs found.", { n: writing.n.toLocaleString(locale) }))}>{t("mimir looks at all of it in the next step.")}</Note>
        : table ? <Note tone="look">{t("No row has both a question and an answer in these two columns.")}</Note>
        : <Note title={t("Nothing added yet.")}>{t("Choose a file to go on.")}</Note>}
    </Pane>
  );
}

// Typed takes a few questions with their answers, typed one after another.
function Typed({ onWriting }: { onWriting: (w?: Writing) => void }) {
  const [pairs, setPairs] = useState<Pair[]>([{ ask: "", answer: "" }, { ask: "", answer: "" }]);
  const set = (next: Pair[]) => { setPairs(next); onWriting(made(t("Typed questions"), next)); };
  const full = pairs.filter((p) => p.ask.trim() && p.answer.trim()).length;
  return (
    <Pane title={t("Type questions with a good answer")} intro={t("Write each answer the way you want mimir to write it.")} grow={1.15}>
      <Lines>
        {pairs.map((p, i) => (
          <div key={i} className="k-box">
            <Textarea autosize minRows={1} maxRows={6} label={t("Question {n}", { n: i + 1 })} value={p.ask} onChange={(e) => set(pairs.map((x, j) => j === i ? { ...x, ask: e.currentTarget.value } : x))} />
            <Textarea autosize minRows={2} maxRows={10} label={t("Your best answer")} value={p.answer} onChange={(e) => set(pairs.map((x, j) => j === i ? { ...x, answer: e.currentTarget.value } : x))} />
          </div>
        ))}
      </Lines>
      <Acts><Button variant="default" leftSection={<IconPlus size={18} />} onClick={() => set([...pairs, { ask: "", answer: "" }])}>{t("Add one more")}</Button></Acts>
      <Note tone={full >= 10 ? "good" : "tip"}>{full >= 10 ? t("{n} examples. That is a start; more make it better.", { n: full }) : t("{n} ready. Write at least 10, so mimir can keep some for the test.", { n: full })}</Note>
    </Pane>
  );
}

// MaxRows is how many rows of a query are read as examples.
const MaxRows = 200_000;

// FromDatabase takes questions and answers from the rows of a query, made
// in the same query window as everywhere else. mimir keeps the rows as
// data of its own, then reads them here in pages.
function FromDatabase({ writing, onWriting }: { writing?: Writing; onWriting: (w?: Writing) => void }) {
  const [connId, setConnId] = useState("");
  const [query, setQuery] = useState("");
  const [cols, setCols] = useState<{ columns: string[]; ask: string; answer: string }>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const preview = useMutation(ConnectionService.method.previewQuery);
  const create = useMutation(DatasetService.method.createDataset);
  const rows = useMutation(DatasetService.method.listDatasetRows);
  const look = async (q: string) => {
    setQuery(q); setCols(undefined); onWriting(undefined); setError("");
    if (!q.trim()) return;
    try {
      const res = await preview.mutateAsync({ connectionId: connId, query: q });
      const data: Parsed = { columns: res.columns.map((c) => c.name), rows: res.sample.map((r) => r.values) };
      setCols({ columns: data.columns, ...guess(data) });
    } catch (e) { setError(message(e)); }
  };
  const read = async () => {
    if (!cols) return;
    setBusy(true); setError("");
    try {
      const made1 = await create.mutateAsync({ name: t("Questions from the database"), kind: DatasetKind.TABLE, connection: { connectionId: connId }, query, target: cols.answer });
      const id = made1.dataset?.id ?? "";
      const all: string[][] = [];
      let columns: string[] = [];
      for (let offset = 0; offset < MaxRows; offset += 200) {
        const page = await rows.mutateAsync({ id, offset: BigInt(offset), limit: 200n });
        columns = page.columns;
        all.push(...page.rows.map((r) => r.values));
        if (page.rows.length < 200) break;
      }
      onWriting(made(t("Questions from the database"), pairsOf({ columns, rows: all }, cols.ask, cols.answer)));
    } catch (e) { setError(message(e)); } finally { setBusy(false); }
  };
  return (
    <Pane title={t("A database")} intro={t("Pick the table with the questions and the answers. mimir only reads it.")} grow={1.15}>
      <ConnectionPicker only={["database"]} value={connId} onChange={(id) => { setConnId(id); setQuery(""); setCols(undefined); onWriting(undefined); }} />
      {connId && <QueryEditor connectionId={connId} label={t("Where the questions come from")} query={query} onQuery={(q) => void look(q)} stacked />}
      {cols && (
        <div className="k-grid" style={{ "--k-min": "180px" } as React.CSSProperties}>
          <Select label={t("The column with the question")} data={cols.columns.filter((c) => c)} value={cols.ask || null} allowDeselect={false} onChange={(v) => { if (v) { setCols({ ...cols, ask: v }); onWriting(undefined); } }} />
          <Select label={t("The column with the answer")} data={cols.columns.filter((c) => c)} value={cols.answer || null} allowDeselect={false} onChange={(v) => { if (v) { setCols({ ...cols, answer: v }); onWriting(undefined); } }} />
        </div>
      )}
      {cols && !writing && <Acts><Button loading={busy} disabled={!cols.ask || cols.ask === cols.answer} onClick={() => void read()}>{t("Read the rows")}</Button></Acts>}
      {error ? <Alert color="red" icon={<IconAlertCircle />}>{error}</Alert>
        : cols && cols.ask === cols.answer ? <Note tone="look">{t("Pick two different columns.")}</Note>
        : writing ? <Note tone="good" title={writing.n === 1 ? t("1 example found.") : t("{n} examples found.", { n: writing.n.toLocaleString(locale) })}>{t("mimir looks at all of it in the next step.")}</Note>
        : preview.isPending ? <Note>{t("Reading the first rows…")}</Note>
        : !cols ? <Note title={t("Nothing added yet.")}>{t("Pick the rows to go on.")}</Note> : null}
    </Pane>
  );
}
