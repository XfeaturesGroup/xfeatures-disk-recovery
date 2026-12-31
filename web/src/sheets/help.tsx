import { useState } from 'react';
import { get, post } from '../core/api';
import { inWindow, tell } from '../core/shell';
import { atStake, closeSheet, useStore } from '../core/store';
import type { Format } from '../core/types';
import { askRights, LangPick, LookPick } from '../screens/start';
import { Failed, useAct } from '../parts/small';
import { useWords } from '../words';

export function Help() {
  const w = useWords();
  const h = w.help;
  const boot = useStore((s) => s.boot)!;
  const busy = useStore((s) => s.scans.some((x) => x.status === 'running') || s.jobs.some((j) => j.running));
  const stake = useStore(atStake);
  const [formats, setFormats] = useState<Format[] | null>(null);
  const [sure, setSure] = useState(false);
  const { busy: asking, trouble, act } = useAct();
  const quit = () => {
    if (stake && !sure) return setSure(true);
    void post('/quit')
      .catch(() => {})
      .then(() => tell({ close: true }));
    if (inWindow) return;
    useStore.setState({ link: 'closed', sheet: null });
  };
  return (
    <>
      <h3>{h.lang}</h3>
      <LangPick />
      <h3>{h.look}</h3>
      <LookPick />
      <h3>{h.how}</h3>
      <p>{h.howText}</p>
      <h3>{h.percent}</h3>
      <p>{h.percentText}</p>
      <h3>{h.same}</h3>
      <p>{h.sameText}</p>
      <h3>{h.names}</h3>
      <p>{h.namesText(boot.formats)}</p>
      {formats ? <Formats of={formats} /> : <ShowFormats set={setFormats} />}
      <h3>{h.keys}</h3>
      <p>{h.keysText}</p>
      <h3>{h.rights}</h3>
      <p>{boot.elevated ? h.rightsYes : h.rightsNo}</p>
      {boot.canElevate && (
        <button type="button" className="pill" disabled={asking || busy} onClick={() => act(askRights)}>
          {w.disks.giveRights}
        </button>
      )}
      <Failed of={trouble} />
      <p className="dim" style={{ marginTop: 28 }}>
        {h.about(boot.version)}
      </p>
      {sure && <p className="trouble">{stake === 'found' ? h.quitUnsaved : h.quitBusy}</p>}
      <div className="two">
        <button type="button" className="pill" onClick={quit}>
          {sure ? h.quitYes : h.quit}
        </button>
        {sure && (
          <button type="button" className="link" onClick={closeSheet}>
            {w.back}
          </button>
        )}
      </div>
    </>
  );
}

function ShowFormats({ set }: { set: (f: Format[]) => void }) {
  const w = useWords();
  return (
    <button type="button" className="link" onClick={() => void get<Format[]>('/formats').then(set, () => {})}>
      {w.help.formats}
    </button>
  );
}

function Formats({ of }: { of: Format[] }) {
  const w = useWords();
  return (
    <dl className="pairs" aria-label={w.help.formats}>
      {of.map((f) => (
        <div key={f.id} style={{ display: 'contents' }}>
          <dt>{f.extensions.join(' ') || f.ext}</dt>
          <dd>{w.lang === 'ru' ? f.nameRu : f.name}</dd>
        </div>
      ))}
    </dl>
  );
}
