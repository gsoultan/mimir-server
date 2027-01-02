import {
  IconBox, IconLayoutGrid, IconDatabase, IconMessageQuestion, IconDeviceLaptop, IconInfoCircle, IconFileText, IconHome, IconListCheck, IconMessageCircle, IconPlugConnected, IconRoute, IconSchool, IconSettings, IconSparkles, IconTable, IconTrophy, IconUsers,
  type Icon,
} from "@tabler/icons-react";
import { t } from "../i18n";

export type NavTo = "/" | "/models" | "/try" | "/ask" | "/device" | "/training" | "/connections" | "/datasets" | "/scoring" | "/visits" | "/documents" | "/solutions" | "/benchmarks" | "/models/build" | "/apps" | "/users" | "/settings" | "/about" | "/find";

// needs is the permission a person must have to see the item. also lists
// other paths that light the item up, like templates under Build.
export type NavItem = { to: NavTo; label: string; short: string; icon: Icon; needs?: string; also?: string[] };
export type NavGroup = { label?: string; items: NavItem[] };

// The menu: Home, then three groups. Models are everything that learns;
// Solutions use models' answers to do a job and never learn (visit plans,
// document collections, Ask your data, each opened from All solutions or
// pinned to the menu); Connect is
// how data comes in (and the datasets it was saved as) and answers go out. Anything new that learns from data
// is a model, and anything that only uses a model's answers is a solution.
// Everything else opens from the page it belongs to (Build and Benchmarks
// from Models, Score a list from Try, People from Settings) and from
// search. People see only what they may open.
export const groups: NavGroup[] = [
  {
    items: [
      { to: "/", label: t("Home"), short: t("Home"), icon: IconHome },
    ],
  },
  {
    label: t("Models"),
    items: [
      { to: "/models", label: t("Models"), short: t("Models"), icon: IconBox, also: ["/templates", "/benchmarks"] },
      { to: "/try", label: t("Try a model"), short: t("Try"), icon: IconMessageCircle, also: ["/scoring"] },
      { to: "/training", label: t("Training"), short: t("Train"), icon: IconSchool, needs: "models.write" },
    ],
  },
  {
    // The menu shows each person's pinned solutions first; the shell adds
    // them above this item.
    label: t("Solutions"),
    items: [
      { to: "/solutions", label: t("All solutions"), short: t("Solutions"), icon: IconLayoutGrid, needs: "models.read", also: ["/visits", "/documents", "/ask"] },
    ],
  },
  {
    label: t("Connect"),
    items: [
      { to: "/connections", label: t("Connections"), short: t("Connections"), icon: IconDatabase, needs: "databases.query" },
      { to: "/datasets", label: t("Datasets"), short: t("Datasets"), icon: IconTable, needs: "models.write" },
      { to: "/apps", label: t("Connect apps"), short: t("Apps"), icon: IconPlugConnected },
    ],
  },
];

// The flat menu, in order.
export const menuItems: NavItem[] = groups.flatMap((g) => g.items);

// navItem finds a menu item by where it goes.
export const navItem = (to: NavTo) => menuItems.find((n) => n.to === to)!;

// Pinned at the bottom of the menu, above the account.
export const settingsItem: NavItem = { to: "/settings", label: t("Settings"), short: t("Settings"), icon: IconSettings, also: ["/users", "/workers"] };

// Pages search finds that the menu leaves out.
const extra: NavItem[] = [
  { to: "/models/build", label: t("New model"), short: t("New"), icon: IconSparkles, needs: "models.write" },
  { to: "/scoring", label: t("Score a list"), short: t("Score"), icon: IconListCheck, needs: "models.write" },
  { to: "/benchmarks", label: t("Benchmarks"), short: t("Tests"), icon: IconTrophy, needs: "models.write" },
  { to: "/users", label: t("People"), short: t("People"), icon: IconUsers, needs: "users.read" },
  { to: "/visits", label: t("Plan visits"), short: t("Visits"), icon: IconRoute, needs: "models.read" },
  { to: "/documents", label: t("Ask your documents"), short: t("Docs"), icon: IconFileText },
  { to: "/ask", label: t("Ask your data"), short: t("Ask"), icon: IconMessageQuestion },
];

export const deviceItem: NavItem = { to: "/device", label: t("On this device"), short: t("Device"), icon: IconDeviceLaptop };

// In the account menu: version, author and license.
export const aboutItem: NavItem = { to: "/about", label: t("About mimir"), short: t("About"), icon: IconInfoCircle };

// The flat list, for search.
export const nav: NavItem[] = [...menuItems, ...extra, settingsItem, deviceItem, aboutItem];

export function isActive(path: string, item: NavItem) {
  const match = (to: string) => (to === "/" ? path === "/" : path === to || path.startsWith(to + "/"));
  // A model built from a history lives under /visits/forecasts, but its
  // page says Models in its crumbs, so the menu shows Models too.
  if (path.startsWith("/visits/forecasts")) return item.to === "/models";
  if (item.to === "/models" && ["/models/build", "/models/teach", "/models/new", "/models/finetune"].some((p) => path.startsWith(p))) return false;
  return match(item.to) || (item.also ?? []).some(match);
}
