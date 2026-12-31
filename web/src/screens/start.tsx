/* Before the first step: acquaintance, rights, and what to do when the link is lost. */
import { useEffect, useState } from 'react';
import { post } from '../core/api';
import { setPrefs, usePrefs, type Look } from '../core/prefs';
import { pulse, useStore } from '../core/store';
import type { Boot } from '../core/types';
import { Copy, Failed, Pick, useAct } from '../parts/small';
import { LANGS, useWords, type Lang } from '../words';

const system = (b: Boot) => (b.os === 'windows' ? 'windows' : 'linux');

export function LangPick() {
  const w = useWords();
  const lang = usePrefs((p) => p.lang);
  const names = (Object.keys(LANGS) as Lang[]).map((l) => [l, LANGS[l].name] as const);
  return <Pick label={w.help.lang} is={lang} set={(l) => setPrefs({ lang: l })} of={[['system', w.help.langSystem], ...names]} />;
}

export function LookPick() {
  const w = useWords();
  const look = usePrefs((p) => p.look);
  return <Pick<Look> label={w.help.look} is={look} set={(l) => setPrefs({ look: l })} of={(['system', 'dark', 'light'] as const).map((l) => [l, w.help.looks[l]])} />;
}

/** The system asks; when it is answered, this very tab moves on. */
export async function askRights() {
  const { to } = await post<{ to: string | null }>('/elevate');
  if (to) {
    location.replace(to);
    // The page goes away; until then there is nothing to come back to.
    await new Promise(() => {});
  }
  useStore.setState((s) => ({ boot: s.boot && { ...s.boot, declined: true } }));
}

export function Asking({ boot }: { boot: Boot }) {
  const w = useWords();
  const { trouble, act } = useAct();
  useEffect(() => void act(askRights), []); // eslint-disable-line react-hooks/exhaustive-deps
  const skip = () => useStore.setState({ boot: { ...boot, declined: true } });
  return (
    <main className="alone" aria-live="polite">
      <h1 className="big">{w.asking.title[system(boot)]}</h1>
      <p>{w.asking.text[system(boot)]}</p>
      <Failed of={trouble} />
      <button type="button" className={trouble ? 'pill' : 'link'} onClick={skip}>
        {w.hello.without}
      </button>
    </main>
  );
}

export function Hello({ boot, done }: { boot: Boot; done: (withRights: boolean) => void }) {
  const w = useWords();
  const h = w.hello;
  const os = system(boot);
  const meet = (withRights: boolean) => {
    setPrefs({ met: true });
    done(withRights);
  };
  const lesson = (name: string, text: string) => (
    <div>
      <h2>{name}</h2>
      <p>{text}</p>
    </div>
  );
  return (
    <main className="scroll hello">
      <div className="cap">
        <h1 className="big">{h.title}</h1>
        <dl className="tastes">
          <dt>{w.help.lang}</dt>
          <dd>
            <LangPick />
          </dd>
          <dt>{w.help.look}</dt>
          <dd>
            <LookPick />
          </dd>
        </dl>
      </div>
      <div className="lessons">
        <div />
        {lesson(`1. ${w.head.disk}`, h.disk)}
        {lesson(`2. ${w.head.files}`, h.files)}
        {lesson(`3. ${w.head.save}`, h.save)}
        <div />
      </div>
      <div className="tri">
        <b>{h.now}</b>
        <p>{h.nowText}</p>
        <div />
      </div>
      {!boot.elevated && (
        <div className="tri">
          <b>{boot.canElevate ? h.asks[os] : h.byHand}</b>
          <div>
            <p>{boot.canElevate ? h.asksText[os] : boot.command ? h.byHandText : h.byHandWindows}</p>
            {!boot.canElevate && boot.command && (
              <div className="command">
                <code>{boot.command}</code>
                <Copy text={boot.command} />
              </div>
            )}
          </div>
          <div />
        </div>
      )}
      <div className="tri">
        <span className="large" />
        <div className="two" style={{ alignItems: 'center', gap: '8px 24px' }}>
          {boot.elevated ? (
            <button type="button" className="pill go" onClick={() => meet(false)}>
              {h.start}
            </button>
          ) : boot.canElevate ? (
            <>
              <button type="button" className="pill go" onClick={() => meet(true)}>
                {h.go}
              </button>
              <span className="soft">
                <button type="button" className="link" onClick={() => meet(false)}>
                  {h.without}
                </button>{' '}
                {h.withoutText[os]}
              </span>
            </>
          ) : (
            <>
              <button type="button" className="pill" onClick={() => meet(false)}>
                {h.without}
              </button>
              <span className="soft">{h.withoutText[os]}</span>
            </>
          )}
        </div>
        <div />
      </div>
    </main>
  );
}

export function NoLink({ why }: { why: 'gone' | 'noKey' | 'closed' }) {
  const w = useWords();
  const [asked, setAsked] = useState(false);
  const l = w.link;
  const again = () => {
    setAsked(true);
    void pulse().then(() => setAsked(false));
  };
  return (
    <main className="alone" role="alert">
      <h1 className="big">{why === 'noKey' ? l.noKey : l.gone}</h1>
      <p>{why === 'noKey' ? l.noKeyText : why === 'closed' ? w.help.closed : l.goneText}</p>
      {why === 'gone' && (
        <button type="button" className="pill" disabled={asked} onClick={again}>
          {l.retry}
        </button>
      )}
    </main>
  );
}
