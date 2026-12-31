/* Step 2: what was found, and which of it to recover. */
import { useEffect, useState } from 'react';
import { failure, get, post } from '../core/api';
import { useDevices } from '../core/devices';
import { expected, isLocked } from '../core/disks';
import { isTop, back as goBack, go, PLAIN, top, type Place } from '../core/route';
import { called } from '../core/names';
import { useListing, type Listing } from '../core/listing';
import { openSheet, pulse, useScan } from '../core/store';
import type { Family, Query, ScanBrief, ScanFull } from '../core/types';
import { goDeeper } from '../core/work';
import { useKeys } from '../parts/keys';
import { Arrow, Check, explain, Failed, Pick, Tick, useAct } from '../parts/small';
import { useWords, type Words } from '../words';
import { ageOf, sizeOf } from '../sheets/conds';
import { Files, isWall, useLayout } from './files';
import { One } from './one';

type At = Extract<Place, { step: 2 }>;

/** Conditions that go with the viewer from place to place. */
const strict = (q: Query) => q.whole || q.exts.length > 0 || q.minSize !== undefined || q.maxSize !== undefined || q.after !== undefined || q.before !== undefined;
export const loosen = (q: Query): Query => ({ ...q, whole: false, exts: [], minSize: undefined, maxSize: undefined, after: undefined, before: undefined });

export function Found({ place }: { place: At }) {
  const scan = useScan(place.scan);
  // The program was started anew: this search is no more.
  useEffect(() => {
    if (!scan) go({ step: 1 }, 'replace');
  }, [scan]);
  return scan ? <Inside place={place} scan={scan} /> : <main />;
}

function Inside({ place, scan }: { place: At; scan: ScanBrief }) {
  const w = useWords();
  const { query } = place;
  const list = useListing(scan.id, query, scan);
  const { view } = list;
  const layout = useLayout((l) => l.is);
  const wide = !!query.text.trim();
  const atTop = isTop(query) && !wide;
  const up = above(place, list);
  useKeys((k) => {
    if (k !== 'Escape' || place.file !== null) return;
    const t = document.activeElement;
    // Leaves the field first, then the place.
    if (t instanceof HTMLInputElement && t.type === 'search') {
      t.blur();
      if (!query.text) return true;
    }
    if (up) goBack(up);
    return true;
  });
  if (place.file !== null) return <One place={place} scan={scan} list={list} id={place.file} />;

  const set = (q: Partial<Query>) => go({ ...place, query: { ...query, ...q } }, 'replace');
  const here = view?.place ? called(w, view.place, scan.volumes) : null;
  const conds = said(w, query);
  const kinds: [Family, number][] = view?.files ? view.kinds : [];
  const all = view?.count ?? 0;
  const marked = view?.marked ?? 0;
  return (
    <main tabIndex={-1}>
      <div className="cap">
        {atTop ? (
          <Tabs w={w} by={query.by} timed={!view || view.timed || !(view.count + view.hidden.service + view.hidden.lost)} set={(by, how) => go({ ...place, query: { ...top(query), by } }, how)} />
        ) : (
          <div className="path">
            <button type="button" className="back" onClick={() => up && goBack(up)}>
              <Arrow to="left" />
              <span className="cut">{backName(w, up, list, scan)}</span>
            </button>
            <h1 className="big cut">{wide || !here ? w.found.results : here.name}</h1>
            {view && all > 0 && <span className="dim flat">{[!wide && here?.about, w.files(all), w.f.bytes(view.bytes)].filter(Boolean).join(', ')}</span>}
          </div>
        )}
        <Find key={`${query.event}|${query.dir}|${query.kind}|${query.volume}`} text={query.text} hint={here && !isTop(query) ? w.found.findIn(here.short) : w.found.find} set={(text) => set({ text, only: undefined })} />
      </div>
      <div className="bar">
        <label className="check">
          <Tick of={all} marked={marked} disabled={!all} onChange={(on) => void list.mark(on, { query })} />
          <b>{!marked ? w.found.markAll(all) : marked >= all ? w.found.allMarked(all) : w.found.someMarked(marked, all)}</b>
        </label>
        {kinds.length > 1 && (
          <Pick<Family | ''>
            label={w.found.byKind}
            is={query.only ?? ''}
            set={(k) => set({ only: k || undefined })}
            of={[['', w.found.all, kinds.reduce((a, k) => a + k[1], 0)] as const, ...kinds.map(([k, n]) => [k, w.kinds[k], n] as const)].map(([k, text, n]) => [
              k,
              <>
                {text} <span className="dim">{w.f.num(n)}</span>
              </>,
            ])}
          />
        )}
        <Check on={query.whole} set={(whole) => set({ whole })}>
          {w.found.whole}
        </Check>
        <button type="button" className="link" onClick={() => openSheet({ kind: 'conds' })}>
          {conds ? w.found.conds(conds) : w.found.more}
        </button>
        {conds && (
          <button type="button" className="link" onClick={() => go({ ...place, query: { ...loosen(query), whole: query.whole } }, 'replace')}>
            {w.found.drop}
          </button>
        )}
        {!!view?.files && (
          <div className="right">
            <Pick
              label={w.found.look}
              is={isWall(layout, list) ? 'wall' : 'list'}
              set={(is) => useLayout.setState({ is })}
              of={[
                ['wall', w.found.asPictures],
                ['list', w.found.asList],
              ]}
            />
          </div>
        )}
        {atTop && <Tell scan={scan} w={w} />}
      </div>
      <div className="frame fill">
        {list.newer && (
          <button type="button" className="pill go fresh" onClick={() => void list.refresh(true)}>
            {w.found.newer(list.newer.files - (view?.files ?? 0))}. {w.found.show}
          </button>
        )}
        <Files list={list} scan={scan} place={place} tail={<Tail list={list} scan={scan} place={place} atTop={atTop} wide={wide} here={here?.short ?? null} set={set} />} />
      </div>
    </main>
  );
}

