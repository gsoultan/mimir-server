import { useLocalStorage } from "@mantine/hooks";

import type { StepId } from "./steps";

// Where someone stopped while making a model, so Home can offer to go on.
// It stays on this device. href must open the same step with the same data.
export type Unfinished = { name: string; step: StepId; href: string; at: number };

const key = "mimir.unfinished";

// keepPlace remembers the step someone is on; leave it out once the model
// is being taught, or when they start over.
export function keepPlace(at?: Omit<Unfinished, "at">) {
  try {
    if (at) localStorage.setItem(key, JSON.stringify({ ...at, at: Date.now() }));
    else localStorage.removeItem(key);
  } catch {
    // Without storage there is nothing to go on with later.
  }
}

// useUnfinished is the last place someone stopped, for two weeks.
export function useUnfinished(): [Unfinished | undefined, () => void] {
  const [u, , forget] = useLocalStorage<Unfinished | undefined>({ key, getInitialValueInEffect: false, deserialize: (v) => { try { return v ? JSON.parse(v) as Unfinished : undefined; } catch { return undefined; } } });
  return [u && Date.now() - u.at < 14 * 86_400_000 ? u : undefined, forget];
}
