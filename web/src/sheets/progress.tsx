/* How a search goes, and keeping it for later. */
import { useEffect, useState } from 'react';
import { failure, get, post } from '../core/api';
import { useDevices } from '../core/devices';
import { isLocked, sourceName } from '../core/disks';
import { volume } from '../core/names';
import { remember } from '../core/past';
import { usePlace } from '../core/route';
import { openSheet, pulse, useStore } from '../core/store';
import type { ScanBrief, ScanFull, Spot } from '../core/types';
import { Failed, Field, Pairs, Pick, useAct } from '../parts/small';
import { FoundMap } from '../parts/strip';
import { say, useWords } from '../words';

export function Progress({ brief }: { brief: ScanBrief }) {
  const w = useWords();
  const { list: devices } = useDevices();
  const s = w.scan;
  const { f } = w;
  const [full, setFull] = useState<ScanFull | null>(null);
  const running = brief.status === 'running';
  useEffect(() => {
    let timer = 0;
    let off = false;
    const look = () =>
      get<ScanFull>(`/scans/${brief.id}`)
        .then((v) => !off && setFull(v), () => {})
        .finally(() => !off && running && (timer = window.setTimeout(look, 1000)));
    void look();
    return () => {
      off = true;
      clearTimeout(timer);
    };
  }, [brief.id, brief.mode, running]);
  if (!full) return null;
  const x = full;
  const percent = f.percent(x.progress * 100);
  const isSweep = running && x.stage === 'sweep';
  const act = (what: string) => void post(`/scans/${x.id}/${what}`).then(pulse);
  return (
    <>
      <FoundMap map={x.map} at={isSweep ? x.position / Math.max(1, x.size) : null} label={s.map} />
      <p className="dim">{s.mapText}</p>
      <Pairs
        of={[
          [s.mode, s.modes[x.mode]],
          running && [s.stage, `${s.stages[x.stage]}, ${percent}`],
          running ? x.left !== null && [s.left, f.lasts(x.left)] : x.status === 'cancelled' ? [s.stopped, s.stoppedAt(f.percent((x.swept / Math.max(1, x.size)) * 100))] : [s.took, f.took(x.elapsedMs / 1000)],
          // Of a search by content only the free space counts.
          [s.read, isSweep ? w.of(f.bytes(x.done), f.bytes(x.total)) : f.bytes(x.bytesRead)],
          running && !x.paused && [s.speed, f.speed(x.speed)],
          [s.unread, x.badBytes ? f.bytes(x.badBytes) : s.nothing],
          x.freeSeen > 0 && [s.zeros, s.zerosText(f.percent((x.freeZero / x.freeSeen) * 100))],
          [s.written, s.nothing],
        ]}
      />
      {x.error && <Failed of={failure(x.error)} />}
      {running && (
        <div className="two">
          <button type="button" className="pill" onClick={() => act(x.paused ? 'resume' : 'pause')}>
            {x.paused ? w.found.resume : w.found.pause}
          </button>
          <button type="button" className="pill" onClick={() => act('cancel')}>
            {w.stop}
          </button>
        </div>
      )}
      {x.volumes.length > 0 && (
        <>
          <h3>{s.volumes}</h3>
          <Pairs
            of={x.volumes.map((v) => [
              w.volumes[v.origin],
              <>
                {volume(w, { index: v.index, origin: v.origin, len: v.len, fs: v.fs?.kind ?? null, label: v.fs?.label ?? null, error: v.error })}
                <br />
                <span className="dim">{isLocked({ fs: v.fs?.kind ?? null }) ? w.disks.chances.locked : v.error ? say(w, v.error) : s.volumeFound(v.found)}</span>
              </>,
            ])}
          />
        </>
      )}
      <button type="button" className="link low" onClick={() => openSheet({ kind: 'disk', source: x.source, name: sourceName(brief, devices), size: x.size, seconds: 0 })}>
        {s.about}
      </button>
      <h3>{s.log}</h3>
      <Pairs className="log" of={x.log.toReversed().map((l) => [f.clock(l.at), say(w, l)])} />
      {!running && <Keep scan={brief} />}
    </>
  );
}

type Kind = 'xfdr' | 'csv' | 'json' | 'html';

/** The same place, another kind of file. */
const as = (path: string, kind: Kind) => path.replace(/\.(xfdr|csv|json|html)$/i, '') + '.' + kind;

function Keep({ scan }: { scan: ScanBrief }) {
  const w = useWords();
  const s = w.scan;
  const place = usePlace();
  const boot = useStore((x) => x.boot)!;
  const { list: devices } = useDevices();
  const [kind, setKind] = useState<Kind>('xfdr');
  const [path, setPath] = useState<string | null>(null);
  const [said, setSaid] = useState('');
  const { busy, trouble, act } = useAct();
  const name = sourceName(scan, devices)
    .replace(/[<>:"/\\|?*]+/g, ' ')
    .replace(/\.(img|dd|raw|vhdx?|vmdk|qcow2)$/i, '')
    .trim();

  // The first disk where writing does no harm.
  useEffect(() => {
    void get<Spot[]>(`/places?scan=${scan.id}`).then((v) => {
      const spot = v.filter((x) => x.verdict === 'safe').sort((a, b) => Number(a.sameDisk) - Number(b.sameDisk))[0];
      setPath((p) => p ?? (spot ? as([spot.path.replace(/[\\/]+$/, ''), name || 'xfdr'].join(boot.separator), kind) : ''));
    }, () => {});
  }, [scan.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const save = () =>
    act(async () => {
      setSaid('');
      if (kind === 'xfdr') {
        const r = await post<{ path: string }>(`/scans/${scan.id}/save`, { path });
        remember({ path: r.path, name: sourceName(scan, devices), found: scan.found, at: scan.startedAt });
        setSaid(s.keptScan(r.path));
      } else {
        // The list is what the viewer sees now.
        const query = place.step === 2 ? place.query : undefined;
        const r = await post<{ path: string; count: number }>(`/scans/${scan.id}/export`, { path, format: kind, query, lang: w.lang });
        setSaid(s.keptList(r.count, r.path));
      }
    });
  return (
    <>
      <h3>{s.keep}</h3>
      <p>{s.keepText}</p>
      <Pick
        label={s.keep}
        is={kind}
        set={(k) => {
          setKind(k);
          setPath(path && as(path, k));
          setSaid('');
        }}
        of={[
          ['xfdr', s.keepScan],
          ['csv', 'CSV'],
          ['html', 'HTML'],
          ['json', 'JSON'],
        ]}
      />
      <Field label={s.where}>
        <input type="text" value={path ?? ''} spellCheck={false} onChange={(e) => setPath(e.target.value)} />
      </Field>
      <button type="button" className="pill" disabled={busy || !path} onClick={save}>
        {kind === 'xfdr' ? s.keepScan : s.keepList}
      </button>
      <div aria-live="polite">
        <Failed of={trouble} />
        {said && <p className="any">{said}</p>}
      </div>
    </>
  );
}
