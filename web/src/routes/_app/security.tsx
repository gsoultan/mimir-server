import { timestampDate } from "@bufbuild/protobuf/wkt";
import { useMutation } from "@connectrpc/connect-query";
import { Alert, Anchor, Badge, Button, Card, Code, CopyButton, Group, Modal, NativeSelect, PasswordInput, PinInput, SimpleGrid, Stack, Text, TextInput, Title, useMantineColorScheme } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import { notifications } from "@mantine/notifications";
import { IconAlertCircle, IconCheck, IconDeviceLaptop, IconDeviceMobile } from "@tabler/icons-react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import QRCode from "qrcode";
import { useEffect, useState } from "react";

import { message } from "../../api/client";
import { AuthService, type Session } from "../../api/gen/mimir/v1/access_pb";
import { allAuthQueries, listSessions, whoAmI } from "../../api/queries";
import { ChangePasswordModal } from "../../components/ChangePasswordModal";
import { Acts, Facts, Page, Pane, Pick, Side, Tag } from "../../components/kit";
import { ButtonLink } from "../../components/links";
import { roles } from "../../lib/roles";
import { ago } from "../../lib/format";
import { lang, languages, setLang, t, type Lang } from "../../i18n";

export const Route = createFileRoute("/_app/security")({
  loader: ({ context }) => context.queryClient.ensureQueryData(listSessions),
  component: Security,
});

// Security is Your account: who you are, how mimir looks for you, your
// password, the code from your phone and where you are signed in.
function Security() {
  const { data: me } = useSuspenseQuery(whoAmI);
  const queryClient = useQueryClient();
  const [setting, setup] = useDisclosure();
  const [turningOff, off] = useDisclosure();
  const [changing, change] = useDisclosure();
  const { colorScheme, setColorScheme } = useMantineColorScheme();
  const on = me.user?.twoFactor ?? false;
  const role = roles.find((r) => r.value === me.user?.access?.role)?.label;
  const signOut = useMutation(AuthService.method.signOut, {
    onSuccess: () => { queryClient.clear(); location.assign("/sign-in"); },
  });
  const looks = [
    { value: "light" as const, label: t("Light") },
    { value: "dark" as const, label: t("Dark") },
    { value: "auto" as const, label: t("Same as my device") },
  ];
  return (
    <Page title={t("Your account")} intro={t("How mimir looks for you, and how you sign in.")}
      actions={<Button variant="default" loading={signOut.isPending} onClick={() => signOut.mutate({})}>{t("Sign out")}</Button>}>
      {me.mustSetUpTwoFactor && (
        <Alert color="yellow" icon={<IconAlertCircle />} title={t("Two-step verification is required here")}>{t("An admin asks everyone with your role to use it. Set it up below; the rest of mimir unlocks right after.")}</Alert>
      )}
      <Side min={320}>
        <Pane title={t("You")} end={<Acts>
          {me.permissions.includes("users.read") && <ButtonLink variant="default" to="/users">{t("People in your team")}</ButtonLink>}
          <ButtonLink variant="default" to="/device">{t("Models on this device")}</ButtonLink>
          <ButtonLink variant="default" to="/about">{t("About mimir")}</ButtonLink>
        </Acts>}>
          <Facts min={140} items={[
            [t("Name"), <span key="n" className="break-words">{me.user?.name}</span>],
            [t("Email"), <span key="e" className="break-all">{me.user?.email}</span>],
            role ? [t("You are"), role] : null,
            me.user?.teamName ? [t("Team"), me.user.teamName] : null,
          ]} />
        </Pane>
        <Pane title={t("How it looks")}>
          <div role="radiogroup" aria-label={t("How it looks")} className="k-lines">
            {looks.map((l) => <Pick key={l.value} on={colorScheme === l.value} onPick={() => setColorScheme(l.value)} title={l.label} />)}
          </div>
          <NativeSelect label={t("Language")} value={lang} onChange={(e) => setLang(e.currentTarget.value as Lang)} data={languages} />
        </Pane>
      </Side>
      <Side min={320}>
        <Pane title={t("Password")} intro={t("A new password signs you out on your other devices.")} end={<Button variant="light" onClick={change.open}>{t("Change password")}</Button>} />
        <Pane title={t("Two-step verification")} actions={on ? <Tag tone="good">{t("On")}</Tag> : <Tag>{t("Off")}</Tag>}
          intro={on
            ? t("Signing in takes your password and a six-digit code from your authenticator app. A stolen password alone can't get in.")
            : t("Add a six-digit code from an authenticator app (Google Authenticator, Authy, 1Password, Microsoft Authenticator) to every sign-in.")}
          end={on ? <Button color="red" variant="light" onClick={off.open}>{t("Turn off")}</Button> : <Button onClick={setup.open}>{t("Turn on")}</Button>} />
      </Side>
      <Sessions currentId={me.sessionId} />
      <SetupModal key={setting ? "open" : "closed"} opened={setting} onClose={setup.close} />
      <TurnOffModal opened={turningOff} onClose={off.close} />
      <ChangePasswordModal opened={changing} onClose={change.close} />
    </Page>
  );
}

