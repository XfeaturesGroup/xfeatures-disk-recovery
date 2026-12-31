/* Where the viewer is. Every place has an address, so Back, Forward and Reload work. */
import { useSyncExternalStore } from 'react';
import type { Family, Order, Query } from './types';

export type Place = { step: 1 } | { step: 2; scan: number; query: Query; file: number | null } | { step: 3; scan: number };

export const PLAIN: Query = { by: 'time', text: '', whole: false, exts: [], service: false, lost: false, order: 'natural', desc: false };

const FAMILIES: Family[] = ['photo', 'video', 'document', 'sound', 'mail', 'archive', 'data', 'program', 'other'];
const ORDERS: Order[] = ['natural', 'deleted', 'name', 'folder', 'size', 'state'];

const among = <T extends string>(list: readonly T[], v: string | null): T | undefined => list.find((x) => x === v);
const number = (v: string | null) => (v && /^\d+$/.test(v) ? Number(v) : undefined);

function parse(url: URL): Place {
  const p = url.searchParams;
  const [, page, id] = url.pathname.split('/');
  const scan = number(id ?? null);
  if (page === 'save' && scan !== undefined) return { step: 3, scan };
  if (page !== 'find' || scan === undefined) return { step: 1 };
  const query: Query = {
    ...PLAIN,
    by: among(['folder', 'kind'] as const, p.get('by')) ?? 'time',
    event: p.get('event') ?? undefined,
    kind: among(FAMILIES, p.get('kind')),
    volume: number(p.get('volume')),
    dir: p.get('dir') ?? undefined,
    text: p.get('q') ?? '',
    only: among(FAMILIES, p.get('only')),
    whole: p.has('whole'),
    exts: p.get('ext')?.split(' ').filter(Boolean) ?? [],
    minSize: number(p.get('from')),
    maxSize: number(p.get('to')),
    after: number(p.get('after')),
    before: number(p.get('before')),
    service: p.has('service'),
    lost: p.has('lost'),
    order: among(ORDERS, p.get('order')) ?? 'natural',
    desc: p.has('desc'),
  };
  return { step: 2, scan, query, file: number(p.get('file')) ?? null };
}

export function address(at: Place): string {
  if (at.step === 1) return '/';
  if (at.step === 3) return `/save/${at.scan}`;
  const p = new URLSearchParams();
  const x = at.query;
  const put = (k: string, v: string | number | undefined) => v !== undefined && v !== '' && p.set(k, String(v));
  if (x.by !== 'time') p.set('by', x.by);
  put('event', x.event);
  put('kind', x.kind);
  put('volume', x.volume);
  // An empty folder is a place too: the top one.
  if (x.dir !== undefined) p.set('dir', x.dir);
  put('q', x.text);
  put('only', x.only);
  put('ext', x.exts.join(' '));
  put('from', x.minSize);
  put('to', x.maxSize);
  put('after', x.after);
  put('before', x.before);
  for (const k of ['whole', 'service', 'lost', 'desc'] as const) if (x[k]) p.set(k, '');
  if (x.order !== 'natural') p.set('order', x.order);
  if (at.file !== null) p.set('file', String(at.file));
  const s = p.toString();
  return `/find/${at.scan}${s && '?' + s}`;
}

interface Mark {
  /** The address one step back in this tab. */
  prev: string | null;
}

let now = parse(new URL(location.href));
/** The last move led back, so the list returns to the line that was left. */
let returned = true;
const listeners = new Set<() => void>();
const here = () => location.pathname + location.search;

function arrive(at: Place, back: boolean) {
  now = at;
  returned = back;
  listeners.forEach((f) => f());
}

addEventListener('popstate', () => arrive(parse(new URL(location.href)), true));

export function go(at: Place, how: 'push' | 'replace' = 'push') {
  const to = address(at);
  if (to === here() || how === 'replace') history.replaceState(history.state, '', to);
  else history.pushState({ prev: here() } satisfies Mark, '', to);
  arrive(at, false);
}

/** One level up. When that is where the viewer came from, the browser itself goes back. */
export function back(at: Place) {
  const to = address(at);
  if ((history.state as Mark | null)?.prev === to) history.back();
  else {
    history.pushState({ prev: here() } satisfies Mark, '', to);
    arrive(at, true);
  }
}

export const wasReturn = () => returned;
export const place = () => now;

export function usePlace(): Place {
  return useSyncExternalStore(
    (f) => {
      listeners.add(f);
      return () => listeners.delete(f);
    },
    () => now,
  );
}

/** The same list, whatever file of it is open. */
export const listKey = (scan: number, query: Query) => address({ step: 2, scan, query, file: null });
/** Everything found, laid out as before. */
export const top = (x: Query): Query => ({ ...x, event: undefined, kind: undefined, volume: undefined, dir: undefined, text: '', only: undefined });
export const isTop = (x: Query) => x.event === undefined && x.kind === undefined && x.volume === undefined && x.dir === undefined;
