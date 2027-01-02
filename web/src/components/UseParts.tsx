import type { ReactNode } from "react";

import { Tag } from "./kit";
import type { Tone } from "./ui";

// Small pieces the pages for using a model share.

const tones = { ok: "good", warn: "look", bad: "bad", busy: "busy", idle: "plain" } as const;

// ToneTag is a Tag for one of the older status tones.
export function ToneTag({ tone, children }: { tone: Tone; children: ReactNode }) {
  return <Tag tone={tones[tone]}>{children}</Tag>;
}