// Setting up: password, scan, code, then the recovery codes once.
function SetupModal({ opened, onClose }: { opened: boolean; onClose: () => void }) {
  const queryClient = useQueryClient();
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [qr, setQr] = useState("");
  const start = useMutation(AuthService.method.startTwoFactor);
  const enable = useMutation(AuthService.method.enableTwoFactor, {
    onSuccess: () => queryClient.invalidateQueries({ queryKey: allAuthQueries }),
  });
  const url = start.data?.otpauthUrl;
  useEffect(() => {
    if (!url) return;
    QRCode.toDataURL(url, { margin: 1, width: 220 }).then(setQr).catch(() => setQr(""));
  }, [url]);
  const codes = enable.data?.recoveryCodes;
  const finish = () => { onClose(); notifications.show({ color: "teal", message: t("Two-step verification is on. Other devices were signed out.") }); };

  return (
    <Modal opened={opened} onClose={codes ? finish : onClose} title={codes ? t("Save your recovery codes") : t("Turn on two-step verification")} centered size="md" closeOnClickOutside={!codes}>
      {codes ? (
        <Stack>
          <Alert color="yellow" icon={<IconAlertCircle />}>{t("If you lose your phone, one of these codes gets you in. Each works once. Keep them somewhere safe; they won't be shown again.")}</Alert>
          <SimpleGrid cols={2} spacing="xs">
            {codes.map((c) => <Code key={c} fz="md" p="xs" ta="center">{c}</Code>)}
          </SimpleGrid>
          <Group justify="space-between">
            <CopyButton value={codes.join("\n")}>
              {({ copied, copy }) => <Button variant="default" leftSection={copied ? <IconCheck size={16} /> : undefined} onClick={copy}>{copied ? t("Copied") : t("Copy all")}</Button>}
            </CopyButton>
            <Button onClick={finish}>{t("I saved them")}</Button>
          </Group>
        </Stack>
      ) : !start.data ? (
        <form onSubmit={(e) => { e.preventDefault(); start.mutate({ password }); }}>
          <Stack>
            <Text size="sm" c="dimmed">{t("First, confirm it's you.")}</Text>
            <PasswordInput label={t("Your password")} autoComplete="current-password" required value={password} onChange={(e) => setPassword(e.currentTarget.value)} data-autofocus />
            {start.error && <Alert color="red" icon={<IconAlertCircle />}>{message(start.error)}</Alert>}
            <Button type="submit" loading={start.isPending}>{t("Continue")}</Button>
          </Stack>
        </form>
      ) : (
        <form onSubmit={(e) => { e.preventDefault(); enable.mutate({ code }); }}>
          <Stack>
            <Text size="sm"><b>1.</b>{" "}{t("Open your authenticator app and scan this code.")}</Text>
            <div className="flex justify-center">
              {qr ? <img src={qr} alt={t("QR code for your authenticator app")} width={220} height={220} className="rounded-md" /> : <div style={{ width: 220, height: 220 }} />}
            </div>
            <Text size="xs" c="dimmed" ta="center">{t("Can't scan? Type this key instead:")}{" "}<Code>{start.data.secret}</Code></Text>
            <Text size="sm"><b>2.</b>{" "}{t("Type the six digits the app shows.")}</Text>
            <PinInput length={6} type="number" oneTimeCode autoFocus value={code} onChange={setCode} aria-label={t("Six-digit code")} className="justify-center" />
            {enable.error && <Alert color="red" icon={<IconAlertCircle />}>{message(enable.error)}</Alert>}
            <Button type="submit" loading={enable.isPending} disabled={code.length < 6}>{t("Turn on")}</Button>
          </Stack>
        </form>
      )}
    </Modal>
  );
}

