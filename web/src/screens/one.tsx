/* One file: what it looks like, how much of it is left, and its neighbours. */
import { useEffect, useRef, useState } from 'react';
import { asTrouble, fileUrl, get, isAbort, type Trouble } from '../core/api';
import type { Listing } from '../core/listing';
import { folder } from '../core/names';
import { back, go, type Place } from '../core/route';
import { useStore } from '../core/store';
import type { Peek, Row, ScanBrief } from '../core/types';
import { Ext, Face } from '../parts/faces';
import { useKeys } from '../parts/keys';
import { Arrow, explain, Meter, Pairs, Tick } from '../parts/small';
import { Pin } from '../parts/strip';
import { useWords, type Words } from '../words';
import { lookedAt } from './files';
import { listKey } from '../core/route';
import { dump } from '../parts/hex';

type At = Extract<Place, { step: 2 }>;
type Full = Row & { path: string; sector: number };

const AROUND = 9;

export function One({ place, scan, list, id }: { place: At; scan: ScanBrief; list: Listing; id: number }) {
  const w = useWords();
  const [at, setAt] = useState<number | null>(() => {
    const i = list.indexOf(id);
    return i < 0 ? null : i;
  });
  const [file, setFile] = useState<Full | null>(null);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  const [nerd, setNerd] = useState(false);
  const files = list.view?.files ?? 0;
  const row = at === null || at < 0 ? undefined : list.row(at);
  const known = row?.id === id ? row : file?.id === id ? file : undefined;
  const f1 = known && { ...known, marked: row?.id === id ? row.marked : known.marked };

  // Its place in the list, wherever it was opened from.
  const serial = list.view?.serial;
  useEffect(() => {
    if (serial === undefined) return;
    let off = false;
    void list.locate(id).then((i) => !off && setAt(i), () => {});
    return () => void (off = true);
  }, [list, id, serial]);
  useEffect(() => {
    if (at !== null && at >= 0) list.need(at - AROUND, at + AROUND + 1);
  });
  useEffect(() => {
    lookedAt(listKey(place.scan, place.query), id);
    const ctl = new AbortController();
    setTrouble(null);
    get<Full>(`/scans/${scan.id}/entry/${id}`, ctl.signal).then(setFile, (e) => !isAbort(e) && setTrouble(asTrouble(e)));
    return () => ctl.abort();
  }, [scan.id, id]); // eslint-disable-line react-hooks/exhaustive-deps

  const leave = () => back({ ...place, file: null });
  const turn = (to: number) => {
    const r = list.row(to);
    if (r) {
      setAt(to);
      go({ ...place, file: r.id }, 'replace');
    }
  };
  const flip = (on: boolean) => void list.mark(on, { ids: [id] });
  useKeys((k, own) => {
    if (k === 'Escape') leave();
    else if ((k === 'ArrowRight' || k === 'ArrowDown') && at !== null) turn(at + 1);
    else if ((k === 'ArrowLeft' || k === 'ArrowUp') && at !== null) turn(at - 1);
    else if (k === ' ' && own && f1) flip(!f1.marked);
    else return;
    return true;
  });

  const film = at === null || at < 0 ? [] : Array.from({ length: AROUND * 2 + 1 }, (_, i) => at - AROUND + i).filter((i) => i >= 0 && i < files);
  return (
    <main tabIndex={-1}>
      <div className="cap">
        <div className="path">
          <button type="button" className="back" onClick={leave}>
            <Arrow to="left" />
            {w.back}
          </button>
          <h1 className="big cut">{f1?.name ?? '…'}</h1>
          {at !== null && at >= 0 && files > 1 && <span className="dim flat">{w.of(w.f.num(at + 1), w.f.num(files))}</span>}
        </div>
      </div>
      <div className="one fill">
        <div className="stage">
          <div className="show">
            {trouble ? <div className="blank">{trouble.code === 'not_found' ? w.one.gone : explain(w, trouble)}</div> : f1 && <Look key={id} scan={scan.id} f={f1} w={w} />}
            {files > 1 && at !== null && at >= 0 && (
              <>
                <button type="button" className="turn" disabled={at <= 0} aria-label={w.one.prev} onClick={() => turn(at - 1)}>
                  <Arrow to="left" />
                </button>
                <button type="button" className="turn next" disabled={at >= files - 1} aria-label={w.one.next} onClick={() => turn(at + 1)}>
                  <Arrow to="right" />
                </button>
              </>
            )}
          </div>
          {film.length > 1 && (
            <div className="film">
              {film.map((i) => {
                const r = list.row(i);
                return (
                  <button key={i} type="button" aria-label={r?.name} title={r?.name} aria-current={i === at || undefined} onClick={() => turn(i)}>
                    {r && <Face scan={scan.id} of={r} height={56} tiny />}
                    {r?.marked && <i aria-hidden="true" />}
                  </button>
                );
              })}
            </div>
          )}
        </div>
        {f1 && (
          <aside className="facts scroll" aria-label={w.one.about}>
            <label className="check">
              <Tick of={1} marked={f1.marked ? 1 : 0} onChange={flip} />
              {w.one.save}
            </label>
            <Facts f={f1} full={file?.id === id ? file : null} scan={scan} timed={list.view?.timed ?? true} w={w} />
            <button type="button" className="link" aria-expanded={nerd} onClick={() => setNerd(!nerd)}>
              {nerd ? w.one.nerdOff : w.one.nerd}
            </button>
            {nerd && file?.id === id && <Nerd f={file} scan={scan} w={w} />}
            <p className="dim keys large">{w.one.keys}</p>
          </aside>
        )}
      </div>
    </main>
  );
}

