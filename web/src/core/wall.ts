/*
 * Where every picture of a wall stands. Pictures keep their proportions and
 * fill lines of about the same height; other files stand on an even grid of
 * plates. All of it is counted at once, so the length of the list is exact
 * and any place of it can be shown without what comes before.
 */
import type { Picture } from './listing';

export const GAP = 4;
export const HEAD = 54;
const PLATE = 108;

export interface Line {
  y: number;
  h: number;
  /** A heading, by the number of its section… */
  head?: number;
  /** …or files from `from` up to `to`. */
  from: number;
  to: number;
  /** All plates of this width; without it, by proportions. */
  plate?: number;
}

export interface Wall {
  lines: Line[];
  height: number;
  width: number;
  ratio: (i: number) => number;
}

/** Undoes `shape` of crates/xfdr/src/web/view.rs. A plate among pictures is nearly square. */
const ratioOf = (code: number) => (code === 0 ? 1.1 : Math.exp((code - 128) / 48));

export function layWall({ shapes, sections }: Picture, width: number, tall: number): Wall {
  const lines: Line[] = [];
  let y = GAP;
  const parts = sections.length ? sections : [{ at: 0, count: shapes.length }];
  parts.forEach(({ at, count }, n) => {
    if (sections.length) {
      lines.push({ y, h: HEAD, head: n, from: at, to: at });
      y += HEAD;
    }
    const end = at + count;
    let last = end;
    while (last > at && shapes[last - 1] === 0) last--;
    // Pictures stand first in the usual order. In any other one plates are
    // mixed with them and take their height.
    let mixed = false;
    for (let i = at; i < last && !mixed; i++) mixed = shapes[i] === 0;
    const flow = mixed ? end : last;
    let from = at;
    let sum = 0;
    for (let i = at; i < flow; i++) {
      sum += ratioOf(shapes[i]!);
      const room = width - GAP * (i - from);
      const full = sum * tall >= room;
      if (full || i === flow - 1) {
        const h = full ? room / sum : tall;
        lines.push({ y, h: h + GAP, from, to: i + 1 });
        y += h + GAP;
        from = i + 1;
        sum = 0;
      }
    }
    const columns = Math.max(2, Math.round(width / 190));
    const plate = (width - GAP * (columns - 1)) / columns;
    for (let i = flow; i < end; i += columns) {
      lines.push({ y, h: PLATE + GAP, from: i, to: Math.min(end, i + columns), plate });
      y += PLATE + GAP;
    }
  });
  return { lines, height: y + 28, width, ratio: (i) => ratioOf(shapes[i]!) };
}

export interface Tile {
  i: number;
  x: number;
  y: number;
  w: number;
  h: number;
}

export function tilesOf(wall: Wall, l: Line): Tile[] {
  const tiles: Tile[] = [];
  const h = l.h - GAP;
  let x = 0;
  for (let i = l.from; i < l.to; i++) {
    const w = l.plate ?? Math.min(wall.width, wall.ratio(i) * h);
    tiles.push({ i, x, y: l.y, w, h });
    x += w + GAP;
  }
  return tiles;
}

/** The first line that reaches below `y`. */
export function lineAt(lines: Line[], y: number): number {
  let [a, b] = [0, lines.length];
  while (a < b) {
    const m = (a + b) >> 1;
    if (lines[m]!.y + lines[m]!.h <= y) a = m + 1;
    else b = m;
  }
  return a;
}

/** The file a line above or below, nearest to this one. */
export function besides(wall: Wall, i: number, step: 1 | -1): number {
  let n = wall.lines.findIndex((l) => l.from <= i && i < l.to);
  if (n < 0) return i;
  const t = tilesOf(wall, wall.lines[n]!).find((t) => t.i === i)!;
  const middle = t.x + t.w / 2;
  do n += step;
  while (wall.lines[n]?.head !== undefined);
  const l = wall.lines[n];
  if (!l) return i;
  const tiles = tilesOf(wall, l);
  return (tiles.find((t) => t.x + t.w >= middle) ?? tiles.at(-1)!).i;
}
