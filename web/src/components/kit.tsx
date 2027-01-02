import { Anchor, Badge, Button, Collapse, NativeSelect, Text, Title, UnstyledButton, type ButtonProps } from "@mantine/core";
import { IconArrowRight, IconBulb, IconCheck, IconChevronRight, IconExclamationMark, IconInfoSmall } from "@tabler/icons-react";
import { Link, type LinkProps } from "@tanstack/react-router";
import { Children, isValidElement, useId, useState, type CSSProperties, type ReactElement, type ReactNode } from "react";

import { stepAt, steps, type StepId } from "../lib/steps";
import { t } from "../i18n";
import { Page, PageTitle } from "./Page";

// The building blocks of every page. A page is a column of cards; cards that
// belong together stand side by side (Side), always equally high, and drop
// under each other when there is no room. Nothing here has a fixed width, and
// long words break, so a page holds from a phone to a wide screen.

// Where a line or a button leads. Write it with linkOptions({ to, params,
// search }) from the router, which checks it; the blocks below only pass it on.
type Loose = (p: Record<string, unknown> & { children?: ReactNode }) => ReactNode;
const Goes = Link as unknown as Loose, GoesButton = Button as unknown as Loose;

// ---- The frame of a step

type Go = { label?: string; onClick?: () => void; to?: LinkProps; disabled?: boolean; loading?: boolean; why?: string };

// StepPage is the frame of each of the eight steps: what is being made, the
// line of steps, the question this step asks, its cards, and Back and Next.
// goTo says where a click on a step leads; a step without it can't be opened
// yet. why, next to Next, says what is still needed or that all is done.
export function StepPage({ step, about, aside, title, intro, goTo, back, next, hint, children }: {
  step: StepId; about?: ReactNode; aside?: ReactNode; title: string; intro?: ReactNode;
  goTo?: (id: StepId) => LinkProps | (() => void) | undefined;
  back?: Go; next?: Go; hint?: ReactNode; children: ReactNode;
}) {
  return (
    <div className="k-page">
      {(about || aside) && <div className="k-about"><div className="k-about-name">{about}</div>{aside}</div>}
      <Steps now={step} goTo={goTo} />
      <PageTitle title={title} intro={intro} />
      {children}
      {(back || next) && (
        <footer className="k-foot">
          {back && <GoButton go={{ label: t("Back"), ...back }} variant="default" />}
          {next && <GoButton go={next} arrow />}
          {(next?.why || hint) && <span className="k-hint">{next?.why ?? hint}</span>}
        </footer>
      )}
    </div>
  );
}

function GoButton({ go, arrow, ...look }: { go: Go; arrow?: boolean } & ButtonProps) {
  const all = { size: "lg", loading: go.loading, disabled: go.disabled, rightSection: arrow ? <IconArrowRight size={18} stroke={2.4} /> : undefined, ...look } as const;
  if (go.to && !go.disabled) return <GoesButton component={Link} {...go.to} {...all}>{go.label}</GoesButton>;
  return <Button onClick={go.onClick} {...all}>{go.label}</Button>;
}

// Steps is the line of eight steps: done ones have a tick, the open one is dark.
export function Steps({ now, goTo }: { now: StepId; goTo?: (id: StepId) => LinkProps | (() => void) | undefined }) {
  const at = stepAt(now);
  return (
    <ol className="k-steps" aria-label={t("Steps")}>
      {steps.map((s, i) => {
        const state = i < at ? "done" : i === at ? "now" : "next";
        const inside = <><span className="k-step-dot" aria-hidden>{state === "done" ? <IconCheck size={16} stroke={3} /> : i + 1}</span><span className="k-step-name">{s.name}</span></>;
        const go = i === at ? undefined : goTo?.(s.id);
        return (
          <li key={s.id} data-state={state}>
            {i < steps.length - 1 && <span className="k-step-line" aria-hidden />}
            {!go ? <span className="k-step" aria-current={state === "now" ? "step" : undefined}>{inside}</span>
              : typeof go === "function" ? <UnstyledButton className="k-step" onClick={go}>{inside}</UnstyledButton>
              : <Goes className="k-step" {...go}>{inside}</Goes>}
          </li>
        );
      })}
    </ol>
  );
}

// ---- Cards

