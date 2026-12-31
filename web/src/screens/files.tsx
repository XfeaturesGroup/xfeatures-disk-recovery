/* What a place holds: groups, and then its own files as a wall or a table. */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { create } from 'zustand';
import { inside, type Listing } from '../core/listing';
import { called, folder, state } from '../core/names';
import { go, listKey, wasReturn, type Place } from '../core/route';
import type { Group, Order, Query, Row, ScanBrief } from '../core/types';
import { besides, HEAD, layWall, lineAt, tilesOf, type Wall } from '../core/wall';
import { scrollTo, windowOf } from '../core/window';
import { Face } from '../parts/faces';
import { useKeys } from '../parts/keys';
import { usePhone } from '../parts/phone';
import { Arrow, Tick } from '../parts/small';
import { useWords, type Words } from '../words';

export const LINE = 40;

/** Chosen by hand, it stays for every list; before that each list decides itself. */
export const useLayout = create<{ is: 'wall' | 'list' | null }>(() => ({ is: null }));
export const isWall = (is: 'wall' | 'list' | null, l: Listing) => (is ? is === 'wall' : (l.view?.pictures ?? 0) * 3 >= (l.view?.files ?? 0));

/** Where each list was left, and the file last looked at in it. */
const spots = new Map<string, { top: number; file: number | null }>();
export const lookedAt = (key: string, file: number) => spots.set(key, { top: spots.get(key)?.top ?? 0, file });

export function toFile(scan: number, query: Query, id: number) {
  go({ step: 2, scan, query, file: id });
}