// Turning off takes the password and a current code, or a recovery code
// for someone who lost their phone, so a stolen cookie and password alone
// can't do it.
function TurnOffModal({ opened, onClose }: { opened: boolean; onClose: () => void }) {
  const queryClient = useQueryClient();
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [recovery, setRecovery] = useState(false);
  const disable = useMutation(AuthService.method.disableTwoFactor, {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: allAuthQueries });
      setPassword(""); setCode(""); setRecovery(false); onClose();
      notifications.show({ message: t("Two-step verification is off.") });
    },
  });
  return (
    <Modal opened={opened} onClose={onClose} title={t("Turn off two-step verification?")} centered>
      <form onSubmit={(e) => { e.preventDefault(); disable.mutate({ password, code }); }}>
        <Stack>
          <Text size="sm" c="dimmed">{t("Your password alone will sign you in again. Your recovery codes stop working.")}</Text>
          <PasswordInput label={t("Your password")} autoComplete="current-password" required value={password} onChange={(e) => setPassword(e.currentTarget.value)} data-autofocus />
          {recovery ? (
            <TextInput label={t("Recovery code")} placeholder="xxxx-xxxx-xxxx" autoComplete="one-time-code" required value={code} onChange={(e) => setCode(e.currentTarget.value)} />
          ) : (
            <Stack gap={4}>
              <Text size="sm" fw={500}>{t("Code from your authenticator app")}</Text>
              <PinInput length={6} type="number" oneTimeCode value={code} onChange={setCode} aria-label={t("Six-digit code")} />
            </Stack>
          )}
          <Anchor component="button" type="button" size="sm" ta="left" onClick={() => { setRecovery(!recovery); setCode(""); }}>
            {recovery ? t("Use the app instead") : t("Lost your phone? Use a recovery code")}
          </Anchor>
          {disable.error && <Alert color="red" icon={<IconAlertCircle />}>{message(disable.error)}</Alert>}
          <Group justify="flex-end">
            <Button variant="default" onClick={onClose}>{t("Keep it on")}</Button>
            <Button color="red" type="submit" loading={disable.isPending} disabled={!recovery && code.length < 6}>{t("Turn off")}</Button>
          </Group>
        </Stack>
      </form>
    </Modal>
  );
}

function Sessions({ currentId }: { currentId: string }) {
  const { data } = useSuspenseQuery(listSessions);
  const queryClient = useQueryClient();
  const refresh = () => queryClient.invalidateQueries({ queryKey: allAuthQueries });
  const revoke = useMutation(AuthService.method.revokeSessions, {
    onSuccess: async (res) => { await refresh(); notifications.show({ message: res.revoked === 1 ? t("Signed out on that device.") : t("Signed out on {revoked} devices.", { revoked: res.revoked }) }); },
  });
  const others = data.sessions.filter((s) => s.id !== currentId);
  const [all, setAll] = useState(false);
  // This device first, then the most recent; the rest behind a button.
  const sorted = [...data.sessions].sort((a, b) => Number(b.id === currentId) - Number(a.id === currentId));
  const shown = all ? sorted : sorted.slice(0, 5);
  return (
    <Card withBorder radius="lg" padding="lg">
      <Group justify="space-between" align="flex-start" mb="sm">
        <div>
          <Title order={3} fz="lg">{t("Where you're signed in")}</Title>
          <Text c="dimmed" size="sm" mt={4}>{t("Each browser gets its own sign-in. Sign out of any you don't recognise.")}</Text>
        </div>
        {others.length > 0 && <Button variant="default" loading={revoke.isPending} onClick={() => revoke.mutate({})}>{t("Sign out everywhere else")}</Button>}
      </Group>
      {revoke.error && <Alert color="red" icon={<IconAlertCircle />} mb="sm">{message(revoke.error)}</Alert>}
      <div className="row-list">
        {shown.map((s) => <SessionRow key={s.id} session={s} current={s.id === currentId} onRevoke={() => revoke.mutate({ id: s.id })} />)}
      </div>
      {sorted.length > 5 && (
        <Button variant="subtle" size="compact-sm" mt="sm" onClick={() => setAll(!all)}>{all ? t("Show fewer") : t("Show all {sorted}", { sorted: sorted.length })}</Button>
      )}
    </Card>
  );
}

function SessionRow({ session: s, current, onRevoke }: { session: Session; current: boolean; onRevoke: () => void }) {
  return (
    <Group justify="space-between" wrap="nowrap" className="py-2.5">
      <Group gap="sm" wrap="nowrap" className="min-w-0">
        {/iphone|ipad|android/i.test(s.device) ? <IconDeviceMobile size={22} stroke={1.6} className="shrink-0 opacity-60" /> : <IconDeviceLaptop size={22} stroke={1.6} className="shrink-0 opacity-60" />}
        <div className="min-w-0">
          <Group gap="xs">
            <Text fw={600} size="sm">{s.device}</Text>
            {current && <Badge size="xs" variant="light" color="teal">{t("This device")}</Badge>}
          </Group>
          <Text size="xs" c="dimmed">
            {s.ip && `${s.ip} · `}
            {s.lastSeenTime && t("Active {lastSeenTime}", { lastSeenTime: ago(s.lastSeenTime) })}
            {s.createTime && t(" · Signed in {n1}", { n1: timestampDate(s.createTime).toLocaleDateString() })}
          </Text>
        </div>
      </Group>
      {!current && <Button size="xs" variant="subtle" color="red" onClick={onRevoke}>{t("Sign out")}</Button>}
    </Group>
  );
}
