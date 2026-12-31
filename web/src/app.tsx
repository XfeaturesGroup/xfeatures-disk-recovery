/* Which screen is shown. */
import { Component, useEffect, useState, type ReactNode } from 'react';
import { asTrouble, get } from './core/api';
import { usePrefs } from './core/prefs';
import { go, usePlace } from './core/route';
import { tell } from './core/shell';
import { atStake, pulse, useStore } from './core/store';
import type { Boot } from './core/types';
import { Head } from './parts/head';
import { Disks } from './screens/disks';
import { Found } from './screens/found';
import { Save } from './screens/save';
import { Asking, Hello, NoLink } from './screens/start';
import { Sheet } from './sheets/sheet';
import { speak, useWords } from './words';

export function App() {
  return (
    <Net>
      <Screens />
    </Net>
  );
}

function Screens() {
  const { boot, link, ready, scans, current } = useStore();
  const prefs = usePrefs();
  const place = usePlace();
  const [asks, setAsks] = useState(false);

  useEffect(() => {
    get<Boot>('/boot').then(
      (boot) => {
        useStore.setState({ boot });
        // Those who have been here before are asked for the rights at once.
        if (usePrefs.getState().met && boot.canElevate && !boot.declined) setAsks(true);
      },
      (e) => useStore.setState({ link: asTrouble(e).code === 'no_key' ? 'noKey' : 'gone' }),
    );
    void pulse();
  }, []);
  useEffect(() => speak(prefs.lang === 'system' ? (boot?.lang ?? navigator.language) : prefs.lang), [prefs.lang, boot?.lang]);

  const w = useWords();
  const stake = useStore(atStake);
  useEffect(() => tell({ ask: link === 'ok' && stake ? (stake === 'work' ? w.help.quitBusy : w.help.quitUnsaved) : '' }), [link, stake, w]);

  // The steps at the top speak of the search that is open, or of the last one.
  const open = place.step === 1 ? null : place.scan;
  useEffect(() => {
    const known = open ?? (scans.some((s) => s.id === current) ? current : (scans.at(-1)?.id ?? null));
    if (known !== current) useStore.setState({ current: known });
  }, [open, scans, current]);

  if (link !== 'ok') return <NoLink why={link} />;
  if (!boot || !ready) return null;
  if (asks && !boot.declined) return <Asking boot={boot} />;
  return (
    <>
      <Head />
      {!prefs.met ? (
        <Hello
          boot={boot}
          done={(withRights) => {
            setAsks(withRights);
            go({ step: 1 }, 'replace');
          }}
        />
      ) : place.step === 1 ? (
        <Disks boot={boot} />
      ) : place.step === 2 ? (
        <Found place={place} />
      ) : (
        <Save id={place.scan} />
      )}
      <Sheet />
    </>
  );
}

/** An error of the page itself must not leave the viewer with an empty one. */
class Net extends Component<{ children: ReactNode }, { error: Error | null }> {
  override state = { error: null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  override render() {
    return this.state.error ? <Fallen error={this.state.error} /> : this.props.children;
  }
}

function Fallen({ error }: { error: Error }) {
  const w = useWords();
  return (
    <main className="alone" role="alert">
      <h1 className="big">{w.link.broken}</h1>
      <p>{w.link.brokenText}</p>
      <button type="button" className="pill go" onClick={() => location.reload()}>
        {w.link.reload}
      </button>
      <p className="dim any">{error.message}</p>
    </main>
  );
}
