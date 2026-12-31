/* What the page knows about the program, and what it shows on top of a step. */
import { create } from 'zustand';
import { asTrouble, get } from './api';
import type { Boot, Job, ScanBrief, Totals } from './types';

export type Sheet =
  | { kind: 'help' }
  | { kind: 'scan'; scan: number }
  | { kind: 'conds' }
  | { kind: 'disk' | 'image'; source: string; name: string; size: number; seconds: number }
  /** `session`: a saved search whose disk has to be shown. */
  | { kind: 'open'; session?: string }
  | { kind: 'folder'; start: string; take: (path: string, exists: boolean) => void };

interface State {
  boot: Boot | null;
  /** `gone`: nobody answers; `closed`: the viewer has closed the program. */
  link: 'ok' | 'gone' | 'noKey' | 'closed';
  /** The first news has come. */
  ready: boolean;
  scans: ScanBrief[];
  jobs: Job[];
  /** The search the steps at the top speak of. */
  current: number | null;
  sheet: Sheet | null;
}

export const useStore = create<State>(() => ({ boot: null, link: 'ok', ready: false, scans: [], jobs: [], current: null, sheet: null }));
const { getState: state, setState: set } = useStore;

/** Things that did not change stay the same objects, so nothing is drawn anew. */
function settle<T extends { id: number }>(old: T[], next: T[]): T[] {
  const list = next.map((x) => {
    const o = old.find((o) => o.id === x.id);
    return o && JSON.stringify(o) === JSON.stringify(x) ? o : x;
  });
  return list.length === old.length && list.every((x, i) => x === old[i]) ? old : list;
}

let timer = 0;
let turn = 0;
let misses = 0;

/** Asks what is new, now and again after a while. */
export async function pulse() {
  clearTimeout(timer);
  const mine = ++turn;
  try {
    const p = await get<{ scans: ScanBrief[]; jobs: Job[] }>('/pulse');
    if (mine !== turn) return;
    misses = 0;
    const s = state();
    set({ ready: true, link: 'ok', scans: settle(s.scans, p.scans), jobs: settle(s.jobs, p.jobs) });
  } catch (e) {
    if (mine !== turn || state().link === 'closed') return;
    const { code } = asTrouble(e);
    if (code === 'no_key') return set({ link: 'noKey' });
    if (code === 'gone' && ++misses > 1) set({ link: 'gone' });
  }
  const s = state();
  const busy = s.scans.some((x) => x.status === 'running') || s.jobs.some((j) => j.running);
  timer = window.setTimeout(pulse, misses || busy ? 700 : 3000);
}

/** Five minutes of searching are worth a question before they are thrown away. */
const LONG = 300_000;

/** What would be lost if the program were closed now. */
export const atStake = (s: State): 'work' | 'found' | null =>
  s.scans.some((x) => x.status === 'running') || s.jobs.some((j) => j.running)
    ? 'work'
    : s.scans.some((x) => !x.savedAs && x.found > x.rescued && x.elapsedMs > LONG)
      ? 'found'
      : null;

export const openSheet = (sheet: Sheet) => set({ sheet });
export const closeSheet = () => set({ sheet: null });

/** Marks are shown at the top before the next news comes. */
export function setTotals(scan: number, t: Totals) {
  set((s) => ({ scans: s.scans.map((x) => (x.id === scan ? { ...x, marked: t.marked, markedBytes: t.bytes, rescued: t.rescued } : x)) }));
}

export const useScan = (id: number | null) => useStore((s) => s.scans.find((x) => x.id === id));
/** The last writing of files found by a search. */
export const saveJobOf = (jobs: Job[], scan: number) => jobs.find((j) => j.kind === 'recover' && j.scan === scan);
export const imageJobOf = (jobs: Job[], source: string) => jobs.find((j) => j.kind === 'image' && j.source === source);
