/*
 * The link with the program. The key comes once, behind the "#" of the
 * address, and lives in this tab only.
 */
import { tell } from './shell';
import type { Boot, Failure, Text } from './types';

const SLOT = 'xfdr-key';

const key = (() => {
  const fresh = /^#k=([0-9a-f]{64})$/.exec(location.hash)?.[1];
  if (fresh) {
    history.replaceState(null, '', location.pathname + location.search);
    try {
      sessionStorage.setItem(SLOT, fresh);
    } catch {
      // Without the storage the key lives until the page is reloaded.
    }
    return fresh;
  }
  try {
    return sessionStorage.getItem(SLOT) ?? '';
  } catch {
    return '';
  }
})();

if (key) tell({ home: `${location.origin}/#k=${key}` });

export class Trouble extends Error {
  constructor(
    readonly code: string,
    message: string,
    /** Only what the program says, never this page. */
    readonly text?: Text,
  ) {
    super(message);
  }
}

export const failure = (f: Failure) => new Trouble(f.error, f.message, f.ru === undefined ? undefined : { ...f, en: f.message, ru: f.ru });

export const asTrouble = (e: unknown) => (e instanceof Trouble ? e : new Trouble('internal', String(e)));
export const isAbort = (e: unknown) => e instanceof DOMException && e.name === 'AbortError';

async function ask(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<Response> {
  if (!key) throw new Trouble('no_key', 'no key');
  const headers: Record<string, string> = { 'X-Xfdr': key };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let r: Response;
  try {
    r = await fetch('/api' + path, { method, headers, signal, body: body === undefined ? null : JSON.stringify(body) });
  } catch (e) {
    throw isAbort(e) ? e : new Trouble('gone', 'the program does not answer');
  }
  if (r.ok) return r;
  const why = (await r.json().catch(() => ({}))) as Partial<Failure>;
  throw failure({ ...why, error: why.error ?? 'internal', message: why.message ?? r.statusText });
}

export const get = async <T>(path: string, signal?: AbortSignal) => (await (await ask('GET', path, undefined, signal)).json()) as T;
export const post = async <T = unknown>(path: string, body: unknown = {}, signal?: AbortSignal) => (await (await ask('POST', path, body, signal)).json()) as T;
export const fetchFile = (scan: number, id: number, what: 'content' | 'thumb', signal?: AbortSignal) => ask('GET', `/scans/${scan}/${what}/${id}`, undefined, signal);

/** An address for players and large pictures, which cannot send the key. */
export const fileUrl = (boot: Boot, scan: number, id: number, what: 'content' | 'thumb' = 'content') => `/api/scans/${scan}/${what}/${id}?k=${boot.viewKey}`;

export const q = encodeURIComponent;
