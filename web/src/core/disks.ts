/* Facts about disks and what follows from them. */
import type { Device, Mode, ScanBrief } from './types';
import type { Words } from '../words';

/** A disk as people think of it: what is plugged in, with its volumes. */
export interface Disk {
  key: string;
  device: Device;
  /** Those files disappear from. */
  volumes: Device[];
  /** Everything on it, for the picture. */
  parts: Device[];
}

const GB = 1024 ** 3;

const isOn = (disk: Device, v: Device) => v.parent === disk.path || v.extents.some((e) => e.disk.toLowerCase() === disk.path.toLowerCase());
const startOf = (v: Device) => v.extents[0]?.offset ?? 0;

/** Discs, floppies and packages of programs that look like disks to the system. */
const isNoDisk = (d: Device) => /^\/dev\/(sr|fd)\d/.test(d.path) || (d.bus === 'Loop' && d.readOnly);

export function disksOf(all: Device[]): Disk[] {
  const used = new Set<Device>();
  const live = all.filter((d) => d.kind !== 'shadowCopy' && d.size > 0 && !isNoDisk(d));
  const disks = live
    .filter((d) => d.kind === 'disk')
    .map((device) => {
      const inside = live.filter((v) => v.kind !== 'disk' && isOn(device, v)).sort((a, b) => startOf(a) - startOf(b));
      inside.forEach((v) => used.add(v));
      // Linux tells of a partition and of the volume in it.
      const parts = inside.filter((v, i) => !inside.some((o, j) => j < i && startOf(o) === startOf(v) && o.size === v.size));
      const isOwn = (v: Device) => v.mounts.length > 0 || (v.fs !== null && v.size > 4 * GB);
      const isService = (v: Device) => v.mounts.every((m) => /^\/(boot|efi)/.test(m)) && (v.mounts.length > 0 || v.size < 2 * GB);
      return { key: device.path, device, parts, volumes: parts.filter((v) => isOwn(v) && !isService(v)) };
    });
  // A volume of several disks, or of none that is seen.
  const alone = live.filter((v) => v.kind !== 'disk' && !used.has(v) && v.mounts.length > 0).map((device) => ({ key: device.path, device, parts: [device], volumes: [device] }));
  return [...disks, ...alone].sort((a, b) => Number(b.device.removable) - Number(a.device.removable) || Number(a.device.system) - Number(b.device.system));
}

/** `F:`, `/home`. */
export const at = (v: Device) => (v.mounts[0] ?? v.path).replace(/^([A-Za-z]:)\\$/, '$1').replace(/^\\\\\.\\/, '');
/** A service partition of Windows has neither a letter nor a name to show. */
export const isNameless = (v: Device) => !v.mounts.length && !v.label && v.path.includes('Volume{');
/** `F: Archive` */
export const volumeName = (v: Device) => [at(v), v.label].filter(Boolean).join(' ');

export function diskName(d: Device, w: Words): string {
  if (d.kind !== 'disk') return volumeName(d);
  const name = d.name && !/^(disk|physicaldrive|usb device|generic)/i.test(d.name) ? d.name : d.removable ? w.disks.removable : w.disks.noName;
  return `${name}, ${w.f.bytes(d.size)}`;
}

export function traits(d: Device, w: Words): string {
  const h = d.health?.verdict;
  return [
    d.kind === 'disk' && d.rotational !== null && !d.removable && (d.rotational ? 'HDD' : 'SSD'),
    d.bus !== 'Unknown' && d.bus,
    h && w.disks[h],
    d.readOnly && w.disks.readOnly,
  ]
    .filter(Boolean)
    .join(', ');
}

export const isLocked = (v: { fs: string | null }) => /bitlocker|luks/i.test(v.fs ?? '');

/** What hope there is, in one sentence. */
export function chances(d: Disk, w: Words, os: string): string {
  const c = w.disks.chances;
  const { device, volumes } = d;
  if (device.health?.verdict === 'bad') return c.bad;
  if (volumes.length > 0 && volumes.every(isLocked)) return c.locked;
  if (!volumes.length) return c.raw;
  if ((device.trim ?? volumes.some((v) => v.trim)) && device.rotational !== true) return os === 'windows' ? c.trim.windows : c.trim.linux;
  if (volumes.every((v) => /fat/i.test(v.fs ?? ''))) return c.noTimes;
  return c.stays;
}

/** Bytes a second this disk is likely to give out. */
function speedOf(d: Device): number {
  const MB = 1024 * 1024;
  if (/nvme/i.test(d.bus ?? '')) return 1200 * MB;
  if (/^sd|mmc/i.test(d.bus ?? '')) return 60 * MB;
  if (d.rotational) return 110 * MB;
  if (d.removable || /usb/i.test(d.bus ?? '')) return d.size > 300 * GB ? 250 * MB : 60 * MB;
  return 400 * MB;
}

/** Seconds a search will take, roughly: before it nobody knows better. */
export function expected(disk: Device, target: Device, mode: Mode | 'image'): number {
  const whole = target.size / speedOf(disk);
  if (mode === 'image') return whole;
  if (mode === 'quick') return Math.min(disk.rotational ? 150 : disk.removable ? 60 : 45, Math.max(5, whole));
  // Only free space is read by content.
  const free = target.free !== null && target.kind !== 'disk' ? target.free : target.size;
  return Math.max(10, free / speedOf(disk) + (mode === 'deep' ? 45 : 0));
}

/** How a search is called at the top: `F:`, a disk or a file. */
export function sourceName(s: Pick<ScanBrief, 'source' | 'label'>, all: Device[] | null): string {
  const d = all?.find((d) => d.path.toLowerCase() === s.label.toLowerCase() || d.path.toLowerCase() === s.source.toLowerCase());
  if (d) return d.kind === 'disk' ? d.name || d.path : volumeName(d);
  const letter = /^\\\\\.\\([A-Za-z]:)$/.exec(s.label);
  return letter ? letter[1]! : (s.source.split(/[\\/]/).filter(Boolean).pop() ?? s.source);
}