export function Files({ list, scan, place, tail }: { list: Listing; scan: ScanBrief; place: Extract<Place, { step: 2 }>; tail: React.ReactNode }) {
  const w = useWords();
  const phone = usePhone();
  const { query } = place;
  const key = listKey(place.scan, query);
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [top, setTop] = useState(0);
  const [cur, setCur] = useState<number | null>(null);
  const last = useRef<number | null>(null);
  const layout = useLayout((l) => l.is);
  const { view } = list;
  const wallMode = isWall(layout, list);
  const files = view?.files ?? 0;
  const ROW = phone ? 149 : 95;
  const side = phone ? 16 : 28;

  useLayoutEffect(() => {
    const el = box.current!;
    // With the bar at the side, which lies on the empty edge.
    const measure = () => setSize({ w: el.offsetWidth, h: el.clientHeight });
    measure();
    const o = new ResizeObserver(measure);
    o.observe(el);
    return () => o.disconnect();
  }, []);

  useEffect(() => {
    if (wallMode && files) list.needWall();
  }, [list, wallMode, files, view?.serial]);
  const wall = useMemo(() => (wallMode && list.wall && size.w ? layWall(list.wall, Math.max(240, size.w - side * 2), phone ? 116 : 204) : null), [wallMode, list.wall, size.w, side, phone]);

  // ---- one above another: groups, files, the rest ----
  const groupsTall = (view?.groupsTotal ?? 0) * ROW;
  const listTall = !files ? 0 : wallMode ? (wall?.height ?? 0) : files * LINE;
  const headTall = files && !wallMode ? LINE : 0;
  const seen = windowOf(top, groupsTall, size.h);
  const filesAt = Math.min(groupsTall, seen.tall) + headTall;
  const span = windowOf(top - filesAt, listTall, size.h);
  const [g0, g1] = [Math.max(0, Math.floor(seen.from / ROW)), Math.min(view?.groupsTotal ?? 0, Math.ceil(seen.to / ROW))];
  const [i0, i1] = useMemo(() => {
    if (!files) return [0, 0];
    if (!wallMode) return [Math.max(0, Math.floor(span.from / LINE)), Math.min(files, Math.ceil(span.to / LINE))];
    if (!wall) return [0, 0];
    const a = lineAt(wall.lines, span.from);
    const b = Math.min(wall.lines.length, lineAt(wall.lines, span.to) + 1);
    return a < b ? [wall.lines[a]!.from, wall.lines[b - 1]!.to] : [0, 0];
  }, [files, wallMode, wall, span.from, span.to]);
  useEffect(() => {
    if (g1 > g0) list.needGroups(g0, g1);
    if (i1 > i0) list.need(i0, i1);
  });

  // ---- places are left and returned to ----
  const placeOf = useCallback(
    (i: number): [y: number, h: number] => {
      if (!wall || !wallMode) return [i * LINE, LINE];
      const l = wall.lines.find((l) => l.from <= i && i < l.to);
      return l ? [l.y, l.h] : [0, 0];
    },
    [wall, wallMode],
  );
  const show = useCallback(
    (i: number) => {
      const el = box.current!;
      const [y, h] = placeOf(i);
      const cover = wallMode ? HEAD : LINE;
      const above = filesAt + scrollTo(Math.max(0, y - cover), listTall, el.clientHeight);
      const below = filesAt + scrollTo(y + h - el.clientHeight + 24, listTall, el.clientHeight);
      if (el.scrollTop > above) el.scrollTop = above;
      else if (el.scrollTop < below) el.scrollTop = below;
    },
    [placeOf, wallMode, filesAt, listTall],
  );
  const isReady = !!view && size.h > 0 && (!files || !wallMode || !!wall);
  const settled = useRef('');
  useLayoutEffect(() => {
    if (!isReady || settled.current === key) return;
    settled.current = key;
    last.current = null;
    const spot = wasReturn() ? spots.get(key) : undefined;
    box.current!.scrollTop = spot?.top ?? 0;
    setTop(box.current!.scrollTop);
    setCur(null);
    if (spot?.file != null) {
      void list.locate(spot.file).then((i) => {
        if (i < 0) return;
        setCur(i);
        show(i);
      });
    }
  }, [isReady, key, list, show]);
  const onScroll = () => {
    const y = box.current!.scrollTop;
    if (settled.current === key) spots.set(key, { top: y, file: spots.get(key)?.file ?? null });
    list.isRead = y > filesAt + 80 && files > 0;
    if (!list.isRead && list.newer) void list.refresh(true);
    // A new picture of the page every sixty pixels is enough: more is drawn
    // than seen.
    const step = Math.round(y / 60) * 60;
    if (step !== top) setTop(step);
  };
  useEffect(() => () => void (list.isRead = false), [list]);

  // ---- marks ----
  const flip = (r: Row, on: boolean, shift: boolean) => {
    const from = last.current;
    last.current = r.id;
    void list.mark(on, shift && from !== null && from !== r.id ? { range: [from, r.id] } : { ids: [r.id] });
  };

  const open = (r: Row) => {
    lookedAt(key, r.id);
    toFile(place.scan, query, r.id);
  };

  useKeys((k, own) => {
    if (!files) return;
    const step = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: 1, ArrowUp: -1 }[k];
    if (step) {
      const vertical = k === 'ArrowDown' || k === 'ArrowUp';
      if (!wallMode && !vertical) return;
      const i = cur === null ? 0 : wallMode && vertical && wall ? besides(wall, cur, step as 1 | -1) : Math.min(files - 1, Math.max(0, cur + step));
      if (document.activeElement instanceof HTMLElement && document.activeElement !== document.body) document.activeElement.blur();
      setCur(i);
      show(i);
      return true;
    }
    const r = cur === null ? undefined : list.row(cur);
    if (!own || !r) return;
    if (k === ' ') {
      flip(r, !r.marked, false);
      return true;
    }
    if (k === 'Enter') {
      open(r);
      return true;
    }
  });

  const sort = (order: Order) => {
    const same = query.order === order;
    go({ ...place, query: { ...query, order: same && query.desc ? 'natural' : order, desc: same && !query.desc } }, 'replace');
  };

  return (
    <div ref={box} className="scroll fill" onScroll={onScroll}>
      {groupsTall > 0 && (
        <div className="canvas" style={{ height: seen.tall }}>
          {range(g0, g1).map((i) => {
            const g = list.group(i);
            return <div key={g ? nameKey(g) : i} className="row" style={{ top: i * ROW + seen.shift }}>{g && <GroupLine g={g} scan={scan} list={list} from={query.dir ?? ''} w={w} />}</div>;
          })}
        </div>
      )}
      {files > 0 && !wallMode && (
        <div className="table" role="table" aria-rowcount={files + 1}>
          <div className="th" role="row">
            <span role="columnheader">
              <span className="unseen">{w.found.mark('')}</span>
            </span>
            {(
              [
                ['name', w.found.name, ''],
                ['folder', w.found.was, 'dir'],
                ['size', w.found.size, 'end'],
                ['deleted', w.found.deleted, 'far'],
                ['state', w.found.state, ''],
              ] as const
            ).map(([k, text, c]) => (
              <span key={k} role="columnheader" className={c} aria-sort={query.order === k ? (query.desc ? 'descending' : 'ascending') : 'none'}>
                <button type="button" className={query.order === k ? 'on' : ''} onClick={() => sort(k)}>
                  {k === 'state' ? (
                    <>
                      <span className="large">{text}</span>
                      <span className="small">{w.found.state1}</span>
                    </>
                  ) : (
                    text
                  )}{' '}
                  {query.order === k && (query.desc ? '↑' : '↓')}
                </button>
              </span>
            ))}
          </div>
          <div className="canvas" role="rowgroup" style={{ height: span.tall }}>
            {range(i0, i1).map((i) => {
              const r = list.row(i);
              return (
                <div key={i} className={i === cur ? 'tr cur' : 'tr'} role="row" aria-rowindex={i + 2} style={{ top: i * LINE + span.shift }} onClick={r && (() => open(r))}>
                  {r && <FileLine r={r} timed={!!view?.timed} w={w} flip={flip} />}
                </div>
              );
            })}
          </div>
        </div>
      )}
      {files > 0 && wallMode && (
        <div className="wall" style={{ height: wall ? span.tall : size.h }}>
          {wall && <Tiles wall={wall} list={list} scan={scan} from={span.from} to={span.to} shift={span.shift} cur={cur} flip={flip} open={open} w={w} />}
        </div>
      )}
      {tail}
    </div>
  );
}

