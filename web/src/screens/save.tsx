/* Step 3: where to write what is marked. */
import { useEffect, useMemo, useRef, useState } from 'react';
import { asTrouble, failure, get, post, q, type Trouble } from '../core/api';
import { inside, useListing, type Listing } from '../core/listing';
import { called } from '../core/names';
import { back, go, PLAIN } from '../core/route';
import { openSheet, pulse, saveJobOf, useScan, useStore } from '../core/store';
import type { Boot, Group, Query, SaveJob, Saved, ScanBrief, Spot, Verdict } from '../core/types';
import { windowOf } from '../core/window';
import { filesPlace } from '../parts/head';
import { Face } from '../parts/faces';
import { useKeys } from '../parts/keys';
import { usePhone } from '../parts/phone';
import { Check, Copy, explain, Failed, Field, Meter, Pick, Tick, useAct } from '../parts/small';
import { useWords, type Words } from '../words';

/** The writing started on this very screen: its end is shown even if something is still marked. */
let started: number | null = null;

export function Save({ id }: { id: number }) {
  const scan = useScan(id);
  useEffect(() => {
    if (!scan) go({ step: 1 }, 'replace');
  }, [scan]);
  return scan ? <Inside scan={scan} /> : <main />;
}

function Inside({ scan }: { scan: ScanBrief }) {
  const w = useWords();
  const boot = useStore((s) => s.boot)!;
  const job = useStore((s) => saveJobOf(s.jobs, scan.id)) as SaveJob | undefined;
  const [, again] = useState(0);
  const done = !!job && !job.running && (job.id === started || !scan.marked);
  const asks = !job?.running && !done;

  // What is marked now is the contents of the rescue: a group whose mark is
  // taken off here stays in sight.
  const [filled, setFilled] = useState(!asks);
  useEffect(() => {
    if (asks && !filled) void post(`/scans/${scan.id}/basket`).finally(() => setFilled(true));
  }, [asks]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(
    () => () => {
      const j = saveJobOf(useStore.getState().jobs, scan.id);
      if (j && !j.running) started = null;
    },
    [scan.id],
  );

  const toFiles = () => back(filesPlace(scan.id));
  useKeys((k) => {
    if (k !== 'Escape') return;
    toFiles();
    return true;
  });

  if (asks && !scan.marked && filled && !job) {
    return (
      <main tabIndex={-1}>
        <div className="none">
          <h1 className="big">{w.save.none}</h1>
          <p>{w.save.noneText}</p>
          <button type="button" className="pill" onClick={toFiles}>
            {w.save.toFiles}
          </button>
        </div>
      </main>
    );
  }
  return (
    <main tabIndex={-1}>
      <div className="save fill">
        {filled && <Basket scan={scan} asks={asks} done={done ? job! : null} w={w} drop={toFiles} />}
        <section className="scroll">
          {job?.running ? (
            <Writing job={job} scan={scan} w={w} />
          ) : done ? (
            <Done job={job!} boot={boot} w={w} toFiles={toFiles} rest={scan.marked > 0 ? () => ((started = null), again((n) => n + 1)) : null} />
          ) : (
            <Where scan={scan} boot={boot} w={w} />
          )}
        </section>
      </div>
    </main>
  );
}

// ---- what ------------------------------------------------------------------

/** Kept for naming the folder. */
let ownGroups: Group[] = [];

function Basket({ scan, asks, done, w, drop }: { scan: ScanBrief; asks: boolean; done: SaveJob | null; w: Words; drop: () => void }) {
  const [by, setBy] = useState<Query['by']>('time');
  const query = useMemo<Query>(() => ({ ...PLAIN, by, set: 'basket' }), [by]);
  const list = useListing(scan.id, query, scan);
  const { view } = list;
  useEffect(() => {
    if (view && !view.timed && view.count) setBy('folder');
  }, [view]);
  const phone = usePhone();
  const tall = phone ? 80 : 86;
  const box = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState({ top: 0, h: 800 });
  const n = view?.groupsTotal ?? 0;
  const { tall: height, from, to, shift } = windowOf(seen.top, n * tall, seen.h);
  const [a, b] = phone ? [0, Math.min(n, 300)] : [Math.max(0, Math.floor(from / tall)), Math.min(n, Math.ceil(to / tall))];
  useEffect(() => {
    if (b > a) list.needGroups(a, b);
    ownGroups = n <= 100 ? Array.from({ length: n }, (_, i) => list.group(i)).filter((g): g is Group => !!g && g.marked > 0) : [];
  });
  const look = () => setSeen({ top: box.current!.scrollTop, h: box.current!.clientHeight });
  return (
    <section>
      <div className="cap">
        <h1 className="big">{done ? w.save.done(done.saved) : w.save.marked(scan.marked, w.f.bytes(scan.markedBytes))}</h1>
        {asks && scan.marked > 0 && (
          <button
            type="button"
            className="link right"
            onClick={() => {
              void list.mark(false, { query }).then(pulse);
              drop();
            }}
          >
            {w.save.dropAll}
          </button>
        )}
      </div>
      <div ref={box} className="scroll fill" onScroll={look}>
        <div className="canvas" style={{ height }}>
          {Array.from({ length: b - a }, (_, i) => a + i).map((i) => {
            const g = list.group(i);
            return g && <Item key={i} g={g} top={i * tall + shift} list={list} scan={scan} asks={asks} w={w} />;
          })}
        </div>
      </div>
    </section>
  );
}

function Item({ g, top, list, scan, asks, w }: { g: Group; top: number; list: Listing; scan: ScanBrief; asks: boolean; w: Words }) {
  const n = called(w, g, scan.volumes);
  const f = w.found;
  const isOff = asks && !g.marked;
  return (
    <label className={isOff ? 'item off' : 'item'} style={{ top }}>
      <Tick of={g.count} marked={asks ? g.marked : g.marked || g.rescued} disabled={!asks} label={f.mark(n.name)} onChange={() => void list.mark(!g.marked, { query: inside(list.query, g) })} />
      <span className="two-faces" aria-hidden="true">
        {g.faces.slice(0, 2).map((x) => (
          <Face key={x.id} scan={scan.id} of={x} height={64} tiny />
        ))}
      </span>
      <span>
        <b className="cut" style={{ display: 'block' }}>
          {n.name}
        </b>
        <span className="dim cut">{[n.about, w.f.bytes(g.bytes)].filter(Boolean).join(', ')}</span>
      </span>
      <span className="flat end">
        {isOff ? w.save.skip : w.files(asks ? g.marked : g.count)}
        <br />
        <span className="dim">{!asks && g.rescued ? f.saved(g.rescued, g.count) : g.damaged ? f.broken(g.damaged, g.count) : f.intact(g.count)}</span>
      </span>
    </label>
  );
}

// ---- where ------------------------------------------------------------------

const clean = (name: string) =>
  name
    .replace(/[<>:"/\\|?*\u0000-\u001f]+/g, ' ')
    .trim()
    .replace(/[. ]+$/, '')
    .slice(0, 80);

function Where({ scan, boot, w }: { scan: ScanBrief; boot: Boot; w: Words }) {
  const s = w.save;
  const [spots, setSpots] = useState<Spot[] | null>(null);
  const [chosen, setChosen] = useState<string | null>(null);
  const [typed, setTyped] = useState<string | null>(null);
  const [verdict, setVerdict] = useState<{ path: string; is: Verdict } | null>(null);
  const [arrange, setArrange] = useState<'tree' | 'type' | 'flat'>('tree');
  const [report, setReport] = useState(true);
  const { busy, trouble, act } = useAct();

  // A stick plugged in now should appear at once.
  useEffect(() => {
    let timer = 0;
    let off = false;
    const look = () =>
      get<Spot[]>(`/places?scan=${scan.id}`)
        .then((v) => !off && setSpots(v))
        .catch(() => {})
        .finally(() => !off && (timer = window.setTimeout(look, 4000)));
    void look();
    return () => {
      off = true;
      clearTimeout(timer);
    };
  }, [scan.id]);

  const need = scan.markedBytes;
  const fits = (v: Verdict) => v.verdict === 'safe' && (v.free === null || v.free > need);
  const order = [...(spots ?? [])].sort((a, b) => Number(fits(b)) - Number(fits(a)) || Number(a.sameDisk) - Number(b.sameDisk));
  const spot = order.find((x) => x.mount === chosen && fits(x)) ?? order.find(fits);
  const join = (dir: string, ...names: string[]) => [dir.replace(/[\\/]+$/, ''), ...names].join(boot.separator);
  const name = () => {
    const g = ownGroups.length === 1 ? ownGroups[0]! : null;
    const only = g && called(w, g, scan.volumes);
    return clean(only && (g.dir || only.short !== only.name) ? only.short : w.f.date(Date.now()));
  };
  const path = typed ?? (spot ? join(spot.path, s.folderName, name()) : '');

  // A folder typed by hand is judged by itself.
  useEffect(() => {
    if (typed === null) return setVerdict(null);
    const t = setTimeout(() => void get<Verdict>(`/places?scan=${scan.id}&path=${q(typed)}`).then((is) => setVerdict({ path: typed, is }), () => {}), 250);
    return () => clearTimeout(t);
  }, [typed, scan.id]);
  const judged: Verdict | undefined = typed === null ? spot : verdict?.path === typed ? verdict.is : undefined;
  const word = (v: Verdict) => {
    const free = v.free === null ? '' : w.f.bytes(v.free);
    if (v.absolute === false) return s.full;
    if (v.verdict === 'sameSource') return s.same;
    if (v.verdict === 'unknown') return s.unknown;
    if (!fits(v)) return s.noRoom(free);
    return v.sameDisk ? s.sameDisk(free) : free && s.free(free);
  };
  const ready = !!judged && fits(judged) && judged.absolute !== false && scan.marked > 0;
  const save = () =>
    act(async () => {
      const { id } = await post<{ id: number }>(`/scans/${scan.id}/recover`, { dest: path, options: { arrange, report, exact: !judged?.exists, lang: w.lang } });
      started = id;
      await pulse();
    });

  return (
    <div className="writing">
      <h2 className="big">{s.where}</h2>
      {spots && !order.some(fits) && <p>{s.noPlace}</p>}
      <div role="radiogroup" aria-label={s.disk}>
        {order.map((x) => (
          <label key={x.mount} className={fits(x) ? 'dest' : 'dest no'}>
            <input
              type="radio"
              name="dest"
              checked={typed === null ? x === spot : typed.toLowerCase().startsWith(x.mount.toLowerCase()) && x.mount.length > 1}
              disabled={!fits(x)}
              onChange={() => {
                setChosen(x.mount);
                setTyped(null);
              }}
            />
            <span>
              <b>{[x.mount.replace(/^([A-Za-z]:)\\$/, '$1'), x.label].filter(Boolean).join(' ')}</b>
              <br />
              <span className="dim">{[word(x), fits(x) && x.disk].filter(Boolean).join(', ')}</span>
            </span>
          </label>
        ))}
      </div>
      <Field label={s.folder}>
        <input type="text" value={path} spellCheck={false} onChange={(e) => setTyped(e.target.value)} />
      </Field>
      <div className="verdict">
        <button type="button" className="link" onClick={() => openSheet({ kind: 'folder', start: typed ?? spot?.path ?? '', take: (p, exists) => setTyped(exists ? join(p, name()) : p) })}>
          {s.choose}
        </button>
        {typed !== null && judged && <span className={ready ? 'dim' : 'trouble'}>{word(judged)}</span>}
      </div>
      {ready && judged?.exists && <p className="dim">{s.inside}</p>}
      <div>
        <span className="dim">{s.arrange}</span>
        <Pick label={s.arrange} is={arrange} set={setArrange} of={(['tree', 'type', 'flat'] as const).map((k) => [k, s.arranges[k]])} />
        <Check on={report} set={setReport}>
          {s.report}
        </Check>
      </div>
      <Failed of={trouble} />
      <button type="button" className="pill go wide" disabled={!ready || busy} onClick={save}>
        {s.go(scan.marked)}
      </button>
      <p className="dim">{s.verify}</p>
    </div>
  );
}

// ---- writing and after it -------------------------------------------------------

function Writing({ job, scan, w }: { job: SaveJob; scan: ScanBrief; w: Words }) {
  const part = job.done / Math.max(1, job.total);
  return (
    <div className="writing" aria-live="polite">
      <h2 className="big">{w.save.writing}</h2>
      <Meter part={part} label={w.save.writing} className="mine" />
      <p>
        {w.of(w.f.num(job.filesDone), w.files(job.files))}
        {job.left !== null && `, ${w.save.left(w.f.lasts(job.left))}`}
      </p>
      <p className="dim any">{job.folder}</p>
      {scan.status === 'running' && <p className="dim">{w.save.waits}</p>}
      <button type="button" className="pill" onClick={() => void post(`/jobs/${job.id}/cancel`).then(pulse)}>
        {w.stop}
      </button>
    </div>
  );
}

function Done({ job, boot, w, toFiles, rest }: { job: SaveJob; boot: Boot; w: Words; toFiles: () => void; rest: (() => void) | null }) {
  const s = w.save;
  const [results, setResults] = useState<Saved[]>([]);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  useEffect(() => {
    get<SaveJob>(`/jobs/${job.id}`).then(
      (j) => setResults(j.results ?? []),
      (e) => setTrouble(asTrouble(e)),
    );
  }, [job.id]);
  const well = job.saved - job.partial;
  const bad = job.failed + job.damaged + job.blank + job.skipped;
  const isStopped = job.error?.error === 'cancelled';
  const nameOf = (r: Saved) => r.path.split('/').pop();
  const few = (list: Saved[], total: number, say: (r: Saved) => string) => (
    <>
      <dl className="beside">
        {list.slice(0, 8).map((r) => (
          <div key={r.id} style={{ display: 'contents' }}>
            <dt className="cut" title={r.path}>
              {nameOf(r)}
            </dt>
            <dd>{say(r)}</dd>
          </div>
        ))}
      </dl>
      {total > 8 && <p className="dim">{s.more(total - 8, job.report)}</p>}
    </>
  );
  return (
    <div className="writing">
      <h2 className="big">{!job.error ? s.ready : isStopped ? s.stopped : s.failed}</h2>
      {job.error && <p>{isStopped ? s.stoppedText : explain(w, failure(job.error))}</p>}
      <p className="any">{job.folder}</p>
      {boot.canShow ? (
        <button type="button" className="pill go wide" onClick={() => void post(`/jobs/${job.id}/open`).catch(() => {})}>
          {s.openFolder}
        </button>
      ) : (
        <Copy text={job.folder}>{s.copyPath}</Copy>
      )}
      {well > 0 && <p>{bad || job.partial || job.error ? s.someWell(well) : s.allWell}</p>}
      {job.partial > 0 && (
        <div>
          <p>{s.partial(job.partial)}</p>
          {few(
            results.filter((r) => r.outcome === 'saved' && r.quality !== 'excellent' && r.quality !== 'good'),
            job.partial,
            (r) => (r.intact < 100 ? w.f.percent(r.intact) : r.quality === 'fair' ? w.found.doubtful : w.found.damaged),
          )}
        </div>
      )}
      {bad > 0 && (
        <div>
          <p>{s.troubles(bad)}</p>
          {few(
            results.filter((r) => r.outcome !== 'saved'),
            bad,
            (r) => s.outcome[r.outcome],
          )}
        </div>
      )}
      <Failed of={trouble} />
      {job.report && !job.error && <p className="dim">{s.reportThere}</p>}
      <div className="two">
        {rest && (
          <button type="button" className="pill" onClick={rest}>
            {s.rest}
          </button>
        )}
        <button type="button" className="pill" onClick={toFiles}>
          {s.back}
        </button>
        <button type="button" className="pill" onClick={() => go({ step: 1 })}>
          {s.other}
        </button>
      </div>
    </div>
  );
}
