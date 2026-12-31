/* Conditions that are needed rarely. */
import { useState } from 'react';
import { useListing } from '../core/listing';
import { go, usePlace } from '../core/route';
import { closeSheet, useScan } from '../core/store';
import type { Order, Query } from '../core/types';
import { Check, Field } from '../parts/small';
import { useWords } from '../words';

const [KB, MB, DAY] = [1024, 1024 ** 2, 86_400_000];

export const SIZES = {
  any: {},
  small: { maxSize: 100 * KB },
  medium: { minSize: 100 * KB, maxSize: 10 * MB },
  large: { minSize: 10 * MB, maxSize: 100 * MB },
  huge: { minSize: 100 * MB },
} satisfies Record<string, { minSize?: number; maxSize?: number }>;
export type Size = keyof typeof SIZES;

/** Bounds are days, so that the address of a list means the same tomorrow. */
export const AGES = { any: null, month: 30, year: 365, old: -365 };
export type Age = keyof typeof AGES;

export const sizeOf = (q: Query): Size =>
  (Object.keys(SIZES) as Size[]).find((k) => {
    const s: { minSize?: number; maxSize?: number } = SIZES[k];
    return s.minSize === q.minSize && s.maxSize === q.maxSize;
  }) ?? 'any';

export function ageOf(q: Query): Age {
  if (q.before !== undefined) return 'old';
  if (q.after === undefined) return 'any';
  return Date.now() - q.after < 100 * DAY ? 'month' : 'year';
}

const bounds = (a: Age): Pick<Query, 'after' | 'before'> => {
  const days = AGES[a];
  const t = days === null ? 0 : new Date(Date.now() - Math.abs(days) * DAY).setHours(0, 0, 0, 0);
  return { after: days !== null && days > 0 ? t : undefined, before: days !== null && days < 0 ? t : undefined };
};

export function Conds() {
  const place = usePlace();
  return place.step === 2 ? <Form query={place.query} scan={place.scan} /> : null;
}

function Form({ query, scan }: { query: Query; scan: number }) {
  const w = useWords();
  const c = w.conds;
  const brief = useScan(scan);
  const list = useListing(scan, query, brief);
  const [exts, setExts] = useState(query.exts.join(' '));
  const set = (q: Partial<Query>) => go({ step: 2, scan, query: { ...query, ...q }, file: null }, 'replace');
  const timed = list.view?.timed ?? true;
  const orders: Order[] = ['natural', 'deleted', 'name', 'folder', 'size', 'state'];
  return (
    <>
      <Field label={c.size}>
        <select value={sizeOf(query)} onChange={(e) => set({ minSize: undefined, maxSize: undefined, ...SIZES[e.target.value as Size] })}>
          {(Object.keys(SIZES) as Size[]).map((k) => (
            <option key={k} value={k}>
              {c.sizes[k]}
            </option>
          ))}
        </select>
      </Field>
      <Field label={c.changed}>
        <select value={ageOf(query)} onChange={(e) => set(bounds(e.target.value as Age))}>
          {(Object.keys(AGES) as Age[]).map((k) => (
            <option key={k} value={k}>
              {c.ages[k]}
            </option>
          ))}
        </select>
      </Field>
      <Field label={c.exts}>
        <input
          type="text"
          value={exts}
          placeholder="jpg png docx"
          spellCheck={false}
          onChange={(e) => {
            setExts(e.target.value);
            set({ exts: e.target.value.toLowerCase().split(/[\s,;.*]+/).filter(Boolean) });
          }}
        />
      </Field>
      <Field label={c.order}>
        <select value={query.order} onChange={(e) => set({ order: e.target.value as Order, desc: false })}>
          {orders
            .filter((o) => timed || (o !== 'deleted' && o !== 'folder'))
            .map((o) => (
              <option key={o} value={o}>
                {o === 'natural' && !timed ? c.orders.natural2 : c.orders[o]}
              </option>
            ))}
        </select>
      </Field>
      <div>
        <Check on={query.service} set={(service) => set({ service })}>
          {c.service}
        </Check>
        <Check on={query.lost} set={(lost) => set({ lost })}>
          {c.lost}
        </Check>
      </div>
      <button type="button" className="pill go wide" onClick={closeSheet}>
        {c.fit(list.view?.count ?? 0)}
      </button>
      <button
        type="button"
        className="link"
        onClick={() => {
          setExts('');
          set({ exts: [], minSize: undefined, maxSize: undefined, after: undefined, before: undefined, order: 'natural', desc: false, service: false, lost: false });
        }}
      >
        {c.drop}
      </button>
    </>
  );
}
