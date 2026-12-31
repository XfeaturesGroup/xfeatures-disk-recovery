import { useEffect, useRef } from 'react';
import { useStore } from '../core/store';

const isTyping = (t: EventTarget | null) =>
  t instanceof HTMLSelectElement || t instanceof HTMLTextAreaElement || (t instanceof HTMLInputElement && !['checkbox', 'radio'].includes(t.type));

/**
 * Keys of a screen. A handler says `true` when the key was for it. While a
 * sheet is open or something is typed, only Escape gets through.
 */
export function useKeys(handle: (key: string, own: boolean, e: KeyboardEvent) => boolean | void) {
  const now = useRef(handle);
  now.current = handle;
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || useStore.getState().sheet) return;
      if (isTyping(e.target) && e.key !== 'Escape') return;
      // Space and Enter belong to the button they are pressed on.
      const own = !(e.target instanceof HTMLElement && e.target.closest('button, input, a, select'));
      if (now.current(e.key, own, e)) e.preventDefault();
    };
    addEventListener('keydown', f);
    return () => removeEventListener('keydown', f);
  }, []);
}
