/*
 * What the viewer likes. A cookie, because the copy of the program with
 * administrator rights answers at another port: cookies do not tell ports
 * apart, and there is nothing secret in this one.
 */
import { create } from 'zustand';
import { LANGS, type Lang } from '../words';
import { tell } from './shell';

export type Look = 'system' | 'dark' | 'light';

interface Prefs {
  look: Look;
  lang: Lang | 'system';
  /** The first acquaintance has taken place. */
  met: boolean;
}

function read(): Prefs {
  const [look, lang, met] = (/(?:^|; )xfdr=([\w.-]*)/.exec(document.cookie)?.[1] ?? '').split('.');
  return {
    look: look === 'dark' || look === 'light' ? look : 'system',
    lang: lang && Object.hasOwn(LANGS, lang) ? (lang as Lang) : 'system',
    met: met === '1',
  };
}

export const usePrefs = create<Prefs>(read);

const light = matchMedia('(prefers-color-scheme: light)');

function paint() {
  const { look } = usePrefs.getState();
  const is = look === 'system' ? (light.matches ? 'light' : 'dark') : look;
  document.documentElement.dataset.look = is;
  tell({ light: is === 'light' });
}

export function setPrefs(p: Partial<Prefs>) {
  usePrefs.setState(p);
  const s = usePrefs.getState();
  document.cookie = `xfdr=${s.look}.${s.lang}.${s.met ? 1 : 0}; path=/; max-age=31536000; samesite=strict`;
  paint();
}

light.addEventListener('change', paint);
paint();
