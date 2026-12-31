/*
 * All that is said to the viewer. One more language is one more file like
 * de.ts, a line in LANGS, and lines in `phrases.txt` of the engine: the
 * compiler and the tests will name every phrase it lacks.
 */
import { create } from 'zustand';
import { get } from '../core/api';
import type { Text } from '../core/types';
import { de } from './de';
import { en, type Lang, type Words as Said } from './en';
import { es } from './es';
import { fr } from './fr';
import { it } from './it';
import { ja } from './ja';
import { pl } from './pl';
import { pt } from './pt';
import { ru } from './ru';
import { tr } from './tr';
import { uk } from './uk';
import { zh } from './zh';

/** `said`: what the engine says, by its English sentences. */
export type Words = Said & { said?: Record<string, string> };

/** Each language is called the way its speakers call it. */
export const LANGS: Record<Lang, { name: string; words: Words }> = {
  en: { name: 'English', words: en },
  de: { name: 'Deutsch', words: de },
  es: { name: 'Español', words: es },
  fr: { name: 'Français', words: fr },
  it: { name: 'Italiano', words: it },
  pl: { name: 'Polski', words: pl },
  pt: { name: 'Português', words: pt },
  tr: { name: 'Türkçe', words: tr },
  ru: { name: 'Русский', words: ru },
  uk: { name: 'Українська', words: uk },
  zh: { name: '简体中文', words: zh },
  ja: { name: '日本語', words: ja },
};

const known = (l: string | undefined): Lang | undefined => {
  const short = l?.toLowerCase().split('-')[0];
  return short && Object.hasOwn(LANGS, short) ? (short as Lang) : undefined;
};

export const useWords = create<Words>(() => LANGS[known(document.documentElement.lang) ?? known(navigator.language) ?? 'en'].words);

/** `lang`: chosen by the viewer, or else that of the system. */
export function speak(lang: string) {
  const l = known(lang) ?? 'en';
  document.documentElement.lang = l;
  const { words } = LANGS[l];
  useWords.setState(words, true);
  // English and Russian come with every message.
  if (l === 'en' || l === 'ru' || words.said) return;
  get<Record<string, string>>(`/phrases/${l}`).then(
    (said) => {
      words.said = said;
      if (useWords.getState().lang === l) useWords.setState({ said });
    },
    // Without them the engine speaks English.
    () => {},
  );
}

/** What the engine says, in the language of the page. */
export function say(w: Words, t: Text): string {
  if (w.lang === 'en' || w.lang === 'ru') return t[w.lang];
  const { pattern = '', args = [] } = t;
  // `NTFS: the volume is encrypted.`: a name before a sentence. The program
  // does the same in `text.rs`.
  const named = pattern.startsWith('{}: ') ? w.said?.[pattern.slice(4)] : undefined;
  const p = w.said?.[pattern] ?? (named && `{}: ${named}`);
  if (!p) return t.en;
  let i = 0;
  return p.replace(/\{\}/g, () => {
    const a = args[i++];
    return typeof a === 'number' ? w.f.bytes(a) : (a ?? '');
  });
}

export type { Lang };
