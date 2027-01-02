import { id as all } from "../id";
import { data } from "./data";
import { frame } from "./frame";
import { history } from "./history";
import { models } from "./models";
import { teach } from "./teach";
import { use } from "./use";

// Every Indonesian text: one file for each part of the app, on top of the
// older texts in ../id.ts.
export const id: Record<string, string> = { ...all, ...frame, ...teach, ...history, ...models, ...use, ...data };
