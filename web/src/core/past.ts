/* Searches saved to files. Only their paths are remembered, by the browser. */
import { create } from 'zustand';

export interface Past {
  path: string;
  name: string;
  found: number;
  at: number;
}

const SLOT = 'xfdr-past';

function read(): Past[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(SLOT) ?? '[]');
    return Array.isArray(v) ? v.filter((p): p is Past => typeof p?.path === 'string' && typeof p.name === 'string') : [];
  } catch {
    return [];
  }
}

export const usePast = create<{ list: Past[] }>(() => ({ list: read() }));

function keep(list: Past[]) {
  usePast.setState({ list });
  try {
    localStorage.setItem(SLOT, JSON.stringify(list));
  } catch {
    // Then it is known until the page is closed.
  }
}

export const remember = (p: Past) => keep([p, ...usePast.getState().list.filter((x) => x.path !== p.path)].slice(0, 12));
export const forget = (path: string) => keep(usePast.getState().list.filter((x) => x.path !== path));
