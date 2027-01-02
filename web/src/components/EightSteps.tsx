import type { ReactNode } from "react";

import { steps } from "../lib/steps";

// EightSteps shows the whole way from data to a model that keeps itself
// good. first says what the first step is for what people have; lit colours
// it, where a button below starts it.
export function EightSteps({ first, lit }: { first?: ReactNode; lit?: boolean }) {
  return (
    <div className="k-way-in"><ol className="k-way">
      {steps.map((s, i) => <li key={s.id} data-first={(lit && i === 0) || undefined}><span className="k-way-dot" aria-hidden>{i + 1}</span><b>{s.name}</b><span className="k-says">{i === 0 && first ? first : s.says}</span></li>)}
    </ol></div>
  );
}
