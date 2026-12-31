/* Where you are: three steps. The same line on every screen. */
import { useWords } from '../words';
import { back, go, isTop, PLAIN, top, usePlace, type Place } from '../core/route';
import { openSheet, saveJobOf, useScan, useStore } from '../core/store';
import { sourceName } from '../core/disks';
import { useDevices } from '../core/devices';
import { usePrefs } from '../core/prefs';

/** The place in the second step the viewer has left. */
let lastFiles: Extract<Place, { step: 2 }> | null = null;

export function filesPlace(scan: number): Place {
  return lastFiles?.scan === scan ? { ...lastFiles, file: null } : { step: 2, scan, query: PLAIN, file: null };
}

export function Head() {
  const w = useWords();
  const { f } = w;
  const place = usePlace();
  const current = useStore((s) => s.current);
  const scan = useScan(current);
  const jobs = useStore((s) => s.jobs);
  const { list: devices } = useDevices();
  const met = usePrefs((p) => p.met);
  if (place.step === 2) lastFiles = place;

  const h = w.head;
  const job = scan && saveJobOf(jobs, scan.id);
  const writing = job?.kind === 'recover' && job.running ? job : null;
  const written = writing && w.head.written(f.num(writing.filesDone), f.num(writing.files));
  const name = scan ? sourceName(scan, devices) : null;
  const percent = scan ? f.percent(scan.progress * 100) : '';
  const busy = scan?.status === 'running';
  const n = scan?.marked ?? 0;
  const saved = scan?.rescued ?? 0;
  const said = !scan
    ? h.noFiles
    : busy
      ? scan.waiting
        ? h.waiting(percent)
        : scan.paused
          ? h.paused(percent)
          : h.searching(percent)
      : scan.status === 'failed' && !scan.found
        ? h.failed
        : scan.status === 'cancelled'
          ? h.stopped(scan.found)
          : h.found(scan.found);

  const toFiles = () => {
    if (!scan) return;
    if (place.step === 2) {
      // The same button leads up to the very beginning of the step.
      if (place.file !== null || !isTop(place.query) || place.query.text) go({ step: 2, scan: scan.id, query: top(place.query), file: null });
    } else back(filesPlace(scan.id));
  };
  const step = (o: { n: 1 | 2 | 3; name: string; short: string; sub: string; tiny: string; off?: boolean; go?: boolean; hot?: boolean; part?: number | null; to: () => void }) => (
    <button
      type="button"
      className={['step', o.go && 'go', o.part != null && 'busy'].filter(Boolean).join(' ')}
      disabled={o.off}
      aria-current={place.step === o.n ? 'step' : undefined}
      onClick={o.to}
    >
      <b className={o.hot ? 'cut hot' : 'cut'}>
        <span className="large">
          {o.n}. {o.name}
        </span>
        <span className="small">
          {/* The square needs the room of the number. */}
          {!o.hot && `${o.n}. `}
          {o.short}
        </span>
      </b>
      <span className="cut">
        <span className="large">{o.sub}</span>
        <span className="small">{o.tiny}</span>
      </span>
      {o.part != null && <i aria-hidden="true" style={{ width: `${o.part * 100}%` }} />}
    </button>
  );

  return (
    <header className="head">
      <button type="button" className="word" onClick={() => place.step !== 1 && back({ step: 1 })}>
        xfeatures-disk-recovery
      </button>
      {met ? (
        <nav className="steps" aria-label={h.steps}>
          {step({ n: 1, name: h.disk, short: h.disk1, sub: name ?? h.noDisk, tiny: name ?? h.noDisk1, to: () => place.step !== 1 && back({ step: 1 }) })}
          {step({ n: 2, name: h.files, short: h.files1, sub: said, tiny: !scan ? h.noFiles1 : busy ? percent : f.num(scan.found), off: !scan, part: busy ? scan.progress : null, to: toFiles })}
          {step({
            n: 3,
            name: n && !writing ? h.saveN(n) : h.save,
            short: n && !writing ? h.saveN1(n) : h.save,
            sub: written ?? (n ? f.bytes(scan!.markedBytes) : saved ? h.saved(saved) : h.nothing),
            tiny: writing ? w.of(f.num(writing.filesDone), f.num(writing.files)) : n ? f.bytes(scan!.markedBytes) : saved ? h.done : h.nothing1,
            off: !scan || (!n && !job),
            go: n > 0 && !writing && place.step !== 3,
            hot: n > 0 && !writing,
            part: writing ? writing.done / Math.max(1, writing.total) : null,
            to: () => scan && place.step !== 3 && go({ step: 3, scan: scan.id }),
          })}
        </nav>
      ) : (
        <span />
      )}
      <button type="button" className="help" onClick={() => openSheet({ kind: 'help' })}>
        {h.help}
        <span className="large">{h.help2}</span>
      </button>
    </header>
  );
}
