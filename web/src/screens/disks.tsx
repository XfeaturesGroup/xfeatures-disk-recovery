/* Step 1: which disk did the files disappear from? */
import { useState } from 'react';
import { asTrouble, failure, post } from '../core/api';
import { useDevices } from '../core/devices';
import { at, chances, diskName, disksOf, expected, isLocked, sourceName, traits, volumeName, type Disk } from '../core/disks';
import { forget, usePast } from '../core/past';
import { imageJobOf, openSheet, pulse, useStore } from '../core/store';
import type { Boot, Device, ImageJob, Mode, ScanBrief } from '../core/types';
import { openScan, openSession, startScan, type Options } from '../core/work';
import { Check, Failed, Field, Meter, Pick, useAct } from '../parts/small';
import { Parts } from '../parts/strip';
import { useWords, type Words } from '../words';
import { askRights } from './start';

/** A line with a name, a few words about it and what can be done. */
function Act({ name, sub, text, children }: { name: string; sub?: string; text?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="act tri">
      <div>
        <b>{name}</b>
        {sub && <p className="dim">{sub}</p>}
      </div>
      <p>{text}</p>
      <div>{children}</div>
    </div>
  );
}

const about = (v: Device, w: Words) => {
  const fs = v.fs && (w.fs[v.fs] ?? v.fs);
  const used = v.free !== null && v.size > 0 && w.disks.used(w.f.bytes(v.size - v.free), w.f.bytes(v.size));
  return [fs || w.disks.noFs, used || w.f.bytes(v.size)].join(', ');
};

/** The last search of this very disk or volume. */
const searchOf = (scans: ScanBrief[], v: Device) => scans.findLast((s) => s.isDevice && [s.label, s.source].some((x) => x.toLowerCase() === v.path.toLowerCase()));

export function Disks({ boot }: { boot: Boot }) {
  const w = useWords();
  const d = w.disks;
  const { list } = useDevices(true);
  const scans = useStore((s) => s.scans);
  const rights = useAct();
  const disks = list && disksOf(list);
  const lines = disks?.flatMap((x) => (x.volumes.length ? x.volumes : [x.device])) ?? [];
  const shown = new Set(disks?.flatMap((x) => [x.device, ...x.volumes]).map((v) => searchOf(scans, v)?.id));
  return (
    <main className="scroll" tabIndex={-1}>
      <div className="cap">
        <h1 className="big">{d.title}</h1>
      </div>
      <p className="hint">{d.hint}</p>
      {!boot.elevated && lines.some((v) => !v.open) && (
        <div className="warn tri">
          <b>{w.hello.byHand}</b>
          <div>
            <p>{d.noRights(lines.filter((v) => v.open).map((v) => at(v)))}</p>
            {!boot.canElevate && <p className="dim any">{boot.command ?? w.hello.byHandWindows}</p>}
            <Failed of={rights.trouble} />
          </div>
          <div>
            {boot.canElevate && (
              <button type="button" className="pill go" disabled={rights.busy} onClick={() => rights.act(askRights)}>
                {d.giveRights}
              </button>
            )}
          </div>
        </div>
      )}
      {!disks && <p className="none dim">{d.looking}</p>}
      {disks?.length === 0 && <p className="none">{d.none}</p>}
      {disks?.map((x) => (
        <DiskLine key={x.key} disk={x} boot={boot} />
      ))}
      <PastSearches scans={scans.filter((s) => !shown.has(s.id))} />
    </main>
  );
}

