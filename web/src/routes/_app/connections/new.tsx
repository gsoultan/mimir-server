import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Stack, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconFileSpreadsheet } from "@tabler/icons-react";
import { useQueryClient } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";

import { message } from "../../../api/client";
import { ConnectionService } from "../../../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries } from "../../../api/queries";
import { ConnectionFields, filled, kindOf, kinds, noFields, settingsOf, suggestName, TestResult, type Fields, type Kind } from "../../../components/Connections";
import { ConnectionsFrame } from "../../../components/data/ConnectionsFrame";
import { Acts, Entry, GoLine, Note, Pane, Side } from "../../../components/kit";
import { t } from "../../../i18n";

const offered = kinds.filter((k) => k.kind !== "sqlite");

export const Route = createFileRoute("/_app/connections/new")({
  validateSearch: z.object({ kind: z.enum(["postgres", "mysql", "r2", "s3", "other", "webapi"]).optional() }),
  component: AddConnection,
});

// AddConnection: what to connect on the left, only the fields that kind
// needs on the right, tried before it is saved.
function AddConnection() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const kind: Kind = Route.useSearch().kind ?? "postgres";
  const [fields, setFields] = useState<Fields>(noFields);
  const [secret, setSecret] = useState("");
  const [name, setName] = useState("");
  const [path, setPath] = useState("");
  const test = useMutation(ConnectionService.method.testConnection);
  const create = useMutation(ConnectionService.method.createConnection, {
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: allConnectionQueries });
      notifications.show({ message: t("{name} is saved. Pick it wherever you read data.", { name: res.connection?.name }) });
      navigate({ to: "/connections/$id", params: { id: res.connection!.id } });
    },
  });
  const pick = (k: Kind) => { setFields(noFields); setSecret(""); test.reset(); create.reset(); navigate({ to: "/connections/new", search: { kind: k as never }, replace: true }); };
  const ready = filled(kind, fields, secret, false);
  const named = name.trim() || suggestName(kind, fields);
  const k = kindOf(kind);
  return (
    <ConnectionsFrame now="new">
      <Side min={340}>
        <Pane title={t("What to connect")} grow={1} end={<Note tone="tip">{t("Not here? Save your data as a .csv or .xlsx file, and add that.")}</Note>}>
          <div role="radiogroup" aria-label={t("What to connect")} className="k-lines">
            {offered.map((o) => <Entry key={o.kind} on={o.kind === kind} onPick={() => pick(o.kind)} icon={<o.icon size={20} />} title={o.label} text={o.hint} />)}
            <GoLine icon={<IconFileSpreadsheet size={20} />} title={t("A file on your computer")} text={t("It needs no connection.")} to={{ to: "/models/teach" }} />
          </div>
        </Pane>
        <Pane grow={1.2} title={k.label} intro={k.hint}
          end={<Acts>
            <Button disabled={!ready} loading={test.isPending} onClick={() => test.mutate({ kind, settings: settingsOf(fields, kind), secret, path })}>{t("Test it")}</Button>
            <Button variant="default" disabled={!ready || !named} loading={create.isPending} onClick={() => create.mutate({ name: named, kind, settings: settingsOf(fields, kind), secret })}>{t("Save connection")}</Button>
          </Acts>}>
          <Stack gap="sm">
            {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
            <TextInput label={t("Name")} description={t("What people see when they pick it.")} placeholder={suggestName(kind, fields) || k.label} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
            <ConnectionFields key={kind} kind={kind} fields={fields} onFields={(f) => { setFields(f); test.reset(); }} secret={secret} onSecret={(s) => { setSecret(s); test.reset(); }} />
            {kind === "webapi" && <TextInput label={t("Path to try")} description={t("Added to the address, like /orders?limit=5.")} placeholder="/orders?limit=5" value={path} onChange={(e) => { setPath(e.currentTarget.value); test.reset(); }} classNames={{ input: "font-mono" }} />}
            {kind !== "webapi" && k.group === "storage" && <TextInput label={t("Folder to look in")} description={t("Optional. Empty looks in the whole bucket.")} placeholder="harvest/2026/" value={path} onChange={(e) => { setPath(e.currentTarget.value); test.reset(); }} />}
            {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
            {test.data && <TestResult res={test.data} />}
          </Stack>
        </Pane>
      </Side>
    </ConnectionsFrame>
  );
}
