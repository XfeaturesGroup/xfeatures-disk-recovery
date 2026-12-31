/* What a file looks like: a picture, or a plate with its extension. */
import { useEffect, useRef, useState } from 'react';
import { picture } from '../core/pictures';

const extOf = (name: string) => {
  const i = name.lastIndexOf('.');
  return i > 0 && name.length - i <= 9 ? name.slice(i + 1).toUpperCase() : '';
};

export function Ext({ name }: { name: string }) {
  return <span className="ext">{extOf(name) || '—'}</span>;
}

export function Plate({ name, size, whole }: { name: string; size?: string; whole?: boolean }) {
  return (
    <span className={whole ? 'plate whole' : 'plate'}>
      <Ext name={name} />
      <span>
        <span className="cut">{name}</span>
        {size && <span className="dim">{size}</span>}
      </span>
    </span>
  );
}

interface Of {
  id: number;
  name: string;
  picture: boolean;
  dims: [number, number] | null;
}

interface Shown {
  scan: number;
  of: Of;
  height: number;
  /** For lines, where the picture a camera put inside is enough. */
  tiny?: boolean;
  size?: string;
  whole?: boolean;
}

/** Nothing of one file is left on the face of the next that takes its place. */
export const Face = (p: Shown) => <Drawn key={`${p.scan}/${p.of.id}`} {...p} />;

function Drawn({ scan, of, height, tiny = false, size, whole }: Shown) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [failed, setFailed] = useState(false);
  const shown = of.picture && !failed;
  const { id } = of;
  const ratio = of.dims?.join();
  useEffect(() => {
    if (!shown) return;
    return picture({ scan, id, height, tiny, dims: of.dims }, (b) => {
      const c = canvas.current;
      if (!b || !c) return setFailed(true);
      c.width = b.width;
      c.height = b.height;
      c.getContext('2d')!.drawImage(b, 0, 0);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scan, id, height, tiny, shown, ratio]);
  return shown ? <canvas ref={canvas} className="shot" width={1} height={1} /> : <Plate name={of.name} size={size} whole={whole} />;
}
