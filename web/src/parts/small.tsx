/* The smallest pieces, used on every screen. */
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { post, asTrouble, type Trouble } from '../core/api';
import { say, useWords, type Words } from '../words';

export function Arrow({ to }: { to: 'left' | 'right' }) {
  return (
    <svg className="arrow" viewBox="0 0 12 12" aria-hidden="true">
      <path d={to === 'left' ? 'M8 1L3 6l5 5' : 'M4 1l5 5-5 5'} />
    </svg>
  );
}

/** A mark over many files: all, some or none of them. */
export function Tick({ of, marked, label, onChange, disabled }: { of: number; marked: number; label?: string; onChange: (on: boolean, shift: boolean) => void; disabled?: boolean }) {
  const box = useRef<HTMLInputElement>(null);
  const shift = useRef(false);
  const some = marked > 0 && marked < of;
  useEffect(() => {
    box.current!.indeterminate = some;
  }, [some]);
  return (
    <input
      ref={box}
      type="checkbox"
      className="mark"
      aria-label={label}
      checked={of > 0 && marked >= of}
      disabled={disabled}
      onClick={(e) => (shift.current = e.shiftKey)}
      onChange={() => onChange(marked < of, shift.current)}
    />
  );
}

export function Check({ on, set, children, disabled }: { on: boolean; set: (on: boolean) => void; children: ReactNode; disabled?: boolean }) {
  return (
    <label className="check">
      <input type="checkbox" checked={on} disabled={disabled} onChange={() => set(!on)} />
      <span>{children}</span>
    </label>
  );
}

/** One of several words, as buttons in a line. */
export function Pick<T extends string>({ of, is, set, label }: { of: readonly (readonly [T, ReactNode])[]; is: T; set: (v: T) => void; label: string }) {
  return (
    <div className="pick" role="group" aria-label={label}>
      {of.map(([v, text]) => (
        <button key={v} type="button" aria-pressed={v === is} onClick={() => set(v)}>
          {text}
        </button>
      ))}
    </div>
  );
}

export function Field({ label, children }: { label: ReactNode; children: ReactNode }) {
  return (
    <label className="field">
      <span className="dim">{label}</span>
      {children}
    </label>
  );
}

export function Pairs({ of, className = '' }: { of: readonly (readonly [ReactNode, ReactNode] | false | null | undefined)[]; className?: string }) {
  return (
    <dl className={'pairs ' + className}>
      {of.map(
        (p, i) =>
          p && (
            <div key={i} style={{ display: 'contents' }}>
              <dt>{p[0]}</dt>
              <dd>{p[1]}</dd>
            </div>
          ),
      )}
    </dl>
  );
}

export function Meter({ part, label, className = '' }: { part: number; label: string; className?: string }) {
  const p = Math.round(Math.min(1, Math.max(0, part)) * 100);
  return (
    <div className={'meter ' + className} role="progressbar" aria-label={label} aria-valuenow={p} aria-valuemin={0} aria-valuemax={100}>
      <div style={{ width: `${part * 100}%` }} />
    </div>
  );
}

/** What has happened, in the language of the page. */
export function explain(w: Words, t: Trouble): string {
  if (t.text) return say(w, t.text);
  return w.errors[t.code] ?? t.message;
}

export function Failed({ of }: { of: Trouble | null }) {
  const w = useWords();
  return of && <p className="trouble any" role="alert">{explain(w, of)}</p>;
}

/** Runs one thing at a time and remembers how it failed. */
export function useAct() {
  const [busy, setBusy] = useState(false);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  const act = async (run: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    setTrouble(null);
    try {
      await run();
    } catch (e) {
      setTrouble(asTrouble(e));
    } finally {
      setBusy(false);
    }
  };
  return { busy, trouble, act };
}

export function Copy({ text, children }: { text: string; children?: ReactNode }) {
  const w = useWords();
  const [done, setDone] = useState(false);
  const copy = () => {
    void navigator.clipboard.writeText(text).then(() => {
      setDone(true);
      setTimeout(() => setDone(false), 2000);
    });
  };
  return (
    <button type="button" className="link" onClick={copy}>
      {done ? w.copied : (children ?? w.copy)}
    </button>
  );
}

export const command = (path: string) => void post(path).catch(() => {});
