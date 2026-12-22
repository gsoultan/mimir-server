import { useMutation } from "@connectrpc/connect-query";
import { Alert, Button, Card, Group, Stack, Stepper, TextInput } from "@mantine/core";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle } from "@tabler/icons-react";
import { useQueryClient } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";

import { message } from "../../../api/client";
import { ConnectionService } from "../../../api/gen/mimir/v1/connection_pb";
import { allConnectionQueries } from "../../../api/queries";
import { ConnectionFields, filled, kindOf, KindTiles, noFields, settingsOf, suggestName, TestResult, type Fields, type Kind } from "../../../components/Connections";
import { Page } from "../../../components/Page";
import { t } from "../../../i18n";

export const Route = createFileRoute("/_app/connections/new")({
  component: AddConnection,
});

// AddConnection asks what to connect first, then only the fields that
// kind needs, and tries it before saving.
function AddConnection() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [step, setStep] = useState(0);
  const [kind, setKind] = useState<Kind>("postgres");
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
  const ready = filled(kind, fields, secret, false);
  const named = name.trim() || suggestName(kind, fields);
  const active = step === 0 ? 0 : test.data?.ok ? 2 : 1;
  return (
    <Page title={t("Add a connection")} crumbs={[{ label: t("Connections"), to: "/connections" }, { label: t("Add") }]}>
      <Card withBorder radius="lg" padding="xl">
        <Stepper active={active} size="sm" mb="lg">
          <Stepper.Step label={t("What to connect")} description={step > 0 ? kindOf(kind).label : undefined} />
          <Stepper.Step label={t("Details")} />
          <Stepper.Step label={t("Test and save")} />
        </Stepper>
        {step === 0 ? (
          <>
            <KindTiles value={kind} onChange={(k) => { setKind(k); setFields(noFields); setSecret(""); test.reset(); }} />
            <Group justify="flex-end" mt="xl"><Button onClick={() => setStep(1)}>{t("Next")}</Button></Group>
          </>
        ) : (
          <Stack gap="sm">
            {create.error && <Alert color="red" icon={<IconAlertCircle />}>{message(create.error)}</Alert>}
            <TextInput label={t("Name")} description={t("What people see when they pick it.")} placeholder={suggestName(kind, fields) || t("Shop database")} value={name} onChange={(e) => setName(e.currentTarget.value)} maxLength={100} />
            <ConnectionFields kind={kind} fields={fields} onFields={(f) => { setFields(f); test.reset(); }} secret={secret} onSecret={(s) => { setSecret(s); test.reset(); }} />
            {kind === "webapi" && <TextInput label={t("Path to try")} description={t("Added to the address, like /orders?limit=5.")} placeholder="/orders?limit=5" value={path} onChange={(e) => { setPath(e.currentTarget.value); test.reset(); }} classNames={{ input: "font-mono" }} />}
            {kind !== "webapi" && kindOf(kind).group === "storage" && <TextInput label={t("Folder to look in")} description={t("Optional. Empty looks in the whole bucket.")} placeholder="harvest/2026/" value={path} onChange={(e) => { setPath(e.currentTarget.value); test.reset(); }} />}
            <Group><Button variant="default" disabled={!ready} loading={test.isPending} onClick={() => test.mutate({ kind, settings: settingsOf(fields, kind), secret, path })}>{t("Test the connection")}</Button></Group>
            {test.error && <Alert color="red" icon={<IconAlertCircle />}>{message(test.error)}</Alert>}
            {test.data && <TestResult res={test.data} />}
            <Group justify="space-between" mt="md">
              <Button variant="default" onClick={() => setStep(0)}>{t("Back")}</Button>
              <Button disabled={!ready || !named} loading={create.isPending} onClick={() => create.mutate({ name: named, kind, settings: settingsOf(fields, kind), secret })}>{t("Save connection")}</Button>
            </Group>
          </Stack>
        )}
      </Card>
    </Page>
  );
}
