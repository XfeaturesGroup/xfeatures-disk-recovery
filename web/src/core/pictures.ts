/*
 * Small pictures of found files. They are read from the very disk that is
 * being searched and drawn by the browser: a few at a time, the last asked
 * for first, since that is where the eye is now.
 */
import { fetchFile, fileUrl } from './api';
import { useStore } from './store';

interface Job {
  key: string;
  scan: number;
  id: number;
  height: number;
  /** A tiny picture from inside the file is enough. */
  tiny: boolean;
  dims: [number, number] | null;
  signal: AbortSignal;
  done: (b: ImageBitmap | null) => void;
}

const ready = new Map<string, ImageBitmap>();
const failed = new Set<string>();
const queue: Job[] = [];
let active = 0;
const AT_ONCE = 6;
const KEPT = 240;

/** Turns a picture as the camera asked and cuts off the black bars around it. */
async function upright(b: ImageBitmap, turn: number, dims: [number, number] | null, height: number): Promise<ImageBitmap> {
  const side = turn > 4;
  let [w, h] = side ? [b.height, b.width] : [b.width, b.height];
  const ratio = dims ? dims[0] / dims[1] : w / h;
  const [fw, fh] = [w, h];
  if (w / h > ratio * 1.02) w = h * ratio;
  else if (w / h < ratio * 0.98) h = w / ratio;
  const k = Math.min(1, height / h);
  const c = new OffscreenCanvas(Math.max(1, Math.round(w * k)), Math.max(1, Math.round(h * k)));
  const x = c.getContext('2d')!;
  x.scale(k, k);
  x.translate((w - fw) / 2, (h - fh) / 2);
  const m: Record<number, [number, number, number, number, number, number]> = { 2: [-1, 0, 0, 1, fw, 0], 3: [-1, 0, 0, -1, fw, fh], 4: [1, 0, 0, -1, 0, fh], 5: [0, 1, 1, 0, 0, 0], 6: [0, 1, -1, 0, fw, 0], 7: [0, -1, -1, 0, fw, fh], 8: [0, -1, 1, 0, 0, fh] };
  if (m[turn]) x.transform(...m[turn]);
  x.drawImage(b, 0, 0);
  b.close();
  return c.transferToImageBitmap();
}

/** A damaged picture is refused above, but an image on the page shows what is left of it. */
async function remains(j: Job): Promise<ImageBitmap> {
  const img = new Image();
  await new Promise((ok, no) => {
    img.onload = ok;
    img.onerror = no;
    j.signal.addEventListener('abort', () => {
      img.src = '';
      no(j.signal.reason);
    });
    img.src = fileUrl(useStore.getState().boot!, j.scan, j.id);
  });
  const k = Math.min(1, j.height / img.naturalHeight);
  const c = new OffscreenCanvas(Math.max(1, Math.round(img.naturalWidth * k)), Math.max(1, Math.round(img.naturalHeight * k)));
  c.getContext('2d')!.drawImage(img, 0, 0, c.width, c.height);
  return c.transferToImageBitmap();
}

async function load(j: Job): Promise<ImageBitmap> {
  const from = async (what: 'content' | 'thumb') => {
    const r = await fetchFile(j.scan, j.id, what, j.signal);
    const turn = Number(r.headers.get('x-turn') ?? 1);
    const blob = await r.blob();
    if (what === 'thumb' && (turn > 1 || r.headers.has('x-turn'))) return upright(await createImageBitmap(blob), turn, j.dims, j.height);
    return createImageBitmap(blob, { resizeHeight: j.height, resizeQuality: 'medium' });
  };
  const order: ('content' | 'thumb')[] = j.tiny ? ['thumb', 'content'] : ['content', 'thumb'];
  const unless = (next: () => Promise<ImageBitmap>) => (e: unknown) => {
    if (j.signal.aborted) throw e;
    return next();
  };
  return from(order[0]!)
    .catch(unless(() => from(order[1]!)))
    .catch(unless(() => remains(j)));
}

function next() {
  while (active < AT_ONCE && queue.length) {
    const j = queue.pop()!;
    if (j.signal.aborted) continue;
    active++;
    load(j)
      .then((b) => {
        ready.set(j.key, b);
        if (ready.size > KEPT) {
          const [k, old] = ready.entries().next().value!;
          ready.delete(k);
          old.close();
        }
        j.done(b);
      })
      .catch(() => {
        if (j.signal.aborted) return;
        failed.add(j.key);
        j.done(null);
      })
      .finally(() => {
        active--;
        next();
      });
  }
}

export interface Wanted {
  scan: number;
  id: number;
  height: number;
  tiny: boolean;
  dims: [number, number] | null;
}

/** Calls back at once when the picture is known already. */
export function picture(w: Wanted, done: (b: ImageBitmap | null) => void): () => void {
  // Similar sizes share one picture.
  const height = Math.ceil((w.height * Math.min(devicePixelRatio, 2)) / 48) * 48;
  const key = [w.scan, w.id, height].join();
  const known = ready.get(key);
  if (known) {
    // The last shown is the last to go.
    ready.delete(key);
    ready.set(key, known);
    done(known);
    return () => {};
  }
  if (failed.has(key)) {
    done(null);
    return () => {};
  }
  const ctl = new AbortController();
  queue.push({ ...w, key, height, signal: ctl.signal, done });
  // Everything that appeared together is queued first.
  queueMicrotask(next);
  return () => ctl.abort();
}

/** After a deeper search a file may lie elsewhere, and others may have written over it. */
export function forgetPictures() {
  failed.clear();
  for (const b of ready.values()) b.close();
  ready.clear();
}
