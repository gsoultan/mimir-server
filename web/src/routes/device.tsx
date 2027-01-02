import { Anchor, Badge, Button, Group, Progress, Stack, Text } from "@mantine/core";
import { useNetwork } from "@mantine/hooks";
import { IconArrowLeft, IconDeviceLaptop, IconRefresh, IconTrash, IconWifiOff } from "@tabler/icons-react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { z } from "zod";

import { listModels } from "../api/queries";
import { Ask, askIntro } from "../components/Ask";
import { Acts, Entry, Lines, Note, Pane, Side, Tag } from "../components/kit";
import { Page } from "../components/Page";
import * as device from "../lib/device";
import { bytes, share } from "../lib/format";
import { locale, t } from "../i18n";

// The models saved on this device. The page is outside the signed-in app
// so it opens with no network: everything on it comes from the browser.
export const Route = createFileRoute("/device")({
  validateSearch: z.object({ model: z.string().optional() }),
  component: OnThisDevice,
});

function OnThisDevice() {
  const { model: open } = Route.useSearch();
  const navigate = Route.useNavigate();
  const { online } = useNetwork();
  const saved = device.useSaved();
  // Online, the server says which saved models have a newer version.
  const server = useQuery({ ...listModels, enabled: online, retry: false });
  const [space, setSpace] = useState<{ used: number; quota: number }>();
  useEffect(() => void device.usage().then(setSpace), [saved]);
  const update = useMutation({ mutationFn: (s: device.Saved) => device.save(server.data!.models.find((m) => m.id === s.model.id)!, s.arch) });
  const signedIn = server.isSuccess;

  // The picked model, or the first one, is ready to ask beside the list.
  const asking = saved?.find((s) => s.model.id === open) ?? saved?.[0];
  const state = (s: device.Saved) => {
    const now = server.data?.models.find((m) => m.id === s.model.id);
    return { newer: !!now && now.onDevice && !device.current(s.model, now), gone: server.isSuccess && (!now || !now.onDevice) };
  };
  return (
    <div className="min-h-dvh bg-[var(--mantine-color-body)]">
      <header className="flex h-[60px] items-center justify-between gap-3 border-b border-[var(--mantine-color-default-border)] px-4">
        <Group gap="sm">
          <img src="/icon.svg" alt="" width={28} height={28} />
          <Text fw={700} ff="var(--font-display)" fz={22}>mimir</Text>
        </Group>
        {!online ? (
          <Badge color="gray" variant="light" leftSection={<IconWifiOff size={14} />}>{t("Offline")}</Badge>
        ) : (
          <Button component={Link} to="/" variant="subtle" leftSection={<IconArrowLeft size={16} />}>{signedIn ? t("Back to mimir") : t("Open mimir")}</Button>
        )}
      </header>
      <div className="mx-auto w-full max-w-6xl p-4 sm:p-8">
        <Page title={t("On this device")} intro={t("Models saved in this browser answer here, with no server and no network. What you ask them stays on this device.")}>
          {!device.supported && <Note tone="look">{t("This browser can't run models itself. Use a recent Chrome, Edge, Firefox or Safari.")}</Note>}
          {update.error && <Note tone="look">{update.error.message}</Note>}
          {saved && saved.length === 0 && (
            <Pane title={t("Nothing saved here yet")} intro={t("In Try a model, pick a model someone let run on devices and choose “On this device”. It saves the model the first time you ask it.")}>
              {online && <Button component={Link} to="/try" className="self-start">{t("Try a model")}</Button>}
            </Pane>
          )}
          {saved && saved.length > 0 && (
            <Side min={340}>
              <Pane title={t("Saved here")} end={space && space.quota > 0 ? (
                <Stack gap="xs">
                  <Group justify="space-between" gap="xs">
                    <Text fw={600} size="sm">{t("Space used by mimir in this browser")}</Text>
                    <Text size="sm" c="dimmed">{bytes(space.used)}{" "}{t("of")}{" "}{bytes(space.quota)}</Text>
                  </Group>
                  <Progress value={Math.max(share(space.used, space.quota), 1)} aria-label={t("Space used by mimir in this browser")} />
                  <Text size="xs" c="dimmed">{t("Removing a model here doesn't change it on the server.")}</Text>
                  <Anchor component="button" size="sm" c="red" className="self-start" onClick={() => void device.removeAll()}>{t("Remove everything")}</Anchor>
                </Stack>
              ) : undefined}>
                <Lines label={t("Saved here")}>
                  {saved.map((s) => {
                    const { newer, gone } = state(s);
                    return (
                      <Entry key={s.model.id} on={s.model.id === asking?.model.id} onPick={() => void navigate({ search: { model: s.model.id } })}
                        icon={<IconDeviceLaptop size={20} />} title={s.model.name}
                        text={<>{s.arch.title} · {bytes(s.bytes)}{" "}{t("· saved")}{" "}{s.saved.toLocaleDateString(locale, { day: "numeric", month: "short", year: "numeric" })}</>}
                        right={newer ? <Tag tone="look">{t("Newer version on the server")}</Tag> : gone ? <Tag>{t("No longer shared to devices")}</Tag> : undefined} />
                    );
                  })}
                </Lines>
              </Pane>
              {asking && (() => {
                const { newer } = state(asking);
                return (
                  <Pane title={asking.model.name} intro={askIntro(asking.arch)} actions={<Acts>
                    {newer && <Button variant="default" leftSection={<IconRefresh size={16} />} loading={update.isPending && update.variables?.model.id === asking.model.id} onClick={() => update.mutate(asking)}>{t("Update")}</Button>}
                    <Button variant="subtle" color="red" leftSection={<IconTrash size={16} />} onClick={() => { void device.remove(asking.model.id); void navigate({ search: {} }); }}>{t("Remove")}</Button>
                  </Acts>}>
                    <Ask
                      key={asking.model.id + asking.model.version}
                      model={asking.model}
                      arch={asking.arch}
                      answer={(q) => device.answer({ id: asking.model.id, fields: q.fields, photo: q.photo, sound: q.sound, input: q.input?.values, topK: q.topK })}
                      where={t("on this device")}
                    />
                  </Pane>
                );
              })()}
            </Side>
          )}
        </Page>
      </div>
    </div>
  );
}