// Pane is one card. title and intro are its heading; actions stand right of it.
// Put the button a card ends with in end: it stays at the bottom, so cards
// side by side end alike.
export function Pane({ title, intro, actions, end, grow, label, id, className, children }: { title?: ReactNode; intro?: ReactNode; actions?: ReactNode; end?: ReactNode; grow?: number; label?: string; id?: string; className?: string; children?: ReactNode }) {
  return (
    <section id={id} aria-label={label ?? (typeof title === "string" ? title : undefined)} className={"m-card k-pane " + (className ?? "")} style={grow ? { "--k-grow": grow } as CSSProperties : undefined}>
      {(title || actions) && <div className="k-pane-head"><div className="min-w-0 flex-1">{title && <Title order={2}>{title}</Title>}{intro && <p className="k-says">{intro}</p>}</div>{actions}</div>}
      {children}
      {end && <div className="k-end">{end}</div>}
    </section>
  );
}

// Side puts two or more cards next to each other, equally high. They drop
// under each other where they can't be at least min wide.
export function Side({ min = 320, children }: { min?: number; children: ReactNode }) {
  return <div className="k-side" style={{ "--k-min": `${min}px` } as CSSProperties}>{children}</div>;
}

// Grid lays out cards or boxes of one kind in equal columns; as many as fit.
export function Grid({ min = 240, gap, children }: { min?: number; gap?: number; children: ReactNode }) {
  return <div className="k-grid" style={{ "--k-min": `${min}px`, ...(gap ? { gap } : {}) } as CSSProperties}>{children}</div>;
}

// Fold is a card that stays closed until it is wanted. names lists what is
// inside, in a few words, so people know before they open it.
export function Fold({ title, names, open, children }: { title: ReactNode; names?: ReactNode; open?: boolean; children: ReactNode }) {
  return <Opens className="m-card k-pane k-fold" title={title} names={names} open={open}>{children}</Opens>;
}

// Unfold is the same for a small part inside a card.
export function Unfold({ title, names, open, children }: { title: ReactNode; names?: ReactNode; open?: boolean; children: ReactNode }) {
  return <Opens className="k-box k-fold" title={title} names={names} open={open}>{children}</Opens>;
}

function Opens({ className, title, names, open, children }: { className: string; title: ReactNode; names?: ReactNode; open?: boolean; children: ReactNode }) {
  const [on, set] = useState(!!open);
  const id = useId();
  return (
    <section className={className}>
      <UnstyledButton className="k-fold-head" aria-expanded={on} aria-controls={id} onClick={() => set(!on)}>
        <IconChevronRight size={20} stroke={2.4} className="k-turn" data-on={on || undefined} aria-hidden />
        <span className="min-w-0"><b>{title}</b>{names && <span className="k-says">{names}</span>}</span>
      </UnstyledButton>
      <Collapse expanded={on} id={id}><div className="k-fold-body">{children}</div></Collapse>
    </section>
  );
}

// Box is a soft part inside a card: a name, a line of text and its control.
export function Box({ title, text, icon, end, children }: { title?: ReactNode; text?: ReactNode; icon?: ReactNode; end?: ReactNode; children?: ReactNode }) {
  return (
    <div className="k-box">
      {(title || icon) && <div className="flex items-center gap-3">{icon && <span className="k-icon">{icon}</span>}<b className="k-name">{title}</b></div>}
      {text && <span className="k-says">{text}</span>}
      {children}
      {end && <div className="k-end">{end}</div>}
    </div>
  );
}

// ---- Things to pick

// Pick is one big choice with a round mark. Put a few under each other, or in
// a Grid, inside an element with role="radiogroup" and a label.
export function Pick({ on, onPick, title, text, icon, right, disabled, children }: { on: boolean; onPick: () => void; title: ReactNode; text?: ReactNode; icon?: ReactNode; right?: ReactNode; disabled?: boolean; children?: ReactNode }) {
  return (
    <UnstyledButton role="radio" aria-checked={on} disabled={disabled} className="k-pick" onClick={onPick}>
      <span className="k-dot" aria-hidden />
      {icon && <span className="k-icon">{icon}</span>}
      <span className="min-w-0 flex-1"><b className="k-name">{title}</b>{text && <span className="k-says">{text}</span>}{children}</span>
      {right}
    </UnstyledButton>
  );
}

