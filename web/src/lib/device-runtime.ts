// The browser runtime (rust/crates/mimir-wasm) as plain functions. What
// goes in and out lies on numbered shelves in its memory: the answer on 0,
// a model or question as JSON on 1, weights or a photo on 2, a sound on 3
// and a model's id on 4.

import type { Reply } from "./device-shared";

type Exports = {
  memory: WebAssembly.Memory;
  mimir_room(shelf: number, len: number): number;
  mimir_said(): number;
  mimir_load(): number;
  mimir_predict(): number;
  mimir_unload(): number;
};

export type Question = { fields?: Record<string, string>; input?: number[]; topK: number };
export type Answer = Omit<Extract<Reply, { ms: number }>, "ms">;

export class Runtime {
  private constructor(private readonly x: Exports) {}

  static async start(wasm: BufferSource): Promise<Runtime> {
    const instance = await WebAssembly.instantiate(await WebAssembly.compile(wasm), {});
    return new Runtime(instance.exports as unknown as Exports);
  }

  // load readies a model, described as device-shared's device() does, with
  // its weights file.
  load(model: string, weights: Uint8Array): void {
    this.put(1, utf8(model));
    this.put(2, weights);
    this.said(this.x.mimir_load());
  }

  predict(id: string, q: Question, photo?: Uint8Array, sound?: Uint8Array): Answer {
    this.put(4, utf8(id));
    this.put(1, utf8(JSON.stringify(q)));
    if (photo) this.put(2, photo);
    if (sound) this.put(3, sound);
    return this.said(this.x.mimir_predict()) as Answer;
  }

  unload(id: string): void {
    this.put(4, utf8(id));
    this.said(this.x.mimir_unload());
  }

  private put(shelf: number, bytes: Uint8Array): void {
    const at = this.x.mimir_room(shelf, bytes.length);
    // Making room can move the memory, so it is looked up after.
    new Uint8Array(this.x.memory.buffer, at, bytes.length).set(bytes);
  }

  private said(len: number): unknown {
    const v = JSON.parse(new TextDecoder().decode(new Uint8Array(this.x.memory.buffer, this.x.mimir_said(), len))) as { error?: string };
    if (v.error) throw new Error(v.error);
    return v;
  }
}

function utf8(s: string): Uint8Array {
  return new TextEncoder().encode(s);
}
