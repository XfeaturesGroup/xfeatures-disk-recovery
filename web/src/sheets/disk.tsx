/* Everything about a disk: health, partitions, raw bytes. */
import { useEffect, useRef, useState } from 'react';
import { asTrouble, get, isAbort, post, q, type Trouble } from '../core/api';
import { useDevices } from '../core/devices';
import type { Bytes, Device, FsInfo, Health, Inspection } from '../core/types';
import { dump } from '../parts/hex';
import { Failed, Field, Pairs } from '../parts/small';
import { useWords, type Words } from '../words';

export function DiskInfo({ source }: { source: string }) {
  const { list } = useDevices();
  const device = list?.find((d) => d.path === source);
  // Health belongs to the disk a volume is on.
  const disk = device && (device.kind === 'disk' ? device : (list?.find((d) => d.path === device.parent || d.path.toLowerCase() === device.extents[0]?.disk.toLowerCase()) ?? device));
  return (
    <>
      {disk && <HealthPart d={disk} />}
      <Parts source={source} />
      <Raw source={source} />
    </>
  );
}

function HealthPart({ d }: { d: Device }) {
  const w = useWords();
  const i = w.info;
  const h: Health | null = d.health;
  const [all, setAll] = useState(false);
  const { f } = w;
  const n = (v: number | null, name: string) => v !== null && ([name, v ? f.num(v) : i.none] as const);
  return (
    <>
      <h3>{i.health}</h3>
      {!h && <p>{i.noHealth}</p>}
      <Pairs
        of={[
          h && [i.state, i.verdict[h.verdict]],
          h?.temperature != null && [i.temperature, `${h.temperature} °C`],
          h?.powerOnHours != null && [i.hours, i.hoursN(h.powerOnHours)],
          h?.powerCycles != null && [i.cycles, i.times(h.powerCycles)],
          h?.wear != null && [i.wear, f.percent(h.wear)],
          h?.spare != null && [i.spare, f.percent(h.spare)],
          h && n(h.reallocated, i.reallocated),
          h && n(h.pending, i.pending),
          h && n(h.mediaErrors, i.errors),
          h && n(h.unsafeShutdowns, i.shutdowns),
          h?.bytesWritten != null && [i.written, f.bytes(h.bytesWritten)],
          h?.bytesRead != null && [i.readAll, f.bytes(h.bytesRead)],
          d.trim !== null && [i.trim, d.trim ? i.trimOn : i.trimOff],
          !!d.model && [i.model, d.model],
          !!d.serial && [i.serial, d.serial],
          !!d.firmware && [i.firmware, d.firmware],
          !!d.bus && [i.bus, d.bus],
          [i.size, i.bytes(f.num(d.size))],
          [i.sector, i.sectorIn(d.sectorSize, d.physicalSectorSize || d.sectorSize)],
        ]}
      />
      {!!h?.attributes.length && !all && (
        <button type="button" className="link" onClick={() => setAll(true)}>
          {i.attributes}
        </button>
      )}
      {all && <Pairs of={h!.attributes.map((a) => [`${a.id}. ${a.name.replaceAll('_', ' ')}`, a.alarming ? <b>{f.num(a.raw)}</b> : f.num(a.raw)])} />}
    </>
  );
}

/** A fact of a file system. The engine gives numbers and dates as text. */
function fact(w: Words, k: string, v: string) {
  if (k.endsWith('Size')) return w.f.bytes(Number(v));
  if (v === 'true' || v === 'false') return v === 'true' ? w.info.yes : w.info.no;
  if (/^(createdAt|lastMount|lastWrite|journalSince)$/.test(k)) return w.f.when(Number(v));
  return /^\d{4,}$/.test(v) ? w.f.num(Number(v)) : v;
}

