/* Commands that change more than one thing on the page. */
import { failure, post } from './api';
import { devicesNow } from './devices';
import { sourceName } from './disks';
import { clearShelf } from './listing';
import { remember } from './past';
import { forgetPictures } from './pictures';
import { go, PLAIN } from './route';
import { pulse, useStore } from './store';
import type { Failure, Mode, Query, ScanBrief, ScanOptions } from './types';

export type Options = Partial<Omit<ScanOptions, 'mode'>>;

/** Opens the files of a search. */
export function openScan(id: number, query: Query = PLAIN) {
  useStore.setState({ current: id });
  go({ step: 2, scan: id, query, file: null });
}

export async function startScan(source: string, mode: Mode, options: Options, old?: ScanBrief) {
  if (old) await post(`/scans/${old.id}/close`);
  const { id } = await post<{ id: number }>('/scans', { source, mode, ...options });
  await pulse();
  openScan(id);
}

/** Goes on with a longer search. Everything found and marked stays. */
export async function goDeeper(s: ScanBrief, options: ScanOptions) {
  await post(`/scans/${s.id}/deeper`, { ...options, mode: s.mode === 'carve' ? 'carve' : 'deep' });
  clearShelf();
  forgetPictures();
  await pulse();
}

export async function openSession(path: string, device?: string) {
  const { id, elsewhere } = await post<{ id: number; elsewhere?: Failure }>('/sessions', { path, device });
  if (elsewhere) throw failure({ ...elsewhere, error: 'elsewhere' });
  await pulse();
  const s = useStore.getState().scans.find((s) => s.id === id);
  if (s) remember({ path, name: sourceName(s, devicesNow()), found: s.found, at: s.startedAt });
  openScan(id);
}
