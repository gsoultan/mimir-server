import { Button, CopyButton, Text } from "@mantine/core";
import { IconFileText, IconLock, IconMapSearch, IconMessageQuestion, IconPlugConnectedX, IconWifiOff, type Icon } from "@tabler/icons-react";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { locale, t } from "../../i18n";
import { Acts, GoLine, Lines, Page, Pane, Side } from "../kit";
import { ButtonLink } from "../links";

// The pages for when something is in the way: no internet, no such page,
// not for this account, and something that broke. Each says what happened
// in plain words and what can be done now.

function Picture({ icon: I }: { icon: Icon }) {
  return <div className="k-box grid min-h-40 place-items-center" aria-hidden><I size={72} stroke={1.4} /></div>;
}

function Frame({ title, intro, icon, acts, aside, children }: { title: string; intro: string; icon: Icon; acts: ReactNode; aside?: ReactNode; children?: ReactNode }) {
  return (
    <div className="mx-auto w-full max-w-6xl p-4 sm:p-8">
      <Page title={title} intro={intro}>
        <Side min={320}>
          <Pane grow={1.4} label={title} end={<Acts>{acts}</Acts>}>
            <Picture icon={icon} />
            {children}
          </Pane>
          {aside}
        </Side>
      </Page>
    </div>
  );
}

export function Broken({ error, onAgain, onHome }: { error: string; onAgain: () => void; onHome: () => void }) {
  const when = new Date().toLocaleString(locale, { day: "numeric", month: "long", year: "numeric", hour: "2-digit", minute: "2-digit" });
  const report = `${t("Page")}: ${location.pathname}\n${t("Time")}: ${when}\n${t("What it said")}: ${error}`;
  return (
    <Frame title={t("Something went wrong on this page")} intro={t("It is not your fault, and your data is safe.")} icon={IconPlugConnectedX}
      acts={<><Button onClick={onAgain}>{t("Try again")}</Button><Button component={Link} to="/" variant="default" onClick={onHome}>{t("Go home")}</Button></>}
      aside={
        <Pane title={t("If it happens again")} intro={t("Send this to the person who looks after mimir. It helps them find the reason.")}
          end={<Acts>
            <CopyButton value={report}>{({ copied, copy }) => <Button variant="default" onClick={copy}>{copied ? t("Copied") : t("Copy it")}</Button>}</CopyButton>
            <Button component="a" variant="default" href="https://github.com/gsoultan/mimir-server/issues/new" target="_blank" rel="noreferrer">{t("Report a problem")}</Button>
          </Acts>}>
          <pre className="k-box m-0 whitespace-pre-wrap break-words font-mono text-sm">{report}</pre>
        </Pane>
      } />
  );
}

export function NotYours({ error, onHome }: { error: string; onHome: () => void }) {
  return (
    <Frame title={t("This page isn't for your account")} intro={error} icon={IconLock}
      acts={<><Button component={Link} to="/" onClick={onHome}>{t("Go home")}</Button><ButtonLink variant="default" to="/sign-in">{t("Sign in as someone else")}</ButtonLink></>}
      aside={
        <Pane title={t("What you can do")}>
          <Lines>
            <GoLine icon={<IconMessageQuestion size={20} />} title={t("Ask models")} text={t("Every model that is shared with you")} to={{ to: "/try" }} />
            <GoLine icon={<IconFileText size={20} />} title={t("Ask documents")} text={t("The ones your team added")} to={{ to: "/documents" }} />
          </Lines>
          <Text size="sm" c="dimmed">{t("Need this page? Ask the person who looks after mimir in your team.")}</Text>
        </Pane>
      } />
  );
}

export function Offline({ onAgain }: { onAgain: () => void }) {
  return (
    <Frame title={t("You're offline")} intro={t("mimir needs the server for this page. Models saved on this device still answer.")} icon={IconWifiOff}
      acts={<><ButtonLink to="/device">{t("Models on this device")}</ButtonLink><Button variant="default" onClick={onAgain}>{t("Try again")}</Button></>} />
  );
}

export function NoPage() {
  return (
    <Frame title={t("That page isn't here")} intro={t("Nothing is at this address. It may have been deleted, or the link has a typing mistake.")} icon={IconMapSearch}
      acts={<><ButtonLink to="/">{t("Go home")}</ButtonLink><ButtonLink variant="default" to="/find">{t("Look for it")}</ButtonLink></>} />
  );
}