/** One level up from a place; `null` at the very top. */
function above(p: At, list: Listing): At | null {
  const q = p.query;
  if (q.text.trim()) return { ...p, query: { ...q, text: '', only: undefined } };
  if (isTop(q)) return null;
  const up = list.view?.place?.up;
  if (up && (q.dir || q.volume === undefined || up.dir)) return { ...p, query: { ...top(q), volume: up.volume ?? undefined, dir: up.dir } };
  return { ...p, query: top(q) };
}

function backName(w: Words, up: At | null, list: Listing, scan: ScanBrief) {
  if (!up || isTop(up.query)) return up?.query.text ? w.found.results : w.found.everything;
  if (list.query.text.trim()) return list.view?.place ? called(w, list.view.place, scan.volumes).short : w.back;
  return called(w, { volume: up.query.volume, dir: up.query.dir }, scan.volumes).short;
}

function Tabs({ w, by, timed, set }: { w: Words; by: Query['by']; timed: boolean; set: (by: Query['by'], how?: 'replace') => void }) {
  const f = w.found;
  const tabs = [...(timed ? [['time', f.byTime, f.byTime1] as const] : []), ['folder', f.byFolder, f.byFolder] as const, ['kind', f.byKind, f.byKind] as const];
  // A disk without times is laid out by folders: by time all would be one heap.
  const isHeap = !timed && by === 'time';
  useEffect(() => {
    if (isHeap) set('folder', 'replace');
  }, [isHeap]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div className="tabs" role="group" aria-label={f.layout}>
      {tabs.map(([k, long, short]) => (
        <button key={k} type="button" className="big" aria-pressed={by === k} onClick={() => by !== k && set(k)}>
          <span className="large">{long}</span>
          <span className="small">{short}</span>
        </button>
      ))}
    </div>
  );
}

/** Typing must not wait for the answer, so the field has a text of its own. */
function Find({ text, hint, set }: { text: string; hint: string; set: (t: string) => void }) {
  const [own, setOwn] = useState(text);
  useEffect(() => setOwn(text), [text]);
  useEffect(() => {
    if (own === text) return;
    const t = setTimeout(() => set(own), 180);
    return () => clearTimeout(t);
  }, [own]); // eslint-disable-line react-hooks/exhaustive-deps
  return <input type="search" className="find" value={own} placeholder={hint} aria-label={hint} spellCheck={false} autoComplete="off" onChange={(e) => setOwn(e.target.value)} />;
}

/** Conditions in a few words. */
function said(w: Words, q: Query): string {
  const [size, age] = [sizeOf(q), ageOf(q)];
  return [size !== 'any' && w.conds.sizes1[size], age !== 'any' && w.conds.ages1[age], q.exts.join(' ')].filter(Boolean).join(', ');
}

function Tell({ scan, w }: { scan: ScanBrief; w: Words }) {
  const f = w.found;
  const busy = scan.status === 'running';
  const text = !busy ? f.tip : scan.stopping ? f.stopping : scan.waiting ? f.waitingTip : scan.paused ? f.pausedTip : scan.left ? f.left(w.f.lasts(scan.left)) : f.busy;
  return (
    <div className="tell">
      <span className={busy ? '' : 'large'} aria-live="polite">
        {text}
      </span>
      {busy && !scan.stopping && (
        <button type="button" className="link" onClick={() => void post(`/scans/${scan.id}/${scan.paused ? 'resume' : 'pause'}`).then(pulse)}>
          {scan.paused ? f.resume : f.pause}
        </button>
      )}
      <button type="button" className="link" onClick={() => openSheet({ kind: 'scan', scan: scan.id })}>
        {busy ? f.progress : f.report}
      </button>
    </div>
  );
}

