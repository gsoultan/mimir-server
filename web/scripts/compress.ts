// Stores a Brotli and a gzip copy next to each script, style sheet and
// other text file the build writes to dist, so the Go server can send the
// smallest one a browser takes without compressing on every request.
// index.html is left alone: it is small and changes with every release.
import { readdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const dist = new URL("../dist/", import.meta.url).pathname;
const kinds = /\.(js|mjs|css|svg|json|webmanifest)$/;
// Below this, compressing saves less than the extra file costs.
const minBytes = 1024;

let before = 0;
let after = 0;
for (const name of await readdir(dist, { recursive: true })) {
  if (!kinds.test(name) || name.startsWith("wasm/")) continue;
  const file = join(dist, name);
  const raw = await readFile(file);
  if (raw.length < minBytes) continue;
  const br = brotliCompressSync(raw, {
    params: {
      [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
      [constants.BROTLI_PARAM_SIZE_HINT]: raw.length,
    },
  });
  const gz = gzipSync(raw, { level: 9 });
  await writeFile(file + ".br", br);
  await writeFile(file + ".gz", gz);
  before += raw.length;
  after += br.length;
}
const kb = (n: number) => `${Math.round(n / 1024)} KB`;
console.log(`compressed ${kb(before)} of files to ${kb(after)} with Brotli`);