function Facts({ f, full, scan, timed, w }: { f: Row; full: Full | null; scan: ScanBrief; timed: boolean; w: Words }) {
  const o = w.one;
  const isPart = f.intact < 100 && f.quality !== 'lost';
  const isNew = f.state === 'carved';
  const t = (v: number | null) => v !== null && w.f.when(v);
  const v = scan.volumes.find((v) => v.index === f.volume);
  return (
    <>
      <div className="state">
        <p>{isPart ? o.left(w.f.percent(f.intact)) : o.verdict[f.quality]}</p>
        {isPart && <Meter part={f.intact / 100} label={o.survived} />}
        {isNew && <p className="dim">{o.byContent}</p>}
        {f.rescued && (
          <p>
            <b>{o.already}</b>
          </p>
        )}
      </div>
      <Pairs
        of={[
          !isNew && [o.was, folder(w, f.dir) || (v?.label ?? '/')],
          [o.size, w.f.bytes(f.size)],
          f.dims && [o.dims, `${f.dims[0]} × ${f.dims[1]}`],
          f.state !== 'existing' && [o.deleted, t(f.deleted) || (timed ? o.unknown : o.notKept)],
          !!f.modified && [o.changed, t(f.modified)],
          !!f.created && [o.created, t(f.created)],
          !!full?.accessed && [o.opened, t(full.accessed)],
        ]}
      />
    </>
  );
}

function Nerd({ f, scan, w }: { f: Full; scan: ScanBrief; w: Words }) {
  const o = w.one;
  const [peek, setPeek] = useState<Peek | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    setPeek(null);
    get<Peek>(`/scans/${scan.id}/peek/${f.id}`, ctl.signal).then(setPeek, () => {});
    return () => ctl.abort();
  }, [scan.id, f.id]);
  const first = f.offset;
  return (
    <>
      {first !== null && <Pin at={first / Math.max(1, scan.size)} label={o.place} />}
      <Pairs
        of={[
          [o.pieces, first === null ? o.inTable : f.fragments === 1 ? o.onePiece : o.nPieces(f.fragments)],
          first !== null && [o.sector, w.f.num(Math.floor(first / f.sector))],
          [o.source, `${w.states[f.state]}, ${f.origin}`],
          ...f.flags.filter((k) => w.flags[k]).map((k) => ['', w.flags[k]] as const),
        ]}
      />
      {peek && peek.hex && <div className="hex">{dump(peek.hex.slice(0, 512), 0, 8)}</div>}
    </>
  );
}

function Look({ scan, f, w }: { scan: number; f: Row; w: Words }) {
  const boot = useStore((s) => s.boot)!;
  const [peek, setPeek] = useState<Peek | null>(null);
  const [failed, setFailed] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (f.quality === 'lost' || f.size === 0) return;
    const ctl = new AbortController();
    get<Peek>(`/scans/${scan}/peek/${f.id}`, ctl.signal).then(setPeek, (e) => !isAbort(e) && setFailed(true));
    return () => ctl.abort();
  }, [scan, f.id, f.quality, f.size]);
  const url = fileUrl(boot, scan, f.id);
  const blank = (text?: string) => (
    <div className="blank">
      <Ext name={f.name} />
      <p>
        {w.kind[familyOf(f.category)]}, {w.f.bytes(f.size)}
        {text && `. ${text}`}
      </p>
    </div>
  );
  if (f.quality === 'lost' || f.size === 0) return blank(f.quality === 'lost' ? w.one.verdict.lost : undefined);
  if (failed) return peek?.kind === 'image' || peek?.kind === 'video' ? <Small scan={scan} f={f} otherwise={blank(w.one.noPreview)} /> : blank(w.one.notRead);
  if (!peek) return null;
  switch (peek.kind) {
    case 'image':
      return <img src={url} alt={f.name} onError={() => setFailed(true)} />;
    case 'video':
      return <video src={url} controls preload="metadata" onError={() => setFailed(true)} />;
    case 'audio':
      return <audio src={url} controls preload="metadata" onError={() => setFailed(true)} />;
    case 'text':
      return (
        <div ref={box} className="page" tabIndex={0}>
          {peek.text!.text}
        </div>
      );
  }
  // A raw photograph has a small one inside.
  return f.picture ? <Small scan={scan} f={f} otherwise={blank(w.one.noPreview)} /> : blank(w.one.noPreview);
}

function Small({ scan, f, otherwise }: { scan: number; f: Row; otherwise: React.ReactNode }) {
  const boot = useStore((s) => s.boot)!;
  const [failed, setFailed] = useState(false);
  return failed ? otherwise : <img src={fileUrl(boot, scan, f.id, 'thumb')} alt={f.name} onError={() => setFailed(true)} />;
}

const FAMILY: Record<string, keyof Words['kind']> = { image: 'photo', video: 'video', document: 'document', audio: 'sound', mail: 'mail', archive: 'archive', code: 'data', database: 'data', executable: 'program' };
const familyOf = (category: string) => FAMILY[category] ?? 'other';
