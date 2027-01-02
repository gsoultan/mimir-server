import { Group, Text, Title, UnstyledButton } from "@mantine/core";
import { IconDatabase, IconLanguage, IconLayoutGrid, IconMessageQuestion } from "@tabler/icons-react";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { lang, languages, setLang, t } from "../i18n";
import { Line, Lines, Note, Pane, Side } from "./kit";
import { ButtonLink } from "./links";

// The sign-in and setup screens: mimir's name on top, the form in a card,
// and what mimir is in a card beside it (under it on a phone).
// owner is for setting up a new server, where the reader becomes its owner.
export function AuthCard({ title, intro, wide, owner, children }: { title: string; intro?: string; wide?: boolean; owner?: boolean; children: ReactNode }) {
  return (
    <div className="min-h-dvh bg-[var(--mantine-color-body)]">
      <div className="mx-auto flex w-full max-w-6xl flex-col gap-6 px-4 py-6 sm:px-8 sm:py-10">
        <Link to="/sign-in" className="flex items-center gap-3 self-start text-inherit no-underline" aria-label="mimir">
          <img src="/icon.svg" alt="" width={32} height={32} className="rounded-lg" />
          <Text fw={750} ff="var(--font-display)" fz={22}>mimir</Text>
        </Link>
        <header>
          <Title order={1}>{title}</Title>
          {intro && <Text c="dimmed" mt={6}>{intro}</Text>}
        </header>
        <Side min={wide ? 420 : 340}>
          <Pane grow={wide ? 1.6 : 1.1} label={title}>
            <div className="auth-in">{children}</div>
            <Languages />
          </Pane>
          <Story owner={owner} />
        </Side>
      </div>
    </div>
  );
}

// Story says what mimir is, for someone who hasn't used it before.
function Story({ owner }: { owner?: boolean }) {
  return (
    <Pane grow={1} title={t("What is mimir?")} intro={t("It learns from your examples and answers new questions. It runs on your own server, so your data stays with you.")}
      end={<ButtonLink variant="default" to="/device">{t("Use a saved model, without internet")}</ButtonLink>}>
      <Lines>
        <Line icon={<IconDatabase size={20} />} title={t("You bring examples")} text={t("Lists, photos or text")} />
        <Line icon={<IconLayoutGrid size={20} />} title={t("mimir learns from them")} text={t("In 8 small steps")} />
        <Line icon={<IconMessageQuestion size={20} />} title={t("You ask for a new one")} text={t("And see why it says so")} />
      </Lines>
      <Note tone="tip">{owner ? t("You become this server's owner. You can add your team afterwards, under People.") : t("No account yet? Ask the person who looks after mimir in your team.")}</Note>
    </Pane>
  );
}

// Languages lets people pick theirs before they sign in.
function Languages() {
  return (
    <Group gap="xs" c="dimmed" aria-label={t("Language")} role="group">
      <IconLanguage size={16} aria-hidden />
      {languages.map((l, i) => (
        <Group key={l.value} gap="xs">
          {i > 0 && <Text size="sm" aria-hidden>·</Text>}
          <UnstyledButton onClick={() => setLang(l.value)} lang={l.value} aria-pressed={lang === l.value}
            className="text-sm" fw={lang === l.value ? 700 : 400} c={lang === l.value ? "var(--mantine-color-text)" : "dimmed"}>{l.label}</UnstyledButton>
        </Group>
      ))}
    </Group>
  );
}
