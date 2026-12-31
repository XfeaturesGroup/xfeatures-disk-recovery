/* A disk as a strip: what is on it and where. */
import { useEffect, useRef } from 'react';
import { usePrefs } from '../core/prefs';

export interface Piece {
  start: number;
  len: number;
  /** Taken by live files, from 0 to 1. */
  used: number | null;
}

/** Partitions by their size. Small ones are widened to stay visible. */
export function Parts({ of, label }: { of: Piece[]; label: string }) {
  const sum = of.reduce((a, p) => a + p.len, 0) || 1;
  return (
    <div className="strip" role="img" aria-label={label}>
      {of.map((p) => (
        <span key={p.start} style={{ flex: `${Math.max(p.len / sum, 0.004)} 0 0` }}>
          {p.used !== null && <span style={{ width: `${p.used * 100}%` }} />}
        </span>
      ))}
    </div>
  );
}

const FOUND = 4;
const BAD = 8;

/** Where on the disk something was found; `at` is where the search is now. */
export function FoundMap({ map, at, label }: { map: string; at: number | null; label: string }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const look = usePrefs((p) => p.look);
  useEffect(() => {
    const c = canvas.current!;
    const x = c.getContext('2d')!;
    const w = (c.width = Math.round(c.clientWidth * devicePixelRatio));
    const h = (c.height = 34);
    const ink = getComputedStyle(c).color;
    x.fillStyle = ink;
    // Every column stands for several cells and shows the best of them.
    for (let i = 0; i < w; i += 2) {
      let v = 0;
      const [a, b] = [Math.floor((i * map.length) / w), Math.ceil(((i + 2) * map.length) / w)];
      for (let j = a; j < b; j++) v |= map.charCodeAt(j) - 48;
      if (!(v & (FOUND | BAD | 1))) continue;
      x.globalAlpha = v & FOUND ? 1 : v & BAD ? 0.6 : 0.16;
      const tall = v & BAD && !(v & FOUND) ? h / 4 : h;
      x.fillRect(i, h - tall, 1.4, tall);
    }
  }, [map, look]);
  return (
    <div className="strip low" role="img" aria-label={label}>
      <span style={{ flex: 1 }}>
        <canvas ref={canvas} />
      </span>
      {at !== null && <i style={{ left: `${at * 100}%` }} />}
    </div>
  );
}

/** A file's place on a disk. */
export function Pin({ at, label }: { at: number; label: string }) {
  return (
    <div className="strip low" role="img" aria-label={label}>
      <span style={{ flex: 1 }} />
      <i style={{ left: `${Math.min(99.4, at * 100)}%` }} />
    </div>
  );
}