function Tail({ list, scan, place, atTop, wide, here, set }: { list: Listing; scan: ScanBrief; place: At; atTop: boolean; wide: boolean; here: string | null; set: (q: Partial<Query>) => void }) {
  const w = useWords();
  const f = w.found;
  const { view, trouble } = list;
  const { list: devices } = useDevices();
  const { busy, trouble: failed, act } = useAct();
  if (!view) return trouble ? <div className="none">{explain(w, trouble)}</div> : null;
  const { query } = place;
  const running = scan.status === 'running';
  const isEmpty = !view.count;
  const narrowed = strict(query) || query.only !== undefined;
  const everywhere = isTop(query);
  const { service, lost } = view.hidden;

  const device = devices?.find((d) => [scan.source, scan.label].some((s) => s.toLowerCase() === d.path.toLowerCase()));
  const disk = devices?.find((d) => d.path === device?.parent || d.path.toLowerCase() === device?.extents[0]?.disk.toLowerCase()) ?? device;
  const seconds = device && disk ? expected(disk, device, 'deep') * (1 - Math.min(1, scan.swept / Math.max(1, scan.size))) : null;
  const deeper = () => act(async () => goDeeper(scan, (await get<ScanFull>(`/scans/${scan.id}`)).options));
  const canDeepen = (atTop || (isEmpty && everywhere)) && !running && !scan.complete;
  const isHalf = scan.swept > 0;

  const line = (name: string, sub: string, text: string, label: string, run: () => void) => (
    <div className="act tri">
      <div>
        <b>{name}</b>
        {sub && <p className="dim">{sub}</p>}
      </div>
      <p>{text}</p>
      <div>
        <button type="button" className="pill" disabled={busy} onClick={run}>
          {label}
        </button>
      </div>
    </div>
  );
  const said = view.place?.gone
    ? f.gone
    : running && !narrowed && !wide
      ? f.emptyYet
      : wide && here
        ? f.emptyFindIn(here)
        : wide
          ? f.emptyFind
          : narrowed
            ? f.emptyConds
            : scan.volumes.some(isLocked)
              ? w.disks.chances.locked
              : f.empty;
  return (
    <>
      {scan.status === 'failed' && atTop && <Broken scan={scan} w={w} />}
      {isEmpty && (
        <div className="none">
          <p>{said}</p>
          {(wide || narrowed || view.place?.gone) && (
            <div className="two">
              {wide && !everywhere && (
                <button type="button" className="pill" onClick={() => go({ ...place, query: { ...top(query), text: query.text } })}>
                  {f.wider}
                </button>
              )}
              {(narrowed || view.place?.gone || (wide && everywhere)) && (
                <button type="button" className="pill" onClick={() => (narrowed ? set({ ...loosen(query), only: undefined }) : go({ ...place, query: { ...PLAIN, by: query.by } }))}>
                  {narrowed ? f.dropAll : f.showAll}
                </button>
              )}
            </div>
          )}
        </div>
      )}
      <div className="tail acts">
        {failed && <Failed of={failed} />}
        {canDeepen && line(isHalf ? f.half : f.deeper, seconds ? w.f.lasts(seconds) : '', isHalf ? f.resumeText : f.deeperText, isHalf ? f.resumeGo : f.deeperGo, deeper)}
        {(service > 0 || query.service) && (!running || !atTop) && line(f.service, service ? w.f.num(service) : '', query.service ? f.serviceShown : f.serviceText, query.service ? f.hide : f.show, () => set({ service: !query.service }))}
        {(lost > 0 || query.lost) && (!running || !atTop) && line(f.lost, lost ? w.f.num(lost) : '', query.lost ? f.lostShown : f.lostText, query.lost ? f.hide : f.show, () => set({ lost: !query.lost }))}
      </div>
    </>
  );
}

/** Why a search has ended before its time. */
function Broken({ scan, w }: { scan: ScanBrief; w: Words }) {
  const [full, setFull] = useState<ScanFull | null>(null);
  useEffect(() => void get<ScanFull>(`/scans/${scan.id}`).then(setFull, () => {}), [scan.id, scan.status]);
  return (
    <div className="none">
      <b>{w.found.failed}</b>
      {full?.error && <Failed of={failure(full.error)} />}
    </div>
  );
}
