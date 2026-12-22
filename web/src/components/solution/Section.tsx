import "./build.css";
import { Badge, Group, Text, ThemeIcon, Tooltip, UnstyledButton } from "@mantine/core";
import { IconCheck, IconChevronDown, IconChevronUp, type Icon } from "@tabler/icons-react";
import { createContext, useContext, useEffect, useState, type ReactNode } from "react";

import { t } from "../../i18n";

// ShowProblems is on once Next or Save was pressed while something was
// missing: the sections that miss something then open by themselves.
export const ShowProblems = createContext(0);

// Section is one setting of the builder: a line with what it is and, in
// plain words, what it is set to. Opened, it shows its fields. need says
// it can't be left as it is; it then starts open and is marked.
export function Section({ icon: I, title, says, tag, need, start, id, children }: {
  icon: Icon; title: string; says: ReactNode; tag?: string; need?: boolean; start?: boolean; id?: string; children: ReactNode;
}) {
  const [open, setOpen] = useState(!!start || !!need);
  const asked = useContext(ShowProblems);
  useEffect(() => { if (asked && need) setOpen(true); }, [asked, need]);
  // Another part of the page can ask for a section, such as the preview's
  // "Add names".
  useEffect(() => {
    if (!id) return;
    const f = (e: Event) => { if ((e as CustomEvent<string>).detail === id) setOpen(true); };
    window.addEventListener("open-section", f);
    return () => window.removeEventListener("open-section", f);
  }, [id]);
  const Chevron = open ? IconChevronUp : IconChevronDown;
  return (
    <div className="sec" data-open={open || undefined} id={id}>
      <button type="button" className="sec-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="sec-ic"><I size={18} stroke={1.8} /></span>
        <span className="min-w-0 flex-1">
          <Text size="sm" fw={650} lh={1.35} component="span" className="block break-words">{title}</Text>
          <Text size="sm" c="dimmed" lh={1.35} component="span" className="block break-words">{says}</Text>
        </span>
        {need ? <Badge size="sm" color="orange" className="shrink-0">{t("Needed")}</Badge>
          : tag && <Badge size="sm" color="gray" className="shrink-0 max-sm:!hidden">{tag}</Badge>}
        <Chevron size={18} color="var(--mimir-faint)" className="shrink-0" />
      </button>
      {open && <div className="sec-body">{children}</div>}
    </div>
  );
}

// openSection opens the section with an id and brings it into view.
export function openSection(id: string) {
  window.dispatchEvent(new CustomEvent("open-section", { detail: id }));
  requestAnimationFrame(() => document.getElementById(id)?.scrollIntoView({ block: "center", behavior: "smooth" }));
}

// Two lays fields out two to a row where there is room.
export const Two = ({ children }: { children: ReactNode }) => <div className="two">{children}</div>;

// StepHead is what a step is and what it is for.
export function StepHead({ icon: I, small, title, hint }: { icon: Icon; small: string; title: string; hint: string }) {
  return (
    <div className="p-5 pb-4">
      <Group gap="sm" wrap="nowrap">
        <ThemeIcon size={40} radius="md" variant="light" className="shrink-0"><I size={22} /></ThemeIcon>
        <div className="min-w-0">
          <Text size="xs" c="dimmed" lh={1.3}>{small}</Text>
          <Text fw={650} fz={17} lh={1.3} component="h2">{title}</Text>
        </div>
      </Group>
      <Text size="sm" mt="md" c="dimmed" lh={1.55}>{hint}</Text>
    </div>
  );
}

// bold marks a value to stand out in a sentence that Sentence shows, so
// the whole sentence stays one piece of text to translate.
export const bold = (v: string | number) => `\u0001${v}\u0002`;
export function Sentence({ children }: { children: string }) {
  return <>{children.split(/(\u0001[^\u0002]*\u0002)/).map((p, i) => p.startsWith("\u0001") ? <b key={i} className="font-semibold text-[var(--mantine-color-text)]">{p.slice(1, -1)}</b> : p)}</>;
}

// StepTrack is the row of steps across the top: done ones ticked, the open
// one filled, joined by lines. On a phone it is one thin bar.
// needs says what each step still misses, or "": an earlier step that
// misses something turns orange and says what on hover.
export function StepTrack({ steps, at, needs, canJump, onPick }: { steps: string[]; at: number; needs: string[]; canJump: boolean; onPick: (i: number) => void }) {
  return (
    <div className="@container">
      <ol className="m-0 hidden list-none items-center gap-2 p-0 md:flex @3xl:gap-3" aria-label={t("Steps")}>
        {steps.map((name, i) => {
          const current = i === at, past = i < at, warn = past && !!needs[i];
          // A later step opens only once every step before it is done.
          const reach = i <= at || (canJump && needs.slice(0, i).every((n) => !n));
          return (
            <li key={name} className={`flex min-w-0 items-center gap-2 @3xl:gap-3 ${i < steps.length - 1 ? "flex-auto" : ""}`}>
              <Tooltip label={needs[i]} disabled={!warn} multiline w={260} withArrow>
                <UnstyledButton onClick={() => reach && onPick(i)} disabled={!reach} aria-current={current ? "step" : undefined} aria-description={warn ? needs[i] : undefined}
                  className="flex shrink-0 items-center gap-2 disabled:cursor-default">
                  <span className={`grid h-7 w-7 place-items-center rounded-full text-xs font-bold transition-colors ${
                    current ? "bg-[var(--mantine-primary-color-filled)] text-[var(--mantine-primary-color-contrast)]"
                    : warn ? "bg-[var(--mantine-color-orange-light)] text-[var(--mantine-color-orange-light-color)]"
                    : past ? "bg-[var(--mantine-primary-color-light)] text-[var(--mantine-primary-color-light-color)]"
                    : "bg-[var(--mimir-sunken)] text-[var(--mantine-color-dimmed)]"}`}>
                    {warn ? "!" : past ? <IconCheck size={15} stroke={2.5} /> : i + 1}
                  </span>
                  <Text size="sm" fw={current ? 650 : 500} c={current ? undefined : "dimmed"} component="span" className={current ? "" : "@max-[620px]:sr-only"}>{name}</Text>
                </UnstyledButton>
              </Tooltip>
              {i < steps.length - 1 && <span aria-hidden className="h-px min-w-4 flex-1 bg-[var(--mantine-color-default-border)]" />}
            </li>
          );
        })}
      </ol>
      <div className="grid gap-1.5 md:hidden" style={{ gridTemplateColumns: `repeat(${steps.length}, 1fr)` }} role="img" aria-label={t("Step {n} of {m}", { n: at + 1, m: steps.length })}>
        {steps.map((name, i) => <span key={name} className="h-1 rounded-full" style={{ background: i <= at ? "var(--mantine-primary-color-filled)" : "var(--mantine-color-default-border)" }} />)}
      </div>
    </div>
  );
}