// Entry is one line of a list on the left whose details show on the right.
export function Entry({ on, onPick, title, text, icon, right }: { on: boolean; onPick: () => void; title: ReactNode; text?: ReactNode; icon?: ReactNode; right?: ReactNode }) {
  return (
    <UnstyledButton className="k-entry" aria-pressed={on} onClick={onPick}>
      {icon && <span className="k-icon">{icon}</span>}
      <span className="min-w-0 flex-1"><b className="k-name">{title}</b>{text && <span className="k-says">{text}</span>}</span>
      {right}
    </UnstyledButton>
  );
}

// GoLine is a line that leads to another page or opens something.
export function GoLine({ title, text, icon, right, to, onClick }: { title: ReactNode; text?: ReactNode; icon?: ReactNode; right?: ReactNode; to?: LinkProps; onClick?: () => void }) {
  const inside = <>{icon && <span className="k-icon">{icon}</span>}<span className="min-w-0 flex-1"><b className="k-name">{title}</b>{text && <span className="k-says">{text}</span>}</span>{right}<IconArrowRight size={18} stroke={2.4} className="k-go" aria-hidden /></>;
  return to ? <Goes className="k-line" {...to}>{inside}</Goes> : <UnstyledButton className="k-line" onClick={onClick}>{inside}</UnstyledButton>;
}

// GoCard is the same as a card of its own, for the big choices of a page.
export function GoCard({ title, text, icon, to, onClick, soft }: { title: ReactNode; text?: ReactNode; icon: ReactNode; to?: LinkProps; onClick?: () => void; soft?: boolean }) {
  const inside = <><span className="k-icon" data-big>{icon}</span><span className="flex items-center justify-between gap-2"><b className="k-name">{title}</b><IconArrowRight size={18} stroke={2.4} className="k-go" aria-hidden /></span>{text && <span className="k-says">{text}</span>}</>;
  const look = soft ? "k-card k-box" : "k-card m-card k-pane";
  return to ? <Goes className={look} {...to}>{inside}</Goes> : <UnstyledButton className={look} onClick={onClick}>{inside}</UnstyledButton>;
}

// Line is a soft line in a card that doesn't lead anywhere itself: a thing,
// what there is to say about it, and its buttons on the right. They move
// under the text where there is no room.
export function Line({ title, text, icon, tone, children }: { title: ReactNode; text?: ReactNode; icon?: ReactNode; tone?: "look"; children?: ReactNode }) {
  return (
    <div className="k-line" data-tone={tone}>
      {icon && <span className="k-icon">{icon}</span>}
      <span className="k-line-text"><b className="k-name">{title}</b>{text && <span className="k-says">{text}</span>}</span>
      {children && <span className="k-line-end">{children}</span>}
    </div>
  );
}

// Pills switches between a few parts of one card, like the tabs of a browser.
// Where they don't fit on one line they become one drop-down list, so nothing
// is cut off or wraps.
export function Pills<T extends string>({ value, onChange, data, label }: { value: T; onChange: (v: T) => void; data: { value: T; label: string }[]; label: string }) {
  // About what the names take: 8.5 for a letter, 25 around each name.
  const need = Math.ceil(data.reduce((n, d) => n + d.label.length * 8.5 + 25, 0) / 40) * 40;
  return (
    <div className="k-pills" data-need={Math.min(1080, Math.max(120, need))}>
      <div className="k-pills-row" role="group" aria-label={label}>
        {data.map((d) => <button key={d.value} type="button" aria-pressed={d.value === value} onClick={() => onChange(d.value)}>{d.label}</button>)}
      </div>
      <NativeSelect className="k-pills-list" aria-label={label} value={value} onChange={(e) => onChange(e.currentTarget.value as T)} data={data} />
    </div>
  );
}

// Switch is two or three short words in a row, one of them on.
export function Switcher<T extends string>({ value, onChange, data, label }: { value: T; onChange: (v: T) => void; data: { value: T; label: string }[]; label: string }) {
  return (
    <div className="k-switch" role="group" aria-label={label}>
      {data.map((d) => <button key={d.value} type="button" aria-pressed={d.value === value} onClick={() => onChange(d.value)}>{d.label}</button>)}
    </div>
  );
}

// ---- Things to say

