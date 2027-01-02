import { Code, ConnectError } from "@connectrpc/connect";
import { useMutation } from "@connectrpc/connect-query";
import { Alert, AppShell, Avatar, Button, Drawer, Group, Menu, NavLink, ScrollArea, Stack, Text, Tooltip, UnstyledButton, useMantineColorScheme } from "@mantine/core";
import { useDisclosure, useHotkeys, useLocalStorage, useMediaQuery } from "@mantine/hooks";
import { Spotlight, spotlight, type SpotlightActionData } from "@mantine/spotlight";
import { IconAlertCircle, IconBox, IconDeviceDesktop, IconKey, IconLanguage, IconLayoutSidebarLeftCollapse, IconLayoutSidebarLeftExpand, IconLogout, IconMenu2, IconMoon, IconPlus, IconSearch, IconSelector, IconShieldLock, IconSun, IconWifiOff } from "@tabler/icons-react";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, Outlet, redirect, SearchParamError, useNavigate, useRouter, useRouterState } from "@tanstack/react-router";
import { useEffect, useMemo, useState, type ReactElement } from "react";

import { message } from "../api/client";
import { AuthService } from "../api/gen/mimir/v1/access_pb";
import { listModels, setupState, whoAmI } from "../api/queries";
import { aboutItem, deviceItem, groups, isActive, nav, navItem, settingsItem, type NavItem } from "../components/nav";
import { NavItemLink } from "../components/links";
import { linkPath, pinKey, usePinnedSolutions, usePins, type Solution } from "../lib/solutions";
import { ChangePasswordModal } from "../components/ChangePasswordModal";
import { roleLabel } from "../lib/roles";
import { lang, languages, setLang, t } from "../i18n";

// Every screen under _app needs a signed-in person. The guard runs before
// any page loads, so an expired session lands on sign-in, not an error.
export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    try {
      const me = await context.queryClient.fetchQuery({ ...whoAmI, staleTime: 30_000 });
      // Someone who must set up two-step verification sees only that page
      // until it's done.
      if (me.mustSetUpTwoFactor && !location.pathname.startsWith("/security")) throw redirect({ to: "/security" });
      return { me };
    } catch (err) {
      if (ConnectError.from(err).code !== Code.Unauthenticated) throw err;
      const { needsSetup } = await context.queryClient.fetchQuery(setupState);
      if (needsSetup) throw redirect({ to: "/setup" });
      throw redirect({ to: "/sign-in", search: { next: location.href } });
    }
  },
  component: Layout,
  errorComponent: ({ error, reset }) => <ErrorPage error={error} reset={reset} />,
});

// A page's loader failed: most often a session that ended, or a screen the
// person may not open. Say so in plain words instead of a blank page.
function ErrorPage({ error, reset }: { error: unknown; reset: () => void }) {
  const router = useRouter();
  // Loads the page anew, and shows it when that works.
  const again = () => void router.invalidate();
  // An address with a part that isn't there any more: the page without it.
  if (error instanceof SearchParamError && location.search) {
    location.replace(location.pathname);
    return null;
  }
  const code = ConnectError.from(error).code;
  if (code === Code.FailedPrecondition && message(error).includes("two-step")) {
    location.assign("/security");
    return null;
  }
  if (code === Code.Unauthenticated) {
    location.assign("/sign-in?next=" + encodeURIComponent(location.pathname + location.search));
    return null;
  }
  // Offline, models saved on this device still answer.
  if (!navigator.onLine) {
    return (
      <Stack align="flex-start" p="xl" className="mx-auto max-w-2xl">
        <Alert color="gray" icon={<IconWifiOff />} title={t("You're offline")} className="w-full">{t("mimir needs the server for this page. Models saved on this device still answer.")}</Alert>
        <Group>
          <Button component={Link} to="/device">{t("Models on this device")}</Button>
          <Button variant="default" onClick={again}>{t("Try again")}</Button>
        </Group>
      </Stack>
    );
  }
  return (
    <Stack align="flex-start" p="xl" className="mx-auto max-w-2xl">
      <Alert color={code === Code.PermissionDenied ? "yellow" : "red"} icon={<IconAlertCircle />} title={code === Code.PermissionDenied ? t("This page isn't for your account") : t("Something went wrong")} className="w-full">
        {message(error)}
      </Alert>
      <Group>
        <Button component={Link} to="/" onClick={reset}>{t("Go home")}</Button>
        <Button variant="default" onClick={again}>{t("Try again")}</Button>
      </Group>
    </Stack>
  );
}


