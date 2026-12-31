/*
 * A list of files the program keeps for a place. There may be a million of
 * them, so the page holds only what it draws, and the shapes of all pictures.
 */
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { asTrouble, post, type Trouble } from './api';
import { listKey } from './route';
import { setTotals } from './store';
import type { Group, Query, Row, ScanBrief, Totals, View, Wall } from './types';

const PAGE = 100;

export interface Picture {
  shapes: Uint8Array;
  sections: Wall['sections'];
}

export type What = { ids: number[] } | { query: Query } | { range: [number, number] };

export class Listing {
  view: View | null = null;
  wall: Picture | null = null;
  trouble: Trouble | null = null;
  /** More files are found than the list shows. */
  newer: View | null = null;
  /** The viewer is down in the list, which must not move under the hand. */
  isRead = false;

  private groups: Group[][] = [];
  private rows = new Map<number, Row[]>();
  private asked = new Set<string>();
  private span: [number, number] = [0, PAGE];
  private wantsWall = false;
  private busy = false;
  private again = false;
  private stamp = 0;
  private listeners = new Set<() => void>();

  constructor(
    readonly scan: number,
    readonly query: Query,
  ) {}

  subscribe = (f: () => void) => {
    this.listeners.add(f);
    return () => {
      this.listeners.delete(f);
    };
  };
  snapshot = () => this.stamp;

  private changed() {
    this.stamp++;
    this.listeners.forEach((f) => f());
  }

  private ask<T>(what: string, more: object) {
    return post<T>(`/scans/${this.scan}/${what}`, { query: this.query, ...more });
  }

  row = (i: number): Row | undefined => this.rows.get(Math.floor(i / PAGE))?.[i % PAGE];
  group = (i: number): Group | undefined => this.groups[Math.floor(i / PAGE)]?.[i % PAGE];

  /** Where a file is among those already loaded. */
  indexOf(id: number): number {
    for (const [page, rows] of this.rows) {
      const i = rows.findIndex((r) => r.id === id);
      if (i >= 0) return page * PAGE + i;
    }
    return -1;
  }

  /** Where a file is in the whole list; -1 if it is not there. */
  async locate(id: number): Promise<number> {
    const i = this.indexOf(id);
    return i >= 0 ? i : ((await this.ask<View>('view', { seek: id, serial: this.view?.serial })).position ?? -1);
  }

  /** Brings the list up to date. `force` moves it even under the hand. */
  async refresh(force = false) {
    if (this.busy) {
      this.again = true;
      return;
    }
    this.busy = true;
    try {
      const old = this.view;
      const next = await this.ask<View>('view', { limit: PAGE });
      const isNew = next.serial !== old?.serial;
      if (isNew && old && !force && this.isRead && next.files !== old.files) {
        this.newer = next;
      } else {
        // Nothing is thrown away until the new part is here, so nothing blinks.
        const pages = this.pages();
        const [rows, wall] = await Promise.all([Promise.all(pages.map((p) => this.fetchRows(p, next.serial))), this.wantsWall && isNew ? this.fetchWall(next.serial) : this.wall]);
        this.view = next;
        this.wall = wall;
        this.newer = null;
        this.rows = new Map(pages.map((p, i) => [p, rows[i]!]));
        const more = this.groups.length > 1 && next.groupsTotal > PAGE ? [...this.groups.keys()].slice(1) : [];
        this.groups = [next.groups];
        this.asked.clear();
        for (const p of more) void this.fetchGroups(p);
      }
      this.trouble = null;
    } catch (e) {
      this.trouble = asTrouble(e);
    }
    this.busy = false;
    this.changed();
    if (this.again) {
      this.again = false;
      void this.refresh();
    }
  }

  private pages() {
    const [a, b] = this.span;
    const v: number[] = [];
    for (let p = Math.floor(Math.max(0, a) / PAGE); p * PAGE < b; p++) v.push(p);
    return v;
  }

  private async fetchRows(page: number, serial: number | undefined) {
    return (await this.ask<{ serial: number; rows: Row[] }>('rows', { serial, offset: page * PAGE, limit: PAGE })).rows.filter(Boolean);
  }