function Parts({ source }: { source: string }) {
  const w = useWords();
  const i = w.info;
  const { f } = w;
  const [data, setData] = useState<Inspection | null>(null);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  useEffect(() => {
    get<Inspection>(`/inspect?source=${q(source)}`).then(setData, (e) => setTrouble(asTrouble(e)));
  }, [source]);
  const facts = (x: FsInfo) =>
    [
      !!x.label && ([i.label, x.label] as const),
      !!x.id && ([i.id, x.id] as const),
      !!x.version && ([i.version, x.version] as const),
      x.blockSize > 0 && ([i.block, f.bytes(x.blockSize)] as const),
      x.free !== null && ([i.free, f.bytes(x.free)] as const),
      ...x.details.map(([k, v]) => [i.facts[k] ?? k, fact(w, k, v)] as const),
    ] as const;
  const list = data && [...data.parts.map((p) => ({ ...p, isGap: false })), ...data.gaps.map(([start, len]) => ({ start, len, partition: null, fs: null, isGap: true }))].sort((a, b) => a.start - b.start);
  return (
    <>
      <h3>{i.parts}</h3>
      <Failed of={trouble} />
      {data && (
        <p>
          {i.table[data.table.kind]}
          {data.table.fromBackup ? `. ${i.tableBackup}` : data.table.damaged ? `. ${i.tableDamaged}` : ''}
        </p>
      )}
      {list?.map((p) => (
        <Pairs
          key={p.start}
          of={[
            [
              <b key="n">{p.isGap ? i.gap : p.partition ? `${p.partition.number}. ${p.partition.name || p.fs?.label || p.partition.typeName}` : (p.fs?.label ?? w.volumes.whole)}</b>,
              <span key="v">
                {[!p.isGap && (p.fs ? (w.fs[p.fs.kind] ?? p.fs.kind) : i.noFs), f.bytes(p.len), i.starts(f.bytes(p.start))].filter(Boolean).join(', ')}
              </span>,
            ],
            ...(p.fs ? facts(p.fs) : []),
          ]}
        />
      ))}
    </>
  );
}

/** `1048576`, `0x100000` or `2048s` for sectors. */
function parse(text: string, sector: number): number | null {
  const t = text.trim().toLowerCase();
  const n = /^0x[0-9a-f]+$/.test(t) ? parseInt(t, 16) : /^\d+s$/.test(t) ? parseInt(t) * sector : /^\d+$/.test(t) ? Number(t) : NaN;
  return Number.isSafeInteger(n) ? n : null;
}

const PAGE = 512;

function Raw({ source }: { source: string }) {
  const w = useWords();
  const i = w.info;
  const [text, setText] = useState('0');
  const [page, setPage] = useState<Bytes | null>(null);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  const [needle, setNeedle] = useState('');
  const [found, setFound] = useState('');
  const search = useRef<AbortController | null>(null);
  const at = parse(text, page?.sector ?? 512);
  const isOut = at === null || (page !== null && at >= page.size);
  useEffect(() => {
    if (at === null) return;
    const ctl = new AbortController();
    const t = setTimeout(() => {
      get<Bytes>(`/hex?source=${q(source)}&offset=${at}&length=${PAGE}`, ctl.signal).then(
        (b) => {
          setPage(b);
          setTrouble(null);
        },
        (e) => !isAbort(e) && setTrouble(asTrouble(e)),
      );
    }, 150);
    return () => {
      ctl.abort();
      clearTimeout(t);
    };
  }, [source, at]);
  useEffect(() => () => search.current?.abort(), []);

  // The program looks for a few seconds at a time, so it can be stopped.
  const seek = async () => {
    if (search.current) return search.current.abort();
    const ctl = (search.current = new AbortController());
    const hex = /^0x/i.test(needle.trim()) ? needle.trim().slice(2) : undefined;
    let from = (at ?? 0) + 1;
    try {
      for (;;) {
        const r = await post<{ found: number | null; at: number; end: boolean }>('/hex/find', { source, offset: from, hex, text: hex ? undefined : needle }, ctl.signal);
        if (r.found !== null) {
          setText(String(r.found));
          setFound('');
          break;
        }
        if (r.end) {
          setFound(i.seekNone);
          break;
        }
        from = r.at;
        setFound(i.seeking(w.f.percent((from / Math.max(1, page?.size ?? 1)) * 100)));
      }
    } catch (e) {
      setFound('');
      if (!isAbort(e)) setTrouble(asTrouble(e));
    }
    search.current = null;
  };
  const move = (by: number) => setText(String(Math.max(0, Math.min((page?.size ?? 0) - 1, (at ?? 0) + by))));
  return (
    <>
      <h3>{i.raw}</h3>
      <Field label={i.addr}>
        <input type="text" value={text} spellCheck={false} onChange={(e) => setText(e.target.value)} />
      </Field>
      <Failed of={trouble} />
      {isOut ? <p>{i.badAddr}</p> : page && <div className="hex">{dump(page.hex, page.offset, 8)}</div>}
      {!!page?.unreadable && <p className="trouble">{i.unreadable}</p>}
      <div className="two">
        <button type="button" className="pill" disabled={!at} onClick={() => move(-PAGE)}>
          {i.earlier}
        </button>
        <button type="button" className="pill" disabled={!page || (at ?? 0) + PAGE >= page.size} onClick={() => move(PAGE)}>
          {i.later}
        </button>
      </div>
      <Field label={i.seek}>
        <input type="text" value={needle} spellCheck={false} onChange={(e) => setNeedle(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && needle && void seek()} />
      </Field>
      <button type="button" className="pill" disabled={!needle} onClick={() => void seek()}>
        {found && search.current ? w.stop : i.seekGo}
      </button>
      <p aria-live="polite">{found}</p>
    </>
  );
}