function Layout() {
  const [menuOpen, menu] = useDisclosure();
  const [changing, change] = useDisclosure();
  const phone = useMediaQuery("(max-width: 47.99em)", false, { getInitialValueInEffect: false });
  const path = useRouterState({ select: (s) => s.location.pathname });
  const navigate = useNavigate();
  const { data: me } = useSuspenseQuery(whoAmI);
  const { data: models } = useQuery(listModels);
  const { queryClient } = Route.useRouteContext();
  const can = (p: string) => me.permissions.includes(p);
  const shown = groups.map((g) => ({ ...g, items: g.items.filter((n) => !n.needs || can(n.needs)) })).filter((g) => g.items.length > 0);
  const canBuild = can("models.write");
  // Settings holds People too, so people who may see either get it.
  const settings: NavItem | undefined = can("audit.read") ? settingsItem
    : can("users.read") ? { ...settingsItem, to: "/users", label: t("People") } : undefined;
  const signOut = useMutation(AuthService.method.signOut, {
    onSuccess: () => { queryClient.clear(); location.assign("/sign-in"); },
  });
  // The menu starts as a narrow strip, a picture and one word for each
  // place, so the page has the room. It can open to whole names; the choice
  // stays on this device. Phones keep their own bottom bar and menu.
  const [narrow, setNarrow] = useLocalStorage({ key: "mimir.menu.narrow", defaultValue: true, getInitialValueInEffect: false });
  // Building a solution needs the room, so the menu starts narrow there
  // too. Opening it there holds until the page is left, and what is saved
  // for the other pages stays as it is.
  const roomy = path.startsWith("/solutions/build");
  const [opened, setOpened] = useState(false);
  useEffect(() => { if (!roomy) setOpened(false); }, [roomy]);
  const slim = (roomy ? !opened : narrow) && !phone;
  const toggleSide = () => roomy ? setOpened((v) => !v) : setNarrow((v) => !v);
  useHotkeys([["mod+K", () => spotlight.open()], ["mod+B", toggleSide]]);

  // Search finds pages and models, and offers the common next steps.
  const actions = useMemo<SpotlightActionData[]>(() => [
    ...nav.filter((n) => !n.needs || can(n.needs)).filter((n) => n.to !== "/settings" || settings?.to === "/settings").map((n) => ({
      id: "page:" + n.to, label: n.label, group: t("Pages"), leftSection: <n.icon size={18} stroke={1.8} />,
      onClick: () => void navigate({ to: n.to }),
    })),
    ...(models?.models ?? []).flatMap((m) => [
      { id: "model:" + m.id, label: m.name, description: m.description || t("Model"), group: t("Models"), leftSection: <IconBox size={18} stroke={1.8} />, onClick: () => void navigate({ to: "/models/$id", params: { id: m.id } }) },
      { id: "try:" + m.id, label: t("Try {name}", { name: m.name }), group: t("Actions"), keywords: [m.name], leftSection: <IconSearch size={18} stroke={1.8} />, onClick: () => void navigate({ to: "/try", search: { model: m.id } }) },
    ]),
  ], [me, models, navigate]);

  const account = (
    <AccountMenu
      name={me.user?.name ?? ""} email={me.user?.email ?? ""} team={me.user?.teamName ?? ""} role={me.user?.access ? roleLabel(me.user.access.role) : ""}
      onPassword={change.open} onSignOut={() => signOut.mutate({})} slim={slim}
    />
  );

  // Pinned solutions sit at the top of the Solutions group, above All
  // solutions; an open pinned one lights up instead of All solutions.
  const pinned = usePinnedSolutions(usePins().pins);
  const pinOpen = pinned.some((p) => path === linkPath(p.link) || path.startsWith(linkPath(p.link) + "/"));
  const links = (onPick?: () => void, icons = false) => (
    <Stack gap={2}>
      {shown.map((g, i) => (
        <div key={g.label ?? i} role="group" aria-label={g.label}>
          {g.label && (icons ? i > 0 && <div className="side-rule" aria-hidden /> : <div className="side-group" aria-hidden>{g.label}</div>)}
          {g.items.some((n) => n.to === "/solutions") && pinned.map((p) => {
            const at = linkPath(p.link);
            return <PinLink key={pinKey(p.kind, p.ref)} solution={p} active={path === at || path.startsWith(at + "/")} onClick={onPick} icons={icons} />;
          })}
          {g.items.map((n) => <SideLink key={n.to} item={n} active={isActive(path, n) && !(n.to === "/solutions" && pinOpen)} onClick={onPick} icons={icons} />)}
        </div>
      ))}
    </Stack>
  );

  // The phone bar holds the four things people do most and More.
  const bar: (NavItem | "build")[] = [navItem("/"), navItem("/models"), ...(canBuild ? ["build" as const] : []), navItem("/try")];

  return (
    <AppShell
      header={{ height: 56, collapsed: !phone }}
      navbar={{ width: slim ? 92 : 232, breakpoint: "sm", collapsed: { mobile: true } }}
      footer={{ height: 72, collapsed: !phone }}
      padding={0}
      styles={{ header: { background: "var(--mantine-color-body)" }, navbar: { background: "var(--mimir-side)" } }}
      className="app-shell"
      classNames={{ header: "app-header", footer: "app-footer" }}
    >
      {/* Phones only: the brand, search and the account. */}
      <AppShell.Header px="md" hiddenFrom="sm">
        <Group h="100%" justify="space-between">
          <Link to="/" className="flex items-center gap-2 no-underline" style={{ color: "inherit" }} aria-label={t("mimir home")}>
            <img src="/icon.svg" alt="" width={28} height={28} />
            <Text fw={750} ff="var(--font-display)" fz={20}>mimir</Text>
          </Link>
          <Group gap="xs">
            <UnstyledButton component={Link} to="/find" aria-label={t("Find anything")} p={11} c="dimmed"><IconSearch size={22} stroke={1.8} /></UnstyledButton>
            <Menu position="bottom-end" width={240}>
              <Menu.Target>
                <UnstyledButton aria-label={t("Account menu")}><Avatar size={32} radius="xl" color="teal">{initial(me.user?.name)}</Avatar></UnstyledButton>
              </Menu.Target>
              <AccountItems email={me.user?.email ?? ""} team={me.user?.teamName ?? ""} onPassword={change.open} onSignOut={() => signOut.mutate({})} />
            </Menu>
          </Group>
        </Group>
      </AppShell.Header>

      <AppShell.Navbar py="sm" px={slim ? 6 : "sm"} aria-label={t("Main menu")} className={slim ? "side-slim" : undefined}>
        <AppShell.Section>
          <div className={"flex items-center gap-1 " + (slim ? "flex-col" : "justify-between pl-2")}>
            <Link to="/" className="flex min-h-11 items-center gap-2 no-underline" style={{ color: "inherit" }} aria-label={t("mimir home")}>
              <img src="/icon.svg" alt="" width={30} height={30} />
              {!slim && <Text fw={750} ff="var(--font-display)" fz={21}>mimir</Text>}
            </Link>
            <SideToggle slim={slim} onToggle={toggleSide} />
          </div>
          <Stack gap={slim ? 3 : 8} mt={6}>
            {canBuild && <Link to="/models/build" className="side-new" data-slim={slim || undefined} aria-label={t("New model")}><IconPlus size={slim ? 22 : 18} stroke={2.4} /><span>{slim ? t("New") : t("New model")}</span></Link>}
            <FindLink slim={slim} active={path === "/find"} />
          </Stack>
        </AppShell.Section>
        <AppShell.Section grow component={ScrollArea} mt={slim ? 3 : 4} scrollbars="y" type="scroll">{links(undefined, slim)}</AppShell.Section>
        <AppShell.Section pt={8} style={{ borderTop: "1px solid var(--k-edge)" }}>
          {settings && <SideLink item={settings} active={isActive(path, settings)} icons={slim} />}
          {account}
        </AppShell.Section>
      </AppShell.Navbar>

      <AppShell.Main className="k-main">
        <Outlet />
      </AppShell.Main>

      <AppShell.Footer aria-label={t("Quick menu")} hiddenFrom="sm" className="tab-bar">
        <nav className="grid h-full" style={{ gridTemplateColumns: `repeat(${bar.length + 1}, 1fr)` }}>
          {bar.map((n) => n === "build" ? (
            <UnstyledButton key="build" component={Link} to="/models/build" activeOptions={{ exact: true }} aria-current={making(path) ? "page" : undefined}
              className="flex flex-col items-center justify-center gap-0.5 text-[13px] font-semibold">
              <span className="plus"><IconPlus size={20} /></span>{t("New")}</UnstyledButton>
          ) : (
            <UnstyledButton key={n.to} component={Link} to={n.to} activeOptions={{ exact: true }} aria-current={isActive(path, n) ? "page" : undefined}
              className="flex flex-col items-center justify-center gap-0.5 text-[13px] font-semibold">
              <n.icon size={23} stroke={1.8} />{n.short}
            </UnstyledButton>
          ))}
          <UnstyledButton onClick={menu.toggle} className="flex flex-col items-center justify-center gap-0.5 text-[13px] font-semibold"
            aria-current={!bar.some((n) => n !== "build" && isActive(path, n)) && !making(path) ? "page" : undefined}>
            <IconMenu2 size={23} stroke={1.8} />{t("More")}</UnstyledButton>
        </nav>
      </AppShell.Footer>

      <Drawer opened={menuOpen} onClose={menu.close} position="bottom" size="auto" radius="lg" title={t("Menu")} hiddenFrom="sm"
        styles={{ content: { borderBottomLeftRadius: 0, borderBottomRightRadius: 0 }, body: { paddingBottom: 24 } }}>
        {links(menu.close)}
        <Stack gap={2} mt="sm" pt="sm" style={{ borderTop: "1px solid var(--mimir-line)" }}>
          {canBuild && <SideLink item={{ to: "/models/build", label: t("New model"), short: t("New"), icon: IconPlus }} active={false} onClick={menu.close} />}
          {settings && <SideLink item={settings} active={isActive(path, settings)} onClick={menu.close} />}
          <SideLink item={deviceItem} active={isActive(path, deviceItem)} onClick={menu.close} />
        </Stack>
      </Drawer>

      <Spotlight
        actions={actions}
        nothingFound={t("Nothing matches")}
        highlightQuery
        limit={12}
        scrollable
        maxHeight={420}
        searchProps={{ leftSection: <IconSearch size={18} />, placeholder: t("Search pages and models") }}
        shortcut={null}
      />
      <ChangePasswordModal opened={changing} onClose={change.close} />
    </AppShell>
  );
}