function DiskLine({ disk, boot }: { disk: Disk; boot: Boot }) {
  const w = useWords();
  const d = w.disks;
  const { device, volumes, parts } = disk;
  const scans = useStore((s) => s.scans);
  const jobs = useStore((s) => s.jobs);
  const [open, setOpen] = useState(false);
  const [target, setTarget] = useState(device.path);
  const [opts, setOpts] = useState<Options>({ check: true });
  const { busy, trouble, act } = useAct();
  const name = diskName(device, w);
  const lasts = (v: Device, mode: Mode | 'image') => w.f.lasts(expected(device, v, mode));

  const search = (v: Device, mode: Mode, old?: ScanBrief) =>
    act(async () => {
      // Without the rights the only way on is to ask for them.
      if (!v.open && boot.canElevate) return askRights();
      await startScan(v.path, mode, opts, old);
    });

  /** The main button: to what is found already, or a search. */
  const main = (v: Device, named: boolean) => {
    const s = searchOf(scans, v);
    if (s) {
      return (
        <button type="button" className="pill go" onClick={() => openScan(s.id)}>
          {s.status === 'running' ? d.toSearch(w.f.percent(s.progress * 100)) : d.toFound}
        </button>
      );
    }
    if (v.kind !== 'disk' && isLocked(v)) return null;
    const mode = v.kind === 'disk' && !volumes.length ? 'deep' : 'quick';
    return (
      <button type="button" className="pill go" disabled={busy} onClick={() => search(v, mode)}>
        {named ? d.searchIn(at(v), lasts(v, mode)) : d.search(lasts(v, mode))}
      </button>
    );
  };

  const targets = [device, ...volumes.filter((v) => v !== device)];
  const chosen = targets.find((v) => v.path === target) ?? device;
  const done = searchOf(scans, chosen);
  const isBad = device.health?.verdict === 'bad';
  const image = targets.map((v) => imageJobOf(jobs, v.path)).find(Boolean) as ImageJob | undefined;
  const makeImage = () => openSheet({ kind: 'image', source: chosen.path, name: chosen === device ? name : volumeName(chosen), size: chosen.size, seconds: expected(device, chosen, 'image') });
  const more = (
    <button type="button" className="link" aria-expanded={open} onClick={() => setOpen(!open)}>
      {open ? d.less : d.more}
    </button>
  );
  const pieces = (parts.length ? parts : [device]).map((v) => ({ start: v.extents[0]?.offset ?? 0, len: v.size, used: v.free !== null && v.size > 0 ? 1 - v.free / v.size : null }));
  const lines = volumes.length ? volumes : [device];

  return (
    <section className="disk" aria-label={name}>
      <div className="tri">
        <div>
          <h2>{name}</h2>
          <p className="dim">{traits(device, w)}</p>
        </div>
        <Parts of={pieces} label={lines.map((v) => `${volumeName(v)}: ${about(v, w)}`).join('; ')} />
        <div>
          {isBad ? (
            <button type="button" className="pill go" onClick={makeImage}>
              {d.imageGo}
            </button>
          ) : (
            lines.length === 1 && main(lines[0]!, false)
          )}
          {(isBad || lines.length === 1) && more}
        </div>
      </div>
      {lines.map((v) => (
        <div key={v.path} className="tri vol">
          <span className="large" />
          <p>
            <b>{v !== device || device.kind !== 'disk' ? volumeName(v) : w.f.bytes(v.size)}</b>
            {v.label && ','} {about(v, w)}
            {w.f.stop}
            {lines.length === 1 && chances(disk, w, boot.os)}
          </p>
          <div>{lines.length > 1 && main(v, true)}</div>
        </div>
      ))}
      {lines.length > 1 && (
        <div className="tri vol">
          <span className="large" />
          <p>{chances(disk, w, boot.os)}</p>
          <div>{!isBad && more}</div>
        </div>
      )}
      {trouble && (
        <div className="tri vol">
          <span className="large" />
          <Failed of={trouble} />
          <span />
        </div>
      )}
      {image && <ImageLine job={image} />}
      {open && (
        <div className="acts">
          {targets.length > 2 && (
            <div className="act tri">
              <b>{d.where}</b>
              <Pick label={d.where} is={target} set={setTarget} of={targets.map((v) => [v.path, v === device ? d.whole : volumeName(v)])} />
              <span />
            </div>
          )}
          {(done || isBad) && (
            <Act name={d.quick} sub={lasts(chosen, 'quick')} text={done ? d.againText : d.quickText}>
              <button type="button" className="pill" disabled={busy} onClick={() => search(chosen, 'quick', done)}>
                {done ? d.again : d.go}
              </button>
            </Act>
          )}
          <Act name={d.deep} sub={lasts(chosen, 'deep')} text={d.deepText}>
            <button type="button" className="pill" disabled={busy} onClick={() => search(chosen, 'deep', done)}>
              {d.deepGo}
            </button>
          </Act>
          <Act name={d.carve} sub={lasts(chosen, 'carve')} text={d.carveText}>
            <button type="button" className="pill" disabled={busy} onClick={() => search(chosen, 'carve', done)}>
              {d.go}
            </button>
          </Act>
          <Act name={d.image} sub={d.imageSub} text={d.imageText}>
            <button type="button" className="pill" onClick={makeImage}>
              {d.imageGo}
            </button>
          </Act>
          <Act name={d.info} sub={d.infoSub} text={facts(device, w)}>
            <button type="button" className="pill" onClick={() => openSheet({ kind: 'disk', source: chosen.path, name: chosen === device ? name : volumeName(chosen), size: chosen.size, seconds: 0 })}>
              {d.open}
            </button>
          </Act>
          <div className="act tri">
            <div>
              <b>{d.options}</b>
              <p className="dim">{d.optionsSub}</p>
            </div>
            <div>
              <div className="opts">
                {(['check', 'existing', 'traces', 'usedSpace'] as const).map((k) => (
                  <Check key={k} on={!!opts[k]} set={(on) => setOpts({ ...opts, [k]: on })}>
                    {d.opts[k]![0]}, <span className="dim">{d.opts[k]![1]}</span>
                  </Check>
                ))}
              </div>
              <Field label={d.types}>
                <input type="text" placeholder={d.typesHint(boot.formats)} spellCheck={false} onChange={(e) => setOpts({ ...opts, types: e.target.value.split(/[\s,;.*]+/).filter(Boolean) })} />
              </Field>
            </div>
            <span />
          </div>
        </div>
      )}
    </section>
  );
}

