/* What groups, folders and files are called. */
import type { Words } from '../words';
import type { Key, Row, VolumeBrief } from './types';

const last = (dir: string) => dir.split('/').pop() ?? '';

/** Folders the program makes up itself get human names. */
export function folder(w: Words, dir: string): string {
  const [first = '', ...rest] = dir.split('/');
  return [w.dirs[first] ?? first, ...rest].join('/');
}

export function volume(w: Words, v: VolumeBrief | undefined): string {
  if (!v) return w.volumes.whole;
  const fs = v.fs && (w.fs[v.fs] ?? v.fs);
  return [v.label && `«${v.label}»`, fs, w.f.bytes(v.len)].filter(Boolean).join(', ');
}

export interface Name {
  name: string;
  /** For places with little room. */
  short: string;
  /** When, or what about it. */
  about: string;
}

/** `from`: the folder this one is shown in, to be left out of its name. */
export function called(w: Words, k: Key, volumes: VolumeBrief[], from = ''): Name {
  const e = w.events;
  const v = volumes.find((v) => v.index === k.volume);
  const time = k.from == null || k.to == null ? '' : k.to - k.from < 86_400_000 ? w.f.when(k.from) : w.f.span(k.from, k.to);
  const dir = k.dir ?? '';
  const isNameless = dir.startsWith('$Orphans/');
  const plain = (name: string, about: string, short = name) => ({ name, short, about });
  switch (k.what) {
    case 'emptied':
      return plain(e.emptied, time || e.noTime);
    case 'inBin':
    case 'fromBin':
      return plain(e[k.what], k.from != null && k.to != null ? e.binTime(w.f.span(k.from, k.to)) : e.noTime);
    case 'folder':
      return isNameless ? plain(e.noNameFolder, time || e.noTime) : plain(e.folder(last(dir)), time || e.noTime, last(dir));
    case 'part':
      return isNameless ? plain(e.noNameFolder, time || e.noTime) : dir ? plain(e.part(last(dir)), time || e.noTime, last(dir)) : plain(e.partRoot, time || e.noTime);
    case 'loose':
      return plain(e.loose, k.from != null && k.to != null ? w.f.span(k.from, k.to) : e.noTime);
    case 'volume':
      return plain(v?.origin === 'previous' ? e.previous(volume(w, v)) : e.lost(volume(w, v)), '', v?.label ?? w.volumes[v?.origin ?? 'lost']);
    case 'nameless':
      return plain(e.nameless, e.namelessText);
    case 'living':
      return plain(e.living, e.livingText);
  }
  if (k.kind) return plain(w.kinds[k.kind], '');
  if (!dir) return plain(v ? volume(w, v) : w.found.everything, v && (v.origin === 'lost' || v.origin === 'previous') ? w.volumes[v.origin] : '', v?.label ?? w.volumes[v?.origin ?? 'whole']);
  const inner = from && dir.startsWith(from + '/') ? dir.slice(from.length + 1) : folder(w, dir);
  return plain(inner, '', folder(w, last(dir)));
}

/** How whole a file is, in a word. */
export function state(w: Words, r: Pick<Row, 'quality' | 'intact'> & { rescued?: boolean }): { text: string; part: number | null } {
  const x = w.found;
  if (r.rescued) return { text: x.rescued, part: null };
  if (r.quality === 'lost') return { text: x.nameOnly, part: null };
  if (r.quality === 'excellent' || r.quality === 'good') return { text: x.whole1, part: null };
  if (r.intact < 100) return { text: w.f.percent(r.intact), part: r.intact / 100 };
  return { text: r.quality === 'fair' ? x.doubtful : x.damaged, part: null };
}
