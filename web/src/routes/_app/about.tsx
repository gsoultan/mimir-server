import { timestampDate } from "@bufbuild/protobuf/wkt";
import { Anchor, Avatar, Button, CopyButton, Group, Modal, ScrollArea, Table, Text } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";
import {
  IconBolt, IconBook, IconBrandGithub, IconBug, IconCheck, IconCode, IconCopy, IconCpu, IconDatabase,
  IconExternalLink, IconFileZip, IconLock, IconMail, IconMathFunction, IconPackages, IconPlugConnected, IconSparkles, IconStack2, IconWorld, type Icon,
} from "@tabler/icons-react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import type { ReactNode } from "react";

import { getAbout, whoAmI } from "../../api/queries";
import { Acts, Box, Facts, Grid, Line, Lines, Page, Pane, Side, Tag } from "../../components/kit";
import { Updates } from "../../components/Updates";
import { details, workers } from "../../lib/about";
import { duration } from "../../lib/format";
import { locale, t } from "../../i18n";

export const Route = createFileRoute("/_app/about")({
  loader: ({ context }) => context.queryClient.ensureQueryData(getAbout),
  component: About,
});

const repo = "https://github.com/gsoultan/mimir-server";
const author = "Gembit Soultan Shirazi";
const licenseEmail = "gembit.soultan@gmail.com";

// What each mimir project the server is built on does, by its address.
const partInfo: Record<string, { name: string; what: string; icon: Icon }> = {
  "github.com/gsoultan/ferrostat": { name: "ferrostat", what: t("The machine learning engine: teaches models and gets their answers."), icon: IconMathFunction },
  "github.com/gsoultan/mimir-model": { name: "mimir-model", what: t("The model file format, so a model moves between servers and devices."), icon: IconFileZip },
  "github.com/gsoultan/stormbreaker": { name: "stormbreaker", what: t("Asks the database, and keeps its tables up to date."), icon: IconDatabase },
  "github.com/gsoultan/dbio": { name: "dbio", what: t("Speaks to PostgreSQL, MySQL and MariaDB."), icon: IconPlugConnected },
  "github.com/gsoultan/kinetio": { name: "kinetio", what: t("Runs thousands of calls at once on a few processor cores."), icon: IconBolt },
  "github.com/gsoultan/kinetio-http": { name: "kinetio-http", what: t("Answers browsers and apps over HTTP and gRPC."), icon: IconWorld },
  "github.com/gsoultan/beerus": { name: "beerus", what: t("Gives every call its limits, its log line and its errors."), icon: IconStack2 },
};

