import type { LinkProps } from "@tanstack/react-router";

import { t } from "../i18n";

// Every page and part of mimir, for Find anything. words are other names
// people may look for, such as the name a part had before.
export type Place = { name: string; where: string; to: LinkProps; needs?: string; words?: string };

export const places: Place[] = [
  { name: t("Home"), where: t("What needs a look, and your models"), to: { to: "/" } },
];