function facts(d: Device, w: Words) {
  const h = d.health;
  if (!h) return d.kind === 'disk' ? w.info.noHealth : '';
  // A German noun stays large in the middle of a sentence.
  const low = (s: string) => (w.lang === 'de' ? s : s.toLocaleLowerCase(w.lang));
  return [
    h.temperature !== null && `${h.temperature} °C`,
    h.wear !== null && `${low(w.info.wear)} ${w.f.percent(h.wear)}`,
    h.powerOnHours !== null && `${low(w.info.hours)} ${w.info.hoursN(h.powerOnHours)}`,
    h.reallocated !== null && h.reallocated > 0 && `${low(w.info.reallocated)}: ${w.f.num(h.reallocated)}`,
  ]
    .filter(Boolean)
    .join(', ');
}

function ImageLine({ job }: { job: ImageJob }) {
  const w = useWords();
  const d = w.disks;
  const { busy, trouble, act } = useAct();
  const part = job.copied / Math.max(1, job.total);
  if (job.running) {
    return (
      <div className="tri note" aria-live="polite">
        <div>
          <b>{d.imaging(w.f.percent(part * 100), job.left !== null ? w.f.lasts(job.left) : null)}</b>
          <p className="dim">{w.image.passes[job.pass]}</p>
        </div>
        <Meter part={part} label={d.image} className="thin" />
        <div>
          <button type="button" className="link" onClick={() => void post(`/jobs/${job.id}/${job.paused ? 'resume' : 'pause'}`).then(pulse)}>
            {job.paused ? w.found.resume : w.found.pause}
          </button>
          <button type="button" className="link" onClick={() => void post(`/jobs/${job.id}/cancel`).then(pulse)}>
            {w.stop}
          </button>
        </div>
      </div>
    );
  }
  if (job.error || job.unfinished > 0 || job.copied + job.bad < job.total) {
    const resume = () => act(() => post('/images', { source: job.source, path: job.path, options: { resume: true } }).then(pulse));
    return (
      <div className="tri note">
        <b>{d.imageStopped}</b>
        <div>
          <p>{d.imageStoppedText}</p>
          <Failed of={trouble ?? (job.error && job.error.error !== 'cancelled' ? failure(job.error) : null)} />
        </div>
        <div>
          <button type="button" className="pill" disabled={busy} onClick={resume}>
            {d.imageResume}
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="tri note">
      <div>
        <b>{d.imaged}</b>
        <p className="dim any">{job.path}</p>
      </div>
      <div>
        <p>
          {job.bad > 0 && d.imagedBad(w.f.bytes(job.bad))} {d.imagedText}
        </p>
        <Failed of={trouble} />
      </div>
      <div>
        <button type="button" className="pill" disabled={busy} onClick={() => act(() => startScan(job.path, 'quick', {}))}>
          {d.inImage}
        </button>
      </div>
    </div>
  );
}

/** The disk of a saved search may be somewhere else by now. */
const reopen = (path: string) =>
  openSession(path).catch((e) => {
    if (asTrouble(e).code !== 'elsewhere') throw e;
    openSheet({ kind: 'open', session: path });
  });

function PastSearches({ scans }: { scans: ScanBrief[] }) {
  const w = useWords();
  const d = w.disks;
  const { list: devices } = useDevices();
  const past = usePast((p) => p.list);
  const { busy, trouble, act } = useAct();
  const live = new Set(scans.map((s) => s.savedAs));
  return (
    <section>
      <h2 className="part">{d.past}</h2>
      <div className="tail" style={{ paddingTop: 0 }}>
        {scans.map((s) => (
          <Act key={s.id} name={sourceName(s, devices)} sub={w.f.when(s.startedAt)} text={d.foundIn(s.mode, s.found)}>
            <button type="button" className="pill" onClick={() => openScan(s.id)}>
              {s.status === 'running' ? d.toSearch(w.f.percent(s.progress * 100)) : d.open}
            </button>
            <button type="button" className="link" onClick={() => void post(`/scans/${s.id}/close`).then(pulse)}>
              {d.closeScan}
            </button>
          </Act>
        ))}
        {past
          .filter((p) => !live.has(p.path))
          .map((p) => (
            <Act key={p.path} name={p.name} sub={w.f.when(p.at)} text={<span className="any">{`${d.savedSearch}, ${w.files(p.found)}${w.f.stop}${p.path}`}</span>}>
              <button type="button" className="pill" disabled={busy} onClick={() => act(() => reopen(p.path))}>
                {d.open}
              </button>
              <button type="button" className="link" onClick={() => forget(p.path)}>
                {d.forget}
              </button>
            </Act>
          ))}
        {trouble && (
          <div className="act tri">
            <span />
            <Failed of={trouble} />
            <span />
          </div>
        )}
        <Act name={d.file} sub={d.fileSub} text={d.fileText}>
          <button type="button" className="pill" onClick={() => openSheet({ kind: 'open' })}>
            {d.fileGo}
          </button>
        </Act>
      </div>
    </section>
  );
}