// making says whether someone is on the way to a new model.
const making = (path: string) => ["/models/build", "/models/teach", "/models/new", "/models/finetune", "/templates"].some((p) => path.startsWith(p));

// IconTip names an icon-only menu entry beside it, so the slim sidebar still
// says where each icon goes.
function IconTip({ label, icons, children }: { label: string; icons?: boolean; children: ReactElement }) {
  if (!icons) return children;
  return <Tooltip label={label} position="right" withArrow openDelay={150}>{children}</Tooltip>;
}

// SideLink is one place of the menu: a whole name, or a picture over one
// short word while the menu is narrow.
function SideLink({ item: n, active, onClick, icons }: { item: NavItem; active: boolean; onClick?: () => void; icons?: boolean }) {
  return (
    <IconTip label={n.label} icons={icons && n.label !== n.short}>
      <NavLink component={Link} to={n.to} label={icons ? n.short : n.label} aria-label={icons ? n.label : undefined} leftSection={<n.icon size={icons ? 22 : 20} stroke={icons ? 2 : 1.8} />}
        activeOptions={{ exact: true }} aria-current={active ? "page" : undefined} active={active} onClick={onClick} className="side-link" variant="subtle" color="gray" />
    </IconTip>
  );
}

// FindLink opens the page that finds anything; the keys open the same search
// over the page people are on.
function FindLink({ slim, active }: { slim: boolean; active: boolean }) {
  if (slim) return <SideLink item={{ to: "/find", label: t("Find anything"), short: t("Find"), icon: IconSearch }} active={active} icons />;
  return <Link to="/find" className="side-search" aria-current={active ? "page" : undefined}><IconSearch size={18} />{t("Find anything")}<kbd>{isMac() ? "⌘" : "Ctrl"} K</kbd></Link>;
}

