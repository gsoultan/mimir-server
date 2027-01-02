import { afterEach, beforeEach, expect, test } from "bun:test";
import { Code, ConnectError } from "@connectrpc/connect";

import { PartSize, upload } from "./upload";

// Server is a stand-in for the server's side of tus. Each thing in goes
// happens to one request, the first to the first, before any goes well.
type Went = "lost" | "lost halfway" | "answer lost" | { status: number; says?: object };
let goes: Went[] = [];
let asked: string[] = [];
let file: Uint8Array | undefined;
let has = 0;

class Request {
  upload: { onprogress?: (e: { loaded: number }) => void } = {};
  onload?: () => void;
  onerror?: () => void;
  onabort?: () => void;
  status = 0;
  responseText = "";
  #method = "";
  #sent: Record<string, string> = {};
  #got: Record<string, string> = {};
  #ended = false;
  open(method: string, _url: string) { this.#method = method; }
  setRequestHeader(name: string, value: string) { this.#sent[name] = value; }
  getResponseHeader(name: string) { return this.#got[name] ?? null; }
  abort() { if (!this.#ended) { this.#ended = true; this.onabort?.(); } }
  async send(body?: Blob) {
    const went = goes.shift();
    asked.push(`${this.#method}${body ? ` ${this.#sent["Upload-Offset"]}+${body.size}` : ""}`);
    const bytes = body ? new Uint8Array(await body.arrayBuffer()) : undefined;
    if (this.#ended) return;
    this.#ended = true;
    if (went === "lost") return this.onerror?.();
    if (typeof went === "object") {
      this.status = went.status;
      this.responseText = JSON.stringify(went.says ?? "");
      return this.onload?.();
    }
    this.#take(went === "lost halfway" ? bytes?.subarray(0, bytes.length / 2) : bytes);
    if (went) return this.onerror?.();
    this.onload?.();
  }
  #take(bytes?: Uint8Array) {
    if (this.#method === "POST") {
      [file, has] = [new Uint8Array(Number(this.#sent["Upload-Length"])), 0];
      [this.status, this.#got] = [201, { Location: "/api/uploads/one" }];
    } else if (!file) this.status = 404;
    else if (this.#method === "DELETE") [this.status, file] = [204, undefined];
    else if (this.#method === "PATCH" && Number(this.#sent["Upload-Offset"]) !== has) this.status = 409;
    else {
      if (bytes) { file.set(bytes, has); has += bytes.length; this.upload.onprogress?.({ loaded: bytes.length }); }
      [this.status, this.#got] = [this.#method === "PATCH" ? 204 : 200, { "Upload-Offset": String(has) }];
    }
  }
}

const real = globalThis.XMLHttpRequest;
beforeEach(() => {
  [goes, asked, file, has] = [[], [], undefined, 0];
  globalThis.XMLHttpRequest = Request as unknown as typeof XMLHttpRequest;
});
afterEach(() => { globalThis.XMLHttpRequest = real; });

const made = (size: number) => new Blob([Uint8Array.from({ length: size }, (_, i) => (i * 7) % 251)]);
const same = async (b: Blob) => expect(Buffer.from(file!).equals(Buffer.from(await b.arrayBuffer()))).toBe(true);
const MB = 1024 * 1024;
const quick = [0, 0, 0];

test("a file goes in parts", async () => {
  const b = made(2 * PartSize + 5);
  const heard: number[] = [];
  expect(await upload(b, (n) => heard.push(n))).toBe("one");
  expect(asked).toEqual(["POST", `PATCH 0+${PartSize}`, `PATCH ${PartSize}+${PartSize}`, `PATCH ${2 * PartSize}+5`]);
  await same(b);
  expect(heard).toEqual([...heard].sort((x, y) => x - y));
  expect(heard.at(-1)).toBe(1);
});

test("it goes on from what came when the connection is lost", async () => {
  const b = made(PartSize + 5);
  goes = ["lost", undefined!, "lost halfway", "lost", undefined!, "answer lost"];
  const waited: number[] = [];
  expect(await upload(b, (n, waiting) => { if (waiting) waited.push(n); }, undefined, quick)).toBe("one");
  expect(asked).toEqual(["POST", "POST", `PATCH 0+${PartSize}`, "HEAD", "HEAD", `PATCH ${4 * MB}+${4 * MB}`, "HEAD", `PATCH ${PartSize}+5`]);
  expect(waited).toEqual([0, 0, 0, 4 * MB / b.size]);
  await same(b);
});

test("parts get smaller when something on the way takes no large ones", async () => {
  const b = made(3 * MB);
  goes = [undefined!, { status: 413 }, undefined!, { status: 413 }, undefined!, { status: 413 }];
  await upload(b, () => {}, undefined, [0, 0, 0, 0]);
  expect(asked.filter((a) => a.startsWith("PATCH"))).toEqual([`PATCH 0+${3 * MB}`, `PATCH 0+${3 * MB}`, `PATCH 0+${2 * MB}`, `PATCH 0+${MB}`, `PATCH ${MB}+${MB}`, `PATCH ${2 * MB}+${MB}`]);
  await same(b);
});

test("it gives up after a while, and sending it again goes on from there", async () => {
  const b = made(PartSize + 5);
  goes = [undefined!, undefined!, "lost", "lost", "lost", "lost"];
  const err = await upload(b, () => {}, undefined, quick).catch((e) => e as ConnectError);
  expect(ConnectError.from(err).code).toBe(Code.Unavailable);
  asked = [];
  expect(await upload(b, () => {}, undefined, quick)).toBe("one");
  expect(asked).toEqual(["HEAD", `PATCH ${PartSize}+5`]);
  await same(b);
});

test("what it can't go on with, it starts again", async () => {
  const b = made(10);
  goes = [undefined!, "lost", "lost", "lost", "lost"];
  await upload(b, () => {}, undefined, quick).catch(() => {});
  [file, asked] = [undefined, []];
  await upload(b, () => {}, undefined, quick);
  expect(asked).toEqual(["HEAD", "POST", "PATCH 0+10"]);
});

test("what the server says stops it", async () => {
  goes = [{ status: 429, says: { code: "resource_exhausted", message: "This file is larger than the 5 MB this server takes." } }];
  const err = ConnectError.from(await upload(made(10), () => {}, undefined, quick).catch((e) => e as Error));
  expect([err.code, err.rawMessage, asked.length]).toEqual([Code.ResourceExhausted, "This file is larger than the 5 MB this server takes.", 1]);

  asked = [];
  goes = [undefined!, { status: 401, says: { code: "unauthenticated", message: "Sign in first." } }];
  const out = ConnectError.from(await upload(made(10), () => {}, undefined, quick).catch((e) => e as Error));
  expect([out.code, out.rawMessage]).toEqual([Code.Unauthenticated, "Sign in first."]);
  expect(asked).toEqual(["POST", "PATCH 0+10", "DELETE"]);
});

test("Stop throws away what was sent, also while it waits", async () => {
  for (const pauses of [quick, [60_000]]) {
    [asked, goes] = [[], [undefined!, undefined!, "lost"]];
    const ctl = new AbortController();
    const going = upload(made(PartSize + 5), (n, waiting) => { if (pauses === quick ? n > 0.5 : waiting) ctl.abort(); }, ctl.signal, pauses);
    expect(ConnectError.from(await going.catch((e) => e as Error)).code).toBe(Code.Canceled);
    expect(asked.at(-1)).toBe("DELETE");
  }
});

test("a file that changed since it was picked says so", async () => {
  const b = made(10);
  const gone = { size: 10, slice: () => Object.assign(b.slice(0, 10), { slice: () => ({ arrayBuffer: () => Promise.reject(new Error("NotReadableError")) }) }) } as unknown as Blob;
  goes = [undefined!, "lost"];
  const err = ConnectError.from(await upload(gone, () => {}, undefined, quick).catch((e) => e as Error));
  expect(err.rawMessage).toContain("can't read that file any more");
});
