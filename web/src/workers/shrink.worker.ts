// Draws one photo at a time at other sizes, off the main thread.

export type Job = { photo: Blob; sides: number[] };
// The photo as a JPG for each of the sides, or none when it can't be read.
export type Answer = Uint8Array<ArrayBuffer>[];

self.onmessage = async (e: MessageEvent<Job>) => {
  let out: Answer = [];
  try { out = await draw(e.data); } catch { /* It is sent as it is, and the server says what is wrong. */ }
  self.postMessage(out, { transfer: out.map((b) => b.buffer) });
};

async function draw({ photo, sides }: Job): Promise<Answer> {
  // A phone saves a photo on its side with a note of how it was held. It is
  // drawn upright, since the drawn one has no such note.
  const whole = await createImageBitmap(photo, { imageOrientation: "from-image" });
  const out: Answer = [];
  try {
    for (const side of sides) out.push(await at(whole, side));
  } finally {
    whole.close();
  }
  return out;
}

// at is the photo with its longer side that long, or as long as it is.
async function at(whole: ImageBitmap, side: number): Promise<Uint8Array<ArrayBuffer>> {
  const scale = Math.min(1, side / Math.max(whole.width, whole.height));
  const [w, h] = [whole.width, whole.height].map((n) => Math.max(1, Math.round(n * scale))) as [number, number];
  let from: ImageBitmap | OffscreenCanvas = whole;
  // By halves, so that every dot of a large photo counts in every browser.
  while (from.width >= 2 * w && from.height >= 2 * h && from.width > 2 && from.height > 2) {
    from = sized(from, Math.ceil(from.width / 2), Math.ceil(from.height / 2));
  }
  const blob = await sized(from, w, h).convertToBlob({ type: "image/jpeg", quality: 0.9 });
  return new Uint8Array(await blob.arrayBuffer());
}

function sized(from: ImageBitmap | OffscreenCanvas, w: number, h: number): OffscreenCanvas {
  const to = new OffscreenCanvas(w, h);
  const g = to.getContext("2d", { alpha: false });
  if (!g) throw new Error("no canvas");
  g.imageSmoothingQuality = "high";
  g.drawImage(from, 0, 0, w, h);
  return to;
}
