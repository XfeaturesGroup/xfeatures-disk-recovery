/* Files and folders of this computer. */
import { useEffect, useState } from 'react';
import { asTrouble, get, isAbort, q, type Trouble } from '../core/api';
import { useDevices } from '../core/devices';
import { isNameless, volumeName } from '../core/disks';
import { closeSheet, openSheet } from '../core/store';
import type { Browse as Listed } from '../core/types';
import { openSession, startScan } from '../core/work';
import { Failed, Field, useAct } from '../parts/small';
import { useWords } from '../words';

/** A walk through folders. With `files` it looks for images, otherwise for a folder. */
export function Browse({ start, files, take }: { start: string; files: boolean; take: (path: string, exists: boolean) => void }) {
  const w = useWords();
  const o = w.open;
  const [path, setPath] = useState(start);
  const [data, setData] = useState<Listed | null>(null);
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  useEffect(() => {
    const ctl = new AbortController();
    const t = setTimeout(
      () =>
        get<Listed>(`/browse?files=${files}&path=${q(path)}`, ctl.signal).then(
          (d) => {
            setData(d);
            setTrouble(null);
          },
          (e) => !isAbort(e) && setTrouble(asTrouble(e)),
        ),
      path === start ? 0 : 200,
    );
    return () => {
      ctl.abort();
      clearTimeout(t);
    };
  }, [path, files, start]);
  const isRoot = !data?.path;
  const line = (key: string, name: string, about: string, go: () => void) => (
    <button key={key} type="button" className="pick-file" onClick={go}>
      <b className="cut" style={{ display: 'block' }}>
        {name}
      </b>
      {about && <span className="dim cut">{about}</span>}
    </button>
  );
  const isFile = files && /\.[^\\/.]+$/.test(path) && !!data && !data.exists;
  return (
    <>
      <Field label={o.path}>
        <input type="text" value={path} spellCheck={false} onChange={(e) => setPath(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && isFile && take(path, true)} />
      </Field>
      <Failed of={trouble} />
      {isFile && (
        <button type="button" className="pill go wide" onClick={() => take(path, true)}>
          {o.anyFile}
        </button>
      )}
      {!files && !isRoot && (
        <button type="button" className="pill go wide" onClick={() => take(path, data.exists)}>
          {o.here}
        </button>
      )}
      {data && !isRoot && !data.exists && !isFile && files && <p>{o.noFolder}</p>}
      <div style={{ marginTop: 20 }}>
        {data && isRoot && data.roots.map((r) => line(r.path, r.path, r.name === '~' ? '' : r.name, () => setPath(r.path)))}
        {data && !isRoot && line('up', o.up, data.parent ?? o.places, () => setPath(data.parent ?? ''))}
        {data?.files.map((x) => line(x.path, x.name, w.f.bytes(x.size), () => take(x.path, true)))}
        {data?.dirs.map((d) => line(d.path, d.name, '', () => setPath(d.path)))}
        {data?.exists && !data.files.length && !data.dirs.length && <p>{files ? o.empty : o.emptyFolder}</p>}
      </div>
    </>
  );
}

/** Opens an image or a saved search. For a `session` whose disk is not where it was, asks for the disk. */
export function OpenFile({ session }: { session?: string }) {
  const w = useWords();
  const o = w.open;
  const { list } = useDevices();
  const { busy, trouble, act } = useAct();
  const open = (path: string, device?: string) =>
    act(async () => {
      try {
        await (/\.xfdr$/i.test(path) ? openSession(path, device) : startScan(path, 'quick', {}));
      } catch (e) {
        if (device !== undefined || asTrouble(e).code !== 'elsewhere') throw e;
        return openSheet({ kind: 'open', session: path });
      }
      closeSheet();
    });
  if (session === undefined) {
    return (
      <>
        <Failed of={trouble} />
        <Browse start="" files take={(p) => void open(p)} />
      </>
    );
  }
  return (
    <>
      <p>{o.deviceText}</p>
      <Failed of={trouble} />
      <h3>{o.disks}</h3>
      {list
        ?.filter((d) => d.kind !== 'shadowCopy' && d.size > 0)
        .map((d) => (
          <button key={d.path} type="button" className="pick-file" disabled={busy} onClick={() => void open(session, d.path)}>
            <b className="cut" style={{ display: 'block' }}>
              {d.kind === 'disk' ? d.name : isNameless(d) ? w.volumes.partition : volumeName(d)}
            </b>
            <span className="dim">{[d.fs && (w.fs[d.fs] ?? d.fs), w.f.bytes(d.size)].filter(Boolean).join(', ')}</span>
          </button>
        ))}
      <h3>{o.images}</h3>
      <Browse start={session.replace(/[^\\/]+$/, '')} files take={(p) => void (/\.xfdr$/i.test(p) ? open(p) : open(session, p))} />
    </>
  );
}
