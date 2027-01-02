import "./build.css";
import { Badge, Text, Title, Tooltip, UnstyledButton } from "@mantine/core";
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
export function StepHead({ small, title, hint }: { icon?: Icon; small: string; title: string; hint: string }) {
  return (
    <div className="step-head">
      <span className="k-says">{small}</span>
      <Title order={2}>{title}</Title>
      <p className="k-says">{hint}</p>
    </div>
  );
}

// bold marks a value to stand out in a sentence that Sentence shows, so
// the whole sentence stays one piece of text to translate.
export const bold = (v: string | number) => `\u0001${v}\u0002`;
export function Sentence({ children }: { children: string }) {
  return <>{children.split(/(\u0001[^\u0002]*\u0002)/).map((p, i) => p.startsWith("\u0001") ? <b key={i} className="font-semibold text-[var(--mantine-color-text)]">{p.slice(1, -1)}</b> : p)}</>;
}

// StepTrack is the row of steps across the top, one box each: done ones
// ticked, the open one marked, two by two where there is no room.
// needs says what each step still misses, or "": an earlier step that
// misses something turns orange and says what.
export function StepTrack({ steps, at, needs, canJump, onPick, says }: { steps: string[]; at: number; needs: string[]; canJump: boolean; onPick: (i: number) => void; says?: string[] }) {
  return (
    <ol className="step-track" aria-label={t("Steps")}>
      {steps.map((name, i) => {
        const current = i === at, past = i < at, warn = past && !!needs[i];
        // A later step opens only once every step before it is done.
        const reach = i <= at || (canJump && needs.slice(0, i).every((n) => !n));
        return (
          <li key={name}>
            <Tooltip label={needs[i]} disabled={!warn} multiline w={260} withArrow>
              <UnstyledButton className="k-pick" onClick={() => reach && onPick(i)} disabled={!reach} aria-current={current ? "step" : undefined} aria-description={warn ? needs[i] : undefined} data-warn={warn || undefined} data-on={current || undefined}>
                <span className="step-dot" aria-hidden>{warn ? "!" : past ? <IconCheck size={15} stroke={3} /> : i + 1}</span>
                <span className="min-w-0 flex-1">
                  <b className="k-name">{name}</b>
                  {(warn ? needs[i] : says?.[i]) && <span className="k-says">{warn ? needs[i] : says?.[i]}</span>}
                </span>
              </UnstyledButton>
            </Tooltip>
          </li>
        );
      })}
    </ol>
  );
}
