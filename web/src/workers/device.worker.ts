// Answers with models saved on this device, using the browser runtime
// (rust/crates/mimir-wasm). It keeps the runtime in the browser's cache, so
// it starts with no network once it has been downloaded.
import { Runtime } from "../lib/device-runtime";
import { modelsCache, oldRuntimeCache, runtimeCache, type Ask, type Reply, type Request } from "../lib/device-shared";

let started: Promise<Runtime> | undefined;
const loaded = new Map<string, string>(); // model id to what it was loaded as (device JSON)

// runtime finds the browser runtime's name: from the server when it can be
// reached, otherwise the one downloaded last.
async function runtime(cache: Cache): Promise<string> {
  try {
    const res = await fetch("/wasm/runtime.json", { cache: "no-cache" });
    if (!res.ok) throw new Error(res.statusText);
    const { wasm } = (await res.json()) as { wasm: string };
    await cache.put("/wasm/runtime.json", new Response(JSON.stringify({ wasm }), { headers: { "content-type": "application/json" } }));
    return wasm;
  } catch {
    const res = await cache.match("/wasm/runtime.json");
    if (!res) throw new Error("This device hasn't downloaded the runtime yet. Connect to the server once, then try again.");
    return ((await res.json()) as { wasm: string }).wasm;
  }
}

async function start(): Promise<Runtime> {
  const cache = await caches.open(runtimeCache);
  const name = await runtime(cache);
  const url = `/wasm/${name}`;
  let res = await cache.match(url);
  if (!res) {
    res = await fetch(url);
    if (!res.ok) throw new Error("Couldn't download the runtime. Check that you're online.");
    await cache.put(url, res.clone());
    // An older runtime isn't needed anymore.
    await caches.delete(oldRuntimeCache);
    for (const req of await cache.keys()) {
      const path = new URL(req.url).pathname;
      if (path !== url && path !== "/wasm/runtime.json") await cache.delete(req);
    }
  }
  return Runtime.start(await res.arrayBuffer());
}

async function load(mimir: Runtime, id: string): Promise<void> {
  const res = await (await caches.open(modelsCache)).match(`/device/models/${id}`);
  if (!res) throw new Error("This model isn't saved on this device anymore.");
  const model = decodeURIComponent(res.headers.get("x-mimir-device") ?? "");
  // Loaded again when anything it answers by changes: new weights, or a
  // new cut-off saved with the same ones.
  if (loaded.get(id) === model) return;
  mimir.load(model, new Uint8Array(await res.arrayBuffer()));
  loaded.set(id, model);
}

async function ask(q: Ask): Promise<Reply> {
  started ??= start().catch((err: unknown) => { started = undefined; throw err; });
  const mimir = await started;
  await load(mimir, q.id);
  const t = performance.now();
  const answer = mimir.predict(q.id, { fields: q.fields, input: q.input, topK: q.topK }, q.photo, q.sound);
  return { ...answer, ms: performance.now() - t };
}

self.onmessage = async (e: MessageEvent<Request>) => {
  const r = e.data;
  try {
    if (r.type === "forget") {
      loaded.delete(r.id);
      if (started) (await started).unload(r.id);
      return;
    }
    self.postMessage({ seq: r.seq, reply: await ask(r) });
  } catch (err) {
    // A runtime that broke down can't go on; the next question starts anew.
    if (err instanceof WebAssembly.RuntimeError) {
      started = undefined;
      loaded.clear();
    }
    self.postMessage({ seq: r.seq, reply: { error: err instanceof Error ? err.message : String(err) } });
  }
};
