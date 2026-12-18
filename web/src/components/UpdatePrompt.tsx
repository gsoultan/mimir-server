import { Button, Group, Paper, Text } from "@mantine/core";
import { useIsMutating } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { useEffect } from "react";
import { useRegisterSW } from "virtual:pwa-register/react";
import { t } from "../i18n";

// How often an open tab asks the server for a newer version. The check
// fetches only sw.js, which the server sends uncached, so it is cheap.
const checkEvery = 60_000;

let checking = false;

// watch looks for a new version every minute, and whenever the tab comes
// back into view, so an open tab picks up a release within a minute.
function watch(r: ServiceWorkerRegistration) {
  if (checking) return;
  checking = true;
  const check = () => {
    if (navigator.onLine && !r.installing) r.update().catch(() => {});
  };
  setInterval(check, checkEvery);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") check();
  });
}

// busy says whether switching to the new version now would lose something:
// a field being typed in, an open dialog, or a save still on its way.
function busy(saving: boolean): boolean {
  if (saving) return true;
  const el = document.activeElement;
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement) return true;
  if (el instanceof HTMLElement && el.isContentEditable) return true;
  return document.querySelector('[role="dialog"]') !== null;
}

// UpdatePrompt switches to a new version of the app as soon as it is out.
// It does so straight away when nothing is in progress; otherwise it waits
// for the next page change, or for the tab to be hidden, so nobody loses
// what they were typing. Until then a note offers to update now.
export function UpdatePrompt() {
  const router = useRouter();
  const saving = useIsMutating() > 0;
  const {
    needRefresh: [needRefresh],
    updateServiceWorker,
  } = useRegisterSW({
    onRegisteredSW(_url, r) {
      if (r) watch(r);
    },
  });

  useEffect(() => {
    if (!needRefresh) return;
    const apply = () => void updateServiceWorker(true);
    if (document.visibilityState === "hidden" || !busy(saving)) {
      apply();
      return;
    }
    const stop = router.subscribe("onResolved", apply);
    const onHide = () => {
      if (document.visibilityState === "hidden") apply();
    };
    document.addEventListener("visibilitychange", onHide);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onHide);
    };
  }, [needRefresh, saving, router, updateServiceWorker]);

  if (!needRefresh) return null;
  return (
    <Paper withBorder shadow="md" p="md" className="fixed right-4 bottom-20 z-50 sm:bottom-4" role="status">
      <Group gap="sm">
        <Text size="sm">{t("A new version of mimir is ready. It opens when you leave this page.")}</Text>
        <Button size="xs" onClick={() => updateServiceWorker(true)}>{t("Update now")}</Button>
      </Group>
    </Paper>
  );
}