  private async fetchWall(serial: number | undefined): Promise<Picture> {
    const w = await this.ask<Wall>('wall', { serial });
    const shapes = new Uint8Array(w.shapes.length / 2);
    for (let i = 0; i < shapes.length; i++) shapes[i] = parseInt(w.shapes.substr(i * 2, 2), 16);
    return { shapes, sections: w.sections };
  }

  private async fetchGroups(page: number) {
    const serial = this.view?.serial;
    const v = await this.ask<View>('view', { serial, offset: page * PAGE, limit: PAGE });
    if (this.view?.serial !== serial) return;
    this.groups[page] = v.groups;
    this.changed();
  }

  private once(key: string, run: () => Promise<void>) {
    if (this.asked.has(key)) return;
    this.asked.add(key);
    // A piece that failed is asked for again when it is looked at again.
    run().catch(() => this.asked.delete(key));
  }

  /** These lines are about to be drawn. */
  need(from: number, to: number) {
    this.span = [from, to];
    const serial = this.view?.serial;
    if (!this.view?.files) return;
    for (const p of this.pages()) {
      if (this.rows.has(p) || p * PAGE >= this.view.files) continue;
      this.once(`r${p}`, async () => {
        const rows = await this.fetchRows(p, serial);
        if (this.view?.serial !== serial) return;
        this.rows.set(p, rows);
        this.changed();
      });
    }
  }

  needGroups(from: number, to: number) {
    for (let p = Math.floor(from / PAGE); p * PAGE < Math.min(to, this.view?.groupsTotal ?? 0); p++) {
      if (!this.groups[p]) this.once(`g${p}`, () => this.fetchGroups(p));
    }
  }

  needWall() {
    this.wantsWall = true;
    if (this.wall || !this.view) return;
    const { serial } = this.view;
    this.once('w', async () => {
      const w = await this.fetchWall(serial);
      if (this.view?.serial !== serial) return;
      this.wall = w;
      this.changed();
    });
  }

  /** Marks files, or takes the marks off. The page shows it at once. */
  async mark(on: boolean, what: What) {
    if ('ids' in what) for (const rows of this.rows.values()) for (const r of rows) if (what.ids.includes(r.id)) r.marked = on;
    if ('query' in what) {
      const key = listKey(0, what.query);
      for (const g of this.groups.flat()) if (key === listKey(0, inside(this.query, g))) g.marked = on ? g.count : 0;
      if (what.query === this.query) {
        for (const g of this.groups.flat()) g.marked = on ? g.count : 0;
        for (const rows of this.rows.values()) for (const r of rows) r.marked = on;
        if (this.view) this.view = { ...this.view, marked: on ? this.view.count : 0 };
      }
    }
    this.changed();
    const body = 'range' in what ? { query: this.query, serial: this.view?.serial, range: what.range } : 'query' in what && what.query === this.query ? { ...what, serial: this.view?.serial } : what;
    try {
      setTotals(this.scan, await post<Totals>(`/scans/${this.scan}/marks`, { on, ...body }));
    } finally {
      await this.refresh();
    }
  }
}

/** The place a group opens, under the conditions of the place it is in. */
export function inside(q: Query, g: Pick<Group, 'event' | 'kind' | 'volume' | 'dir'>): Query {
  const place = { event: undefined, kind: undefined, volume: undefined, dir: undefined, only: q.only, text: '' };
  if (g.event !== undefined) return { ...q, ...place, event: g.event };
  if (g.kind !== undefined) return { ...q, ...place, kind: g.kind };
  return { ...q, ...place, volume: g.volume ?? undefined, dir: g.dir ?? '' };
}

/** The lists looked at last stay, so a step back shows them at once. */
const shelf = new Map<string, Listing>();

export function useListing(scan: number, query: Query, brief?: ScanBrief): Listing {
  const key = `${listKey(scan, query)}|${query.set ?? ''}`;
  // A query with the same key is the same query.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const list = useMemo(() => {
    const l = shelf.get(key) ?? new Listing(scan, query);
    shelf.delete(key);
    shelf.set(key, l);
    if (shelf.size > 6) shelf.delete(shelf.keys().next().value!);
    return l;
  }, [key]);
  useSyncExternalStore(list.subscribe, list.snapshot);
  const news = brief && [brief.revision, brief.status, brief.marked, brief.rescued].join();
  useEffect(() => void list.refresh(), [list, news]);
  return list;
}

/** Another search has begun under the same number. */
export const clearShelf = () => shelf.clear();
