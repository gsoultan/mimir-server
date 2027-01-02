// Sends a large file in parts, as tus 1.0.0 says (https://tus.io), so that a
// dropped connection costs at most the part that was on its way.
import { Code, ConnectError } from "@connectrpc/connect";

import { t } from "../i18n";

// PartSize is how much of a file goes in one request, and least is how small
// a part gets when larger ones don't come through.
export const PartSize = 8 * 1024 * 1024;
const least = 1024 * 1024;

// waits is how long to wait before each next try, in milliseconds. It gives
// up after about five minutes in which nothing came through.
const waits = [1000, 2000, 4000, 8000, 15_000, ...Array<number>(9).fill(30_000)];

// Sent hears how much of the file is there, from 0 to 1, and whether the
// connection was lost and it waits to go on.
export type Sent = (part: number, waiting: boolean) => void;

// Answer is what the server says to one request. Its status is 0 when there
// was no answer.
type Answer = { status: number; says?: { code?: string; message?: string }; header: (name: string) => string | null };

// begun is where a file was going that stopped for want of a connection, so
// that sending it once more goes on from there.
const begun = new WeakMap<Blob, string>();

// upload sends file to the server, and gives the id that CreateModel,
// CreateDataset and AddMedia take in place of its bytes. The browser reads the
// file from the disk part by part, so it never is in the page's memory. It
// stops, and throws what was sent away, when signal says so.
export async function upload(file: Blob, sent: Sent, signal?: AbortSignal, pauses = waits): Promise<string> {
  let [at, tries] = [0, 0];
  // ask makes a request until it goes well, or fails for good.
  const ask = async (well: number, ...request: Parameters<typeof call>): Promise<Answer> => {
    for (;;) {
      const a = await call(...request);
      if (a.status === well) return a;
      if (!passes(a)) throw wrong(a);
      await again(a);
    }
  };
  // again waits before the next try, or gives up with what the server said.
  const again = async (a: Answer) => {
    const wait = pauses[tries++];
    if (wait === undefined) throw wrong(a);
    sent(at / file.size, true);
    await pause(wait, signal);
  };
  const offset = (a: Answer) => Number(a.header("Upload-Offset") ?? at);

  let place = begun.get(file);
  if (place) at = await ask(200, "HEAD", place, {}, signal).then(offset, () => { place = undefined; return 0; });
  place ??= (await ask(201, "POST", "/api/uploads", { "Upload-Length": String(file.size) }, signal)).header("Location") ?? "";
  let size = PartSize;
  try {
    while (at < file.size) {
      sent(at / file.size, false);
      const here = at;
      const part = file.slice(at, at + size);
      let a = await call("PATCH", place, { "Upload-Offset": String(at), "Content-Type": "application/offset+octet-stream" }, signal, part, (n) => sent(Math.min(1, (here + n) / file.size), false));
      if (a.status !== 204) {
        // What the server says of the part itself is no reason to stop:
        // it may have come in half, or have come twice.
        if (!passes(a) && a.status !== 400 && a.status !== 409) throw wrong(a);
        await still(part);
        size = Math.max(least, size / 2);
        await again(a);
        a = await ask(200, "HEAD", place, {}, signal);
      }
      at = offset(a);
      if (at > here) tries = 0;
    }
  } catch (err) {
    if (ConnectError.from(err).code === Code.Unavailable) begun.set(file, place);
    else void call("DELETE", place, {});
    throw err;
  }
  begun.delete(file);
  return place.split("/").pop()!;
}

// discard throws away what was sent, for when the server won't take it after
// all. Nothing happens when it isn't there any more.
export function discard(id: string) {
  void call("DELETE", `/api/uploads/${id}`, {});
}

// call makes one request.
function call(method: string, url: string, headers: Record<string, string>, signal?: AbortSignal, body?: Blob, progress?: (sent: number) => void): Promise<Answer> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(stopped());
    const xhr = new XMLHttpRequest();
    const stop = () => xhr.abort();
    const end = (finish: () => void) => () => { signal?.removeEventListener("abort", stop); finish(); };
    xhr.open(method, url);
    xhr.setRequestHeader("Tus-Resumable", "1.0.0");
    for (const [name, value] of Object.entries(headers)) xhr.setRequestHeader(name, value);
    if (progress) xhr.upload.onprogress = (e) => progress(e.loaded);
    xhr.onload = end(() => resolve({ status: xhr.status, says: read(xhr.responseText), header: (name) => xhr.getResponseHeader(name) }));
    xhr.onerror = end(() => resolve({ status: 0, header: () => null }));
    xhr.onabort = end(() => reject(stopped()));
    signal?.addEventListener("abort", stop);
    xhr.send(body);
  });
}

function read(text: string): Answer["says"] {
  try {
    return JSON.parse(text) as Answer["says"];
  } catch {
    return undefined;
  }
}

// passes says whether a request may go well later: the connection was lost,
// the server is busy, or something between here and the server said no.
function passes(a: Answer): boolean {
  if (a.says?.code) return a.says.code === "unavailable";
  return a.status === 0 || a.status === 408 || a.status === 413 || a.status === 423 || a.status === 429 || a.status >= 500;
}

// pause waits for ms, or until the browser is online again.
function pause(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(stopped());
    const done = (finish: () => void) => () => {
      clearTimeout(timer);
      removeEventListener("online", go);
      signal?.removeEventListener("abort", stop);
      finish();
    };
    const [go, stop] = [done(resolve), done(() => reject(stopped()))];
    const timer = setTimeout(go, ms);
    addEventListener("online", go);
    signal?.addEventListener("abort", stop);
  });
}

// still checks that the file can be read: one that was changed, moved or
// unplugged since it was picked fails just like a lost connection.
async function still(part: Blob) {
  try {
    await part.slice(0, 1).arrayBuffer();
  } catch {
    throw new ConnectError(t("mimir can't read that file any more. It may have changed or moved since you picked it. Pick it again."), Code.FailedPrecondition);
  }
}

const stopped = () => new ConnectError("", Code.Canceled);

function wrong(a: Answer): ConnectError {
  const says = a.says?.message;
  switch (a.says?.code ?? a.status) {
    case "invalid_argument": return new ConnectError(says ?? "", Code.InvalidArgument);
    case "unauthenticated":
    case 401: return new ConnectError(says ?? t("You're signed out. Sign in, and send the file again."), Code.Unauthenticated);
    case "permission_denied": return new ConnectError(says ?? "", Code.PermissionDenied);
    case "not_found":
    case 404: return new ConnectError(says ?? t("That upload isn't here any more. Send the file again."), Code.NotFound);
    case "failed_precondition": return new ConnectError(says ?? "", Code.FailedPrecondition);
    case "resource_exhausted":
    case 413: return new ConnectError(says ?? "", Code.ResourceExhausted);
    case "internal": return new ConnectError(says ?? "", Code.Internal);
    case "unavailable": return new ConnectError(says ?? "", Code.Unavailable);
    default: return new ConnectError("", a.status === 0 || a.status >= 500 ? Code.Unavailable : Code.Unknown);
  }
}
