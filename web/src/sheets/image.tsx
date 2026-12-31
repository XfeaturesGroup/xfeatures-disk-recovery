/* A copy of a whole disk in a file. */
import { useEffect, useState } from 'react';
import { get, post, q } from '../core/api';
import { closeSheet, pulse, useStore, type Sheet } from '../core/store';
import type { Spot, Verdict } from '../core/types';
import { Check, Failed, Field, useAct } from '../parts/small';
import { useWords } from '../words';

export function MakeImage({ of }: { of: Extract<Sheet, { kind: 'image' | 'disk' }> }) {
  const w = useWords();
  const i = w.image;
  const s = w.save;
  const boot = useStore((x) => x.boot)!;
  const [path, setPath] = useState('');
  const [verdict, setVerdict] = useState<Verdict | null>(null);
  const [quick, setQuick] = useState(false);
  const [resume, setResume] = useState(false);
  const { busy, trouble, act } = useAct();
  const name = `${of.name.split(',')[0]!.replace(/[<>:"/\\|?*]+/g, ' ').trim() || i.fileName}.img`;
  useEffect(() => {
    void get<Spot[]>(`/places?source=${q(of.source)}`).then((v) => {
      const best = v.filter((x) => x.verdict === 'safe').sort((a, b) => (b.free ?? 0) - (a.free ?? 0))[0];
      if (best) setPath((p) => p || [best.path.replace(/[\\/]+$/, ''), name].join(boot.separator));
    }, () => {});
  }, [of.source]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!path) return;
    const dir = path.slice(0, Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/')) + 1);
    const t = setTimeout(() => void get<Verdict>(`/places?source=${q(of.source)}&path=${q(dir)}`).then(setVerdict, () => setVerdict(null)), 250);
    return () => clearTimeout(t);
  }, [of.source, path]);
  const isSafe = verdict?.verdict === 'safe' && verdict.absolute !== false;
  const isTight = isSafe && verdict.free !== null && verdict.free < of.size;
  const go = () =>
    act(async () => {
      await post('/images', { source: of.source, path, options: { quick, resume } });
      await pulse();
      closeSheet();
    });
  return (
    <>
      <p>{i.text(w.f.lasts(of.seconds))}</p>
      <Field label={i.file}>
        <input type="text" value={path} spellCheck={false} onChange={(e) => setPath(e.target.value)} />
      </Field>
      <p>
        {i.room(w.f.bytes(of.size))} {verdict && (!isSafe ? (verdict.absolute === false ? s.full : verdict.verdict === 'unknown' ? s.unknown : s.same) : verdict.free !== null && (isTight ? s.noRoom : s.free)(w.f.bytes(verdict.free)))}
      </p>
      <div>
        <Check on={quick} set={setQuick}>
          {i.gentle}
        </Check>
        <Check on={resume} set={setResume}>
          {i.resume}
        </Check>
      </div>
      <Failed of={trouble} />
      <button type="button" className="pill go wide" disabled={!path || !isSafe || busy} onClick={go}>
        {i.go}
      </button>
    </>
  );
}