// Facts are a few numbers, each with what it counts above it.
export function Facts({ items, min = 150 }: { items: ([ReactNode, ReactNode] | false | undefined | null)[]; min?: number }) {
  const shown = items.filter((i): i is [ReactNode, ReactNode] => !!i);
  return <dl className="k-facts" style={{ "--k-min": `${min}px` } as CSSProperties}>{shown.map(([name, value], i) => <div key={i}><dt>{name}</dt><dd>{value}</dd></div>)}</dl>;
}

// Note says one thing that matters: good news, something to look at, or a
// plain fact. tip has a light bulb, for a friendly hint.
export function Note({ tone = "info", title, children }: { tone?: "good" | "look" | "info" | "tip"; title?: ReactNode; children?: ReactNode }) {
  const mark = { good: <IconCheck size={15} stroke={3} />, look: <IconExclamationMark size={15} stroke={3} />, info: <IconInfoSmall size={20} stroke={2.4} />, tip: <IconBulb size={20} stroke={2} /> }[tone];
  return <div className="k-note" data-tone={tone} role={tone === "look" ? "alert" : undefined}><span className="k-note-mark" aria-hidden>{mark}</span><div className="min-w-0 flex-1">{title && <b>{title}{children ? " " : ""}</b>}{children}</div></div>;
}

// Tag is one word about a thing. look is for what needs attention.
export function Tag({ tone = "plain", children }: { tone?: "good" | "look" | "plain" | "busy" | "bad"; children: ReactNode }) {
  return <Badge className="k-tag" data-tone={tone} variant="light" size="lg">{children}</Badge>;
}

// Small is the heading of a part inside a card, Says a quiet line of text.
export function Small({ children }: { children: ReactNode }) { return <Title order={3} className="k-small">{children}</Title>; }
export function Says({ children }: { children: ReactNode }) { return <Text component="p" className="k-says">{children}</Text>; }

// Bars compares a few things by length. value and top share a unit; shown is
// what the reader sees at the end of the bar.
export function Bars({ rows, top }: { rows: { name: ReactNode; value: number; shown: ReactNode; tone?: "look" | "soft" }[]; top?: number }) {
  const most = top ?? Math.max(...rows.map((r) => r.value), 1e-9);
  return (
    <ul className="k-bars">
      {rows.map((r, i) => (
        <li key={i}><span className="k-bars-name">{r.name}</span><span className="k-bars-track" aria-hidden><span data-tone={r.tone} style={{ width: `${Math.max(1, Math.min(100, (r.value / most) * 100))}%` }} /></span><b>{r.shown}</b></li>
      ))}
    </ul>
  );
}

// Acts are the buttons that belong together. They wrap; on a phone each takes
// the whole line.
export function Acts({ children }: { children: ReactNode }) { return <div className="k-acts">{children}</div>; }

// Lines are things of one kind under each other, with an even gap. A long
// list to pick from (Entry) shows its first ones, with the one picked, until
// all are asked for, so the card beside it isn't pulled apart.
export function Lines({ children, label }: { children: ReactNode; label?: string }) {
  const [all, setAll] = useState(false);
  const items = Children.toArray(children), long = items.length > atFirst + 2 && items.every(isEntry);
  if (items.length === 0) return null;
  const shown = long && !all ? items.filter((x, i) => i < atFirst || (isEntry(x) && x.props.on)) : items;
  return (
    <>
      <div className="k-lines" role={label ? "group" : undefined} aria-label={label}>{shown}</div>
      {long && <More onClick={() => setAll(!all)}>{all ? t("Show fewer") : t("Show all {n}", { n: items.length })}</More>}
    </>
  );
}

// How many things a long list shows at first.
const atFirst = 8;
const isEntry = (x: ReactNode): x is ReactElement<{ on: boolean }> => isValidElement(x) && x.type === Entry;

// Wide keeps a table that may be wider than its card inside the card: it
// scrolls on its own, and the keyboard can scroll it too.
export function Wide({ label, children }: { label: string; children: ReactNode }) {
  return <div className="k-wide" role="region" aria-label={label} tabIndex={0}>{children}</div>;
}

// More is a quiet link-like button, for "Show all 42".
export function More({ onClick, children }: { onClick: () => void; children: ReactNode }) {
  return <Anchor component="button" type="button" fw={650} onClick={onClick} className="self-start">{children}</Anchor>;
}

export { Page, PageTitle };