function About() {
  const { data: about } = useSuspenseQuery(getAbout);
  const { data: me } = useSuspenseQuery(whoAmI);
  const [listing, list] = useDisclosure();
  const built = about.built ? timestampDate(about.built) : undefined;
  return (
    <Page
      title={t("About mimir")}
      crumbs={[{ label: t("Your account"), to: "/security" }, { label: t("About mimir") }]}
      intro={t("What this server is, which version it runs, and who made it.")}
    >
      <Side min={340}>
        <Pane title={t("This server")} actions={about.version === "dev" ? <Tag>{t("Development build")}</Tag> : undefined}
          end={<Acts>
            <CopyButton value={details(about)} timeout={2000}>
              {({ copied, copy }) => (
                <Button variant="default" onClick={copy} leftSection={copied ? <IconCheck size={18} /> : <IconCopy size={18} />}>
                  {copied ? t("Copied") : t("Copy version details")}
                </Button>
              )}
            </CopyButton>
          </Acts>}>
          <Facts min={170} items={[
            [t("Version"), about.version],
            built ? [t("Built on"), built.toLocaleDateString(locale, { day: "numeric", month: "long", year: "numeric" })] : null,
            [t("Running for"), about.started ? duration(Math.max(0, (Date.now() - timestampDate(about.started).getTime()) / 1000)) : "–"],
            [t("Commit"), <span key="c" className="font-mono break-all">{about.commit ? `${about.commit.slice(0, 7)}${about.modified ? t(" (changed)") : ""}` : "–"}</span>],
            [t("Built with"), about.builtWith || "–"],
            [t("Database"), `PostgreSQL · schema ${about.schemaVersion}`],
            [t("Workers"), workers(about)],
            [t("Address"), <span key="a" className="break-words">{window.location.host}</span>],
          ]} />
        </Pane>
        <Pane title={t("What mimir is")} intro={t("mimir-server lets you build, teach and run your own models, then ask them questions from this page, from your apps, or on your phone. Everything runs on your own server: your data and your questions stay with you.")}>
          <Lines>
            <Line icon={<IconCode size={20} />} title={t("Written in Rust")} text={t("One program, no Python, no extra services to install.")} />
            <Line icon={<IconCpu size={20} />} title={t("Runs on CPU or GPU")} text={t("On this machine, on workers you add, or on rented GPUs.")} />
            <Line icon={<IconLock size={20} />} title={t("Your data stays here")} text={t("Nothing is sent anywhere unless you connect it.")} />
          </Lines>
        </Pane>
      </Side>
      {me.permissions.includes("settings.manage") && <Updates />}
      <Pane title={t("License")} intro={t("You can read all of the code. Whether you can use it free depends on who you are.")}>
        <Grid min={240}>
          <Box title={t("Free for people and nonprofits")} text={t("Personal projects, study, research and hobby work, plus charities, schools and public bodies. PolyForm Noncommercial 1.0.0.")}
            end={<ReadIt href="https://polyformproject.org/licenses/noncommercial/1.0.0" />} />
          <Box title={t("Free for small companies")} text={t("Fewer than 100 people and under $1M revenue last year. PolyForm Small Business 1.0.0.")}
            end={<ReadIt href="https://polyformproject.org/licenses/small-business/1.0.0" />} />
          <Box title={t("Permission needed for everyone else")} text={t("Large companies, and anyone selling it as a product or service, may use it only with permission from {licenseEmail}.", { licenseEmail })}
            end={<Button component="a" href={`mailto:${licenseEmail}?subject=${encodeURIComponent("Permission to use mimir-server")}`} variant="default" leftSection={<IconMail size={16} />}>{t("Ask for permission")}</Button>} />
        </Grid>
      </Pane>
      <Side min={340}>
        <Pane title={t("Built on")} end={<Button variant="default" onClick={list.open} disabled={about.dependencies.length === 0}>{t("{n} open-source packages, each with its own license.", { n: about.dependencies.length })}</Button>}>
          <Lines>
            {about.parts.map((p) => {
              const info = partInfo[p.path];
              const I = info?.icon ?? IconPackages;
              return (
                <Line key={p.path} icon={<I size={20} />} title={<>{info?.name ?? p.path} <span className="font-mono text-xs opacity-70">{p.version}</span></>} text={info?.what}>
                  <Button component="a" href={`https://${p.path}`} target="_blank" rel="noreferrer" size="xs" variant="subtle" color="gray" leftSection={<IconExternalLink size={16} />}>{t("Source")}</Button>
                </Line>
              );
            })}
          </Lines>
        </Pane>
        <Pane title={t("Made by")}>
          <Group gap="sm" wrap="nowrap">
            <Avatar size={48} radius="xl" color="teal">GS</Avatar>
            <div className="min-w-0">
              <Text fw={700} fz={16}>{author}</Text>
              <Text size="sm" c="dimmed">{t("Author and maintainer")}</Text>
            </div>
          </Group>
          <Anchor href="https://github.com/gsoultan" target="_blank" rel="noreferrer" fw={650} className="inline-flex items-center gap-2">
            <IconBrandGithub size={18} />github.com/gsoultan</Anchor>
          <Text size="sm" c="dimmed">{t("Copyright © 2026")}{" "}{author}{t(". Free for noncommercial use and small companies. Large companies, and anyone selling it as a product or service, need written permission from the author.")}</Text>
          <Acts>
            <FooterLink href={repo} icon={IconCode}>{t("Source code")}</FooterLink>
            <FooterLink href={`${repo}/tree/main/docs`} icon={IconBook}>{t("Documentation")}</FooterLink>
            <FooterLink href={`${repo}/blob/main/CHANGELOG.md`} icon={IconSparkles}>{t("What's new")}</FooterLink>
            <FooterLink href={`${repo}/issues/new`} icon={IconBug}>{t("Report a problem")}</FooterLink>
          </Acts>
        </Pane>
      </Side>
      <Modal opened={listing} onClose={list.close} title={t("Other software it uses")} size="lg">
        <Text size="sm" c="dimmed" mb="sm">{t("Every package compiled into this server, at the version it uses. Each has its own license on its project page.")}</Text>
        <ScrollArea.Autosize mah={420}>
          <Table striped>
            <Table.Tbody>
              {about.dependencies.map((d) => (
                <Table.Tr key={d.path}>
                  <Table.Td><Anchor href={`https://crates.io/crates/${d.path}`} target="_blank" rel="noreferrer" size="sm">{d.path}</Anchor></Table.Td>
                  <Table.Td><Text ff="monospace" size="xs" c="dimmed">{d.version}</Text></Table.Td>
                </Table.Tr>
              ))}
            </Table.Tbody>
          </Table>
        </ScrollArea.Autosize>
      </Modal>
    </Page>
  );
}




function ReadIt({ href }: { href: string }) {
  return <Button component="a" href={href} target="_blank" rel="noreferrer" size="xs" variant="default">{t("Read it")}</Button>;
}


function FooterLink({ href, icon: I, children }: { href: string; icon: Icon; children: ReactNode }) {
  return (
    <Anchor href={href} target="_blank" rel="noreferrer" fw={650} className="inline-flex items-center gap-2">
      <I size={18} />{children}
    </Anchor>
  );
}
