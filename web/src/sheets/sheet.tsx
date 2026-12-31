/* What is needed rarely opens on the right and does not leave the step. */
import { useEffect, useRef } from 'react';
import { closeSheet, useStore, type Sheet as Of } from '../core/store';
import { sourceName } from '../core/disks';
import { useDevices } from '../core/devices';
import { useWords } from '../words';
import { Conds } from './conds';
import { DiskInfo } from './disk';
import { Browse, OpenFile } from './files';
import { Help } from './help';
import { MakeImage } from './image';
import { Progress } from './progress';

export function Sheet() {
  const sheet = useStore((s) => s.sheet);
  return sheet && <Open sheet={sheet} />;
}

function Open({ sheet }: { sheet: Of }) {
  const w = useWords();
  const { list } = useDevices();
  const scan = useStore((s) => (sheet.kind === 'scan' ? s.scans.find((x) => x.id === sheet.scan) : undefined));
  const box = useRef<HTMLElement>(null);

  // The keys stay inside, and the place left behind gets them back.
  useEffect(() => {
    const before = document.activeElement;
    box.current!.focus();
    const keys = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        closeSheet();
      }
      if (e.key !== 'Tab') return;
      const all = [...box.current!.querySelectorAll<HTMLElement>('button, input, select, [tabindex="0"]')].filter((x) => !x.hasAttribute('disabled') && x.offsetParent);
      const edge = e.shiftKey ? all[0] : all.at(-1);
      const inside = box.current!.contains(document.activeElement) && document.activeElement !== box.current;
      if (inside && document.activeElement !== edge) return;
      e.preventDefault();
      (e.shiftKey ? all.at(-1) : all[0])?.focus();
    };
    addEventListener('keydown', keys);
    return () => {
      removeEventListener('keydown', keys);
      if (before instanceof HTMLElement) before.focus({ preventScroll: true });
    };
  }, [sheet.kind]);

  const title = {
    help: () => w.help.title,
    scan: () => (scan ? w.scan.title(sourceName(scan, list)) : ''),
    conds: () => w.conds.title,
    disk: () => ('name' in sheet ? sheet.name : ''),
    image: () => w.image.title,
    open: () => ('session' in sheet && sheet.session ? w.open.device : w.open.title),
    folder: () => w.open.folder,
  }[sheet.kind]();
  return (
    <>
      <button type="button" className="veil" aria-label={w.close} tabIndex={-1} onClick={closeSheet} />
      <aside ref={box} className="sheet" role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}>
        <div className="cap">
          <h2 className="big">{title}</h2>
          <button type="button" className="link right" onClick={closeSheet}>
            {w.close}
          </button>
        </div>
        <div className="scroll fill">
          {sheet.kind === 'help' && <Help />}
          {sheet.kind === 'scan' && scan && <Progress brief={scan} />}
          {sheet.kind === 'conds' && <Conds />}
          {sheet.kind === 'disk' && <DiskInfo source={sheet.source} />}
          {sheet.kind === 'image' && <MakeImage of={sheet} />}
          {sheet.kind === 'open' && <OpenFile session={sheet.session} />}
          {sheet.kind === 'folder' && <Browse start={sheet.start} files={false} take={(p, exists) => (sheet.take(p, exists), closeSheet())} />}
        </div>
      </aside>
    </>
  );
}
