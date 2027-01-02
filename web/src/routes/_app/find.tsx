import { TextInput } from "@mantine/core";
import { IconBox, IconDatabase, IconFolder, IconLayoutGrid, IconMessageCircle, IconPlus, IconSearch, IconTable, IconUsers } from "@tabler/icons-react";
import { useQuery } from "@tanstack/react-query";
import { createFileRoute, type LinkProps } from "@tanstack/react-router";
import { useDeferredValue, useMemo, useState, type ReactNode } from "react";

import { listConnections, listDatasets, listModels, listSolutions, whoAmI } from "../../api/queries";
import { GoLine, Lines, More, Note, Page, Pane, Side } from "../../components/kit";
import { places } from "../../lib/places";
import { t } from "../../i18n";

export const Route = createFileRoute("/_app/find")({ component: Find });

type Hit = { key: string; name: string; text: string; to: LinkProps; icon?: ReactNode; words?: string };
const shownAtFirst = 8;

// Find is one box for everything: your own models, data and solutions, and
// every page and part of mimir, also by the name it had before.
function Find() {
  const [typed, type] = useState("");
  const [all, setAll] = useState(false);
  const said = useDeferredValue(typed.trim());
  const { data: me } = useQuery(whoAmI);
  const can = (p?: string) => !p || !!me?.permissions.includes(p);
  const { data: models } = useQuery(listModels);
  const { data: datasets } = useQuery({ ...listDatasets, enabled: can("models.write") });
  const { data: solutions } = useQuery({ ...listSolutions, enabled: can("models.read") });
  const { data: connections } = useQuery({ ...listConnections, enabled: can("databases.query") });

  const mine = useMemo<Hit[]>(() => [
    ...(models?.models ?? []).map((m) => ({ key: "m" + m.id, name: m.name, text: m.description || t("Your model"), icon: <IconBox />, to: { to: "/models/$id", params: { id: m.id } } as LinkProps })),
    ...(datasets?.datasets ?? []).map((d) => ({ key: "d" + d.id, name: d.name, text: t("Your data"), icon: <IconTable />, to: { to: "/datasets/$id", params: { id: d.id } } as LinkProps })),
    ...(solutions?.solutions ?? []).map((s) => ({ key: "s" + s.id, name: s.name, text: t("Your solution"), icon: <IconLayoutGrid />, to: { to: "/solutions/$id", params: { id: s.id } } as LinkProps })),
    ...(connections?.connections ?? []).map((c) => ({ key: "c" + c.id, name: c.name, text: t("Your connection"), icon: <IconDatabase />, to: { to: "/connections/$id", params: { id: c.id } } as LinkProps })),
  ], [models, datasets, solutions, connections]);
  const pages = useMemo<Hit[]>(() => places.filter((p) => can(p.needs)).map((p) => ({ key: p.name + p.where, name: p.name, text: p.where, to: p.to, words: p.words })), [me]);

  const found = said ? { mine: look(mine, said), pages: look(pages, said) } : undefined;
  const count = (found?.mine.length ?? 0) + (found?.pages.length ?? 0);
  const cut = (l: Hit[]) => all ? l : l.slice(0, shownAtFirst);

  return (
    <Page title={t("Find anything")} intro={t("Your models, your data, and every page of mimir.")}>
      <TextInput autoFocus size="lg" type="search" aria-label={t("What are you looking for?")} placeholder={t("Type a word, such as photos")} leftSection={<IconSearch size={22} />}
        value={typed} onChange={(e) => { type(e.currentTarget.value); setAll(false); }} />
      {!found ? (
        <Side>
          {mine.length > 0 && <Pane title={t("Open again")}><Lines>{mine.slice(0, 6).map((h) => <GoLine key={h.key} title={h.name} text={h.text} icon={h.icon} to={h.to} />)}</Lines></Pane>}
          <Pane title={t("Or do something")}>
            <Lines>
              {can("models.write") && <GoLine title={t("Make a new model")} text={t("From your data, photos or text")} icon={<IconPlus />} to={{ to: "/models/build" }} />}
              <GoLine title={t("Ask a model")} text={t("It answers right away")} icon={<IconMessageCircle />} to={{ to: "/try" }} />
              {can("databases.query") && <GoLine title={t("Connect a database or an app")} text={t("So mimir can read your data")} icon={<IconDatabase />} to={{ to: "/connections/new" }} />}
              {can("models.write") && <GoLine title={t("See all your data")} text={t("Tables, photos and texts in mimir")} icon={<IconFolder />} to={{ to: "/datasets" }} />}
              {can("users.read") && <GoLine title={t("Let someone else use mimir")} text={t("Add a person, or a team")} icon={<IconUsers />} to={{ to: "/users" }} />}
            </Lines>
          </Pane>
        </Side>
      ) : count === 0 ? (
        <Pane><Note title={t("Nothing here is called “{said}”.", { said })}>{t("Try a shorter word.")}</Note></Pane>
      ) : (
        <div className="contents" role="status" aria-label={count === 1 ? t("1 thing found") : t("{n} things found", { n: count })}>
          {found.mine.length > 0 && <Pane title={t("Yours")}><Lines>{cut(found.mine).map((h) => <GoLine key={h.key} title={h.name} text={h.text} icon={h.icon} to={h.to} />)}</Lines></Pane>}
          {found.pages.length > 0 && <Pane title={t("In mimir")}><Lines>{cut(found.pages).map((h) => <GoLine key={h.key} title={h.name} text={h.text} to={h.to} />)}</Lines></Pane>}
          {!all && (found.mine.length > shownAtFirst || found.pages.length > shownAtFirst) && <More onClick={() => setAll(true)}>{t("Show all {n}", { n: count })}</More>}
        </div>
      )}
    </Page>
  );
}

// look finds what matches and puts the best first: names that start with
// the word, then names with a word that does, then the rest.
function look(hits: Hit[], said: string): Hit[] {
  const q = said.toLowerCase();
  const rank = (h: Hit) => {
    const n = h.name.toLowerCase();
    return n.startsWith(q) ? 0 : (" " + n).includes(" " + q) ? 1 : q.length < 3 ? 9 : n.includes(q) ? 2 : (" " + (h.words ?? "").toLowerCase()).includes(" " + q) ? 3 : h.text.toLowerCase().includes(q) ? 4 : 9;
  };
  return hits.map((h) => ({ h, r: rank(h) })).filter((x) => x.r < 9).sort((a, b) => a.r - b.r || a.h.name.length - b.h.name.length).map((x) => x.h);
}
