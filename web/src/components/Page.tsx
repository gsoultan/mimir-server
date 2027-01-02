import { Anchor, Breadcrumbs, Text, Title } from "@mantine/core";
import { IconChevronRight } from "@tabler/icons-react";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";

export type Crumb = { label: string; to?: string };

// Page is the frame of every screen outside the eight steps: where you are,
// the title, one line on what the page is for, and the page's actions on the
// right (full width under the title on a phone).
export function Page({ title, intro, actions, crumbs, badge, children }: { title: string; intro?: ReactNode; actions?: ReactNode; crumbs?: Crumb[]; badge?: ReactNode; wide?: boolean; children: ReactNode }) {
  return (
    <div className="k-page">
      {crumbs && crumbs.length > 0 && (
        <Breadcrumbs separator={<IconChevronRight size={14} />} separatorMargin={6} visibleFrom="sm" className="k-crumbs">
          {crumbs.map((c) => c.to
            ? <Anchor key={c.label} component={Link} to={c.to} c="dimmed" fw={600}>{c.label}</Anchor>
            : <Text key={c.label} c="dimmed" fw={600}>{c.label}</Text>)}
        </Breadcrumbs>
      )}
      <PageTitle title={title} intro={intro} badge={badge} actions={actions} />
      {children}
    </div>
  );
}

// PageTitle is the title of a page or a step, with the line under it.
export function PageTitle({ title, intro, badge, actions }: { title: string; intro?: ReactNode; badge?: ReactNode; actions?: ReactNode }) {
  return (
    <header className="k-title">
      <div className="k-title-text">
        <div className="flex flex-wrap items-center gap-3"><Title order={1}>{title}</Title>{badge}</div>
        {intro && <div className="k-title-says">{intro}</div>}
      </div>
      {actions && <div className="page-actions">{actions}</div>}
    </header>
  );
}