// PinLink is a pinned solution in the menu.
function PinLink({ solution: p, active, onClick, icons }: { solution: Solution; active: boolean; onClick?: () => void; icons?: boolean }) {
  const look = { label: p.name, title: p.name, leftSection: <p.icon size={icons ? 22 : 20} stroke={icons ? 2 : 1.8} />, active, onClick, className: "side-link side-pin", variant: "subtle", color: "gray" } as const;
  const l = p.link;
  const link = l.to === "/solutions/$id" ? <NavItemLink to="/solutions/$id" params={l.params} {...look} />
    : l.to === "/visits/$id" ? <NavItemLink to="/visits/$id" params={l.params} {...look} />
    : l.to === "/documents/$id" ? <NavItemLink to="/documents/$id" params={l.params} {...look} />
    : <NavItemLink to="/ask" {...look} />;
  return <IconTip label={p.name} icons={icons}>{link}</IconTip>;
}

// SideToggle opens the narrow menu to whole names, or folds it again.
function SideToggle({ slim, onToggle }: { slim: boolean; onToggle: () => void }) {
  const label = slim ? t("Open the menu") : t("Fold the menu");
  const Icon = slim ? IconLayoutSidebarLeftExpand : IconLayoutSidebarLeftCollapse;
  return (
    <Tooltip label={label + " · " + (isMac() ? "⌘" : "Ctrl") + " B"} position="right" withArrow openDelay={150}>
      <UnstyledButton onClick={onToggle} aria-label={label} aria-expanded={!slim} className="side-toggle"><Icon size={22} stroke={1.8} /></UnstyledButton>
    </Tooltip>
  );
}

