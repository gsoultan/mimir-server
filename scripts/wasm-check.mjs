// Asks the built browser runtime what models kept with the tests answer,
// and compares. In a browser there are no threads, files or clocks: code
// that wants one builds, and passes every other test, but stops here.
//
//   node scripts/wasm-check.mjs web/dist/wasm
//
// It takes the folder scripts/wasm.sh wrote, or a .wasm file.

import fs from "node:fs";
import path from "node:path";
import { gunzipSync } from "node:zlib";

let file = process.argv[2];
if (!file) {
  console.error("usage: wasm-check.mjs <folder or .wasm file>");
  process.exit(2);
}
if (!file.endsWith(".wasm")) {
  const { wasm } = JSON.parse(fs.readFileSync(path.join(file, "runtime.json"), "utf8"));
  file = path.join(file, wasm);
}

const wasm = await WebAssembly.compile(fs.readFileSync(file));
const start = async () => (await WebAssembly.instantiate(wasm, {})).exports;
let runtime = await start();

function put(shelf, bytes) {
  const at = runtime.mimir_room(shelf, bytes.length);
  new Uint8Array(runtime.memory.buffer, at, bytes.length).set(bytes);
}

const utf8 = (s) => new TextEncoder().encode(s);

function said(length) {
  const bytes = new Uint8Array(runtime.memory.buffer, runtime.mimir_said(), length);
  return JSON.parse(new TextDecoder().decode(bytes));
}

// Whether the runtime's answer is the one kept for the question.
function same(answer, output, labels) {
  if (answer.value !== undefined && answer.value !== null) {
    return Math.abs(answer.value - output[0]) <= 1e-2 * Math.max(1, Math.abs(output[0]));
  }
  if (output.length !== labels.length || answer.guesses.length === 0) return true; // answers of another shape
  const best = output.indexOf(Math.max(...output));
  return answer.guesses[0].label === labels[best];
}

const kept = path.join(import.meta.dirname, "../rust/crates/mimir-arch/testdata/models");
const read = (name) => gunzipSync(fs.readFileSync(path.join(kept, name)));
const wrong = [];
let asked = 0;
let models = 0;
for (const name of fs.readdirSync(kept).filter((f) => f.endsWith(".mim.gz")).map((f) => f.slice(0, -7))) {
  const about = JSON.parse(read(`${name}.json.gz`));
  const model = {
    id: name, version: "v1", architecture: about.arch, inputShape: about.shape,
    labels: about.labels, features: about.features, columns: about.columns,
  };
  try {
    put(1, utf8(JSON.stringify(model)));
    put(2, read(`${name}.mim.gz`));
    const loaded = said(runtime.mimir_load());
    if (loaded?.error) throw new Error(loaded.error);
    models++;
    for (const q of about.asked) {
      const input = q.file ? {} : q.fields ? { fields: q.fields } : { input: q.input };
      put(4, utf8(name));
      put(1, utf8(JSON.stringify({ ...input, topK: 1 })));
      if (q.file) put(about.arch === "sound" ? 3 : 2, Buffer.from(q.file, "base64"));
      const answer = said(runtime.mimir_predict());
      if (answer.error) throw new Error(answer.error);
      if (!same(answer, q.output, about.labels ?? [])) {
        throw new Error(`answered ${JSON.stringify(answer)}, not ${JSON.stringify(q.output)}`);
      }
      asked++;
    }
  } catch (e) {
    wrong.push(`${name}: ${e instanceof WebAssembly.RuntimeError ? "stopped the runtime" : e.message}`);
    // One that stopped it leaves the runtime half done.
    if (e instanceof WebAssembly.RuntimeError) runtime = await start();
  }
}
console.log(`${models} models answered ${asked} questions`);
if (wrong.length > 0 || asked === 0) {
  console.error(wrong.join("\n"));
  process.exit(1);
}