const range = (a: number, b: number) => Array.from({ length: Math.max(0, b - a) }, (_, i) => a + i);
const nameKey = (g: Group) => g.event ?? g.kind ?? `${g.volume}/${g.dir}`;

function GroupLine({ g, scan, list, from, w }: { g: Group; scan: ScanBrief; list: Listing; from: string; w: Words }) {
  const { f } = w;
  const n = called(w, g, scan.volumes, from);
  const x = w.found;
  const marked = g.count === 1 ? x.mark1 : g.marked === g.count ? x.allMark : x.someMark(g.marked);
  const said = g.marked ? marked : g.rescued ? x.saved(g.rescued, g.count) : g.damaged ? x.broken(g.damaged, g.count) : x.intact(g.count);
  return (
    <>
      <label className="tick">
        <Tick of={g.count} marked={g.marked} label={x.mark(n.name)} onChange={(on) => void list.mark(on, { query: inside(list.query, g) })} />
      </label>
      <button type="button" className="group" onClick={() => go({ step: 2, scan: scan.id, query: { ...inside(list.query, g), only: undefined }, file: null })}>
        <span>
          <b>{n.name}</b>
          <span className="dim">{[n.about, f.bytes(g.bytes)].filter(Boolean).join(', ')}</span>
        </span>
        <span className="faces" aria-hidden="true">
          {g.faces.map((x) => (
            <Face key={x.id} scan={scan.id} of={x} height={72} tiny />
          ))}
        </span>
        <span>
          <span>
            <span className="cut n">{w.files(g.count)}</span>
            <span className={g.marked ? 'cut hot' : 'cut'}>{said}</span>
          </span>
          <Arrow to="right" />
        </span>
      </button>
    </>
  );
}

function FileLine({ r, timed, w, flip }: { r: Row; timed: boolean; w: Words; flip: (r: Row, on: boolean, shift: boolean) => void }) {
  const s = state(w, r);
  const x = w.found;
  return (
    <>
      <label role="cell" onClick={(e) => e.stopPropagation()}>
        <Tick of={1} marked={r.marked ? 1 : 0} label={x.mark(r.name)} onChange={(on, shift) => flip(r, on, shift)} />
      </label>
      <span role="rowheader">
        <button type="button" className="cut">
          {r.name}
        </button>
      </span>
      <span role="cell" className="cut dir">
        {r.state === 'carved' ? x.noDir : folder(w, r.dir)}
      </span>
      <span role="cell" className="cut end">
        {w.f.bytes(r.size)}
      </span>
      <span role="cell" className="cut far">
        {r.deleted !== null ? w.f.when(r.deleted) : timed || r.state === 'existing' ? '' : x.noTime}
      </span>
      <span role="cell" className="life">
        <span className="flat">{s.text}</span>
        {s.part !== null && (
          <i aria-hidden="true">
            <i style={{ width: `${s.part * 100}%` }} />
          </i>
        )}
      </span>
    </>
  );
}

function Tiles(p: { wall: Wall; list: Listing; scan: ScanBrief; from: number; to: number; shift: number; cur: number | null; flip: (r: Row, on: boolean, shift: boolean) => void; open: (r: Row) => void; w: Words }) {
  const { wall, list, scan, w } = p;
  const lines = wall.lines.slice(lineAt(wall.lines, p.from), lineAt(wall.lines, p.to) + 1);
  return lines.map((l) => {
    if (l.head !== undefined) {
      const s = list.wall!.sections[l.head]!;
      const n = called(w, s, scan.volumes);
      return (
        <h2 key={`h${l.head}`} className="cut" style={{ top: l.y + p.shift }}>
          {n.name} <span className="dim">{[n.about, w.files(s.count)].filter(Boolean).join(', ')}</span>
        </h2>
      );
    }
    return tilesOf(wall, l).map((t) => {
      const r = list.row(t.i);
      const box = { left: t.x, top: t.y + p.shift, width: t.w, height: t.h };
      if (!r) return <div key={t.i} className="tile" style={{ ...box, background: 'var(--plate)' }} />;
      const s = state(w, r);
      const isWhole = r.quality === 'excellent' || r.quality === 'good';
      return (
        <div key={t.i} className={t.i === p.cur ? 'tile cur' : 'tile'} style={box}>
          <label>
            <Tick of={1} marked={r.marked ? 1 : 0} label={w.found.mark(r.name)} onChange={(on, shift) => p.flip(r, on, shift)} />
          </label>
          <button type="button" aria-label={w.found.openFile(r.name)} title={r.name} onClick={() => p.open(r)}>
            <Face scan={scan.id} of={r} height={Math.min(320, t.h)} size={w.f.bytes(r.size)} whole />
          </button>
          {!isWhole && !r.rescued && <span className="tag">{s.text}</span>}
          {r.rescued && <span className="tag left">{w.found.rescued}</span>}
        </div>
      );
    });
  });
}