function initial(name?: string) {
  return (name ?? "?").slice(0, 1).toUpperCase();
}

function isMac() {
  return typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);
}

// The account at the bottom of the sidebar: who you are and your own settings.
function AccountMenu({ name, email, team, role, onPassword, onSignOut, slim }: { name: string; email: string; team: string; role: string; onPassword: () => void; onSignOut: () => void; slim?: boolean }) {
  const who = [role, team].filter(Boolean).join(" · ");
  return (
    <Menu position={slim ? "right-end" : "top-start"} width={240}>
      <Menu.Target>
        <UnstyledButton className={"flex w-full items-center gap-3 rounded-md p-2 hover:bg-[var(--mantine-color-default-hover)] " + (slim ? "flex-col !gap-1" : "")} aria-label={t("Account menu")}>
          <Avatar size={32} radius="xl" color="teal">{initial(name)}</Avatar>
          {slim ? <span className="side-you">{t("You")}</span> : (
            <>
              <div className="min-w-0 flex-1">
                <Text size="sm" fw={650} truncate>{name}</Text>
                {who && <Text size="xs" c="dimmed" truncate>{who}</Text>}
              </div>
              <IconSelector size={16} color="var(--mimir-faint)" />
            </>
          )}
        </UnstyledButton>
      </Menu.Target>
      <AccountItems email={email} team={team} onPassword={onPassword} onSignOut={onSignOut} />
    </Menu>
  );
}

function AccountItems({ email, team, onPassword, onSignOut }: { email: string; team: string; onPassword: () => void; onSignOut: () => void }) {
  const { colorScheme, setColorScheme } = useMantineColorScheme();
  const look = [
    { value: "light" as const, label: t("Light"), icon: IconSun },
    { value: "dark" as const, label: t("Dark"), icon: IconMoon },
    { value: "auto" as const, label: t("Match device"), icon: IconDeviceDesktop },
  ];
  return (
    <Menu.Dropdown>
      <Menu.Label>{email}</Menu.Label>
      {team && <Menu.Label>{t("Team:")}{" "}{team}</Menu.Label>}
      <Menu.Item component={Link} to="/device" leftSection={<deviceItem.icon size={16} />}>{t("On this device")}</Menu.Item>
      <Menu.Item component={Link} to="/security" leftSection={<IconShieldLock size={16} />}>{t("Security")}</Menu.Item>
      <Menu.Item leftSection={<IconKey size={16} />} onClick={onPassword}>{t("Change password")}</Menu.Item>
      <Menu.Divider />
      <Menu.Label>{t("Look")}</Menu.Label>
      {look.map((l) => (
        <Menu.Item key={l.value} leftSection={<l.icon size={16} />} onClick={() => setColorScheme(l.value)}
          rightSection={colorScheme === l.value ? <Text size="xs" c="teal" fw={700}>{t("On")}</Text> : null}>{l.label}</Menu.Item>
      ))}
      <Menu.Divider />
      <Menu.Label>{t("Language")}</Menu.Label>
      {languages.map((l) => (
        <Menu.Item key={l.value} leftSection={<IconLanguage size={16} />} onClick={() => setLang(l.value)} lang={l.value}
          rightSection={lang === l.value ? <Text size="xs" c="teal" fw={700}>{t("On")}</Text> : null}>{l.label}</Menu.Item>
      ))}
      <Menu.Divider />
      <Menu.Item component={Link} to="/about" leftSection={<aboutItem.icon size={16} />}>{t("About mimir")}</Menu.Item>
      <Menu.Divider />
      <Menu.Item leftSection={<IconLogout size={16} />} onClick={onSignOut}>{t("Sign out")}</Menu.Item>
    </Menu.Dropdown>
  );
}
