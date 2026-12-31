/*
 * Browsers do not draw elements of tens of millions of pixels, and a list of a
 * million files is that long. A part of the page that would be longer than
 * `LIMIT` is made `LIMIT` tall, and scrolling through it goes faster.
 */
const LIMIT = 8_000_000;

export interface Window {
  /** Height of the element on the page. */
  tall: number;
  /** What of the list is seen, with some space around. */
  from: number;
  to: number;
  /** To be added to a place in the list to get a place in the element. */
  shift: number;
}

/** `top`: how far the element's beginning is scrolled away; may be negative. */
export function windowOf(top: number, height: number, view: number, spare = 500): Window {
  const tall = Math.min(height, LIMIT);
  if (tall === height) return { tall, from: top - spare, to: top + view + spare, shift: 0 };
  const at = Math.min(Math.max(top, 0), tall - view);
  const seen = (at / (tall - view)) * (height - view);
  return { tall, from: seen + top - at - spare, to: seen + top - at + view + spare, shift: at - seen };
}

/** Where to scroll the element to for a place in the list to be at the top. */
export function scrollTo(y: number, height: number, view: number): number {
  const tall = Math.min(height, LIMIT);
  return tall === height ? y : (Math.min(y, height - view) / (height - view)) * (tall - view);
}
