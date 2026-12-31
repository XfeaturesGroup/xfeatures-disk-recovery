/* What the program answers: the shapes of crates/xfdr/src/web/{api,view}.rs. */

export interface Boot {
  version: string;
  os: string;
  arch: string;
  elevated: boolean;
  /** The system can ask for the rights by itself… */
  canElevate: boolean;
  /** …and has been told no. */
  declined: boolean;
  /** What to type where it cannot. */
  command: string | null;
  /** There is a desktop to show a folder on. */
  canShow: boolean;
  lang: string;
  formats: number;
  viewKey: string;
  separator: string;
}

// ---- disks -----------------------------------------------------------------

export interface Attribute {
  id: number;
  name: string;
  value: number | null;
  worst: number | null;
  threshold: number | null;
  raw: number;
  alarming: boolean;
}

export type HealthVerdict = 'good' | 'caution' | 'bad';

export interface Health {
  verdict: HealthVerdict;
  temperature: number | null;
  powerOnHours: number | null;
  powerCycles: number | null;
  wear: number | null;
  spare: number | null;
  bytesWritten: number | null;
  bytesRead: number | null;
  mediaErrors: number | null;
  unsafeShutdowns: number | null;
  reallocated: number | null;
  pending: number | null;
  attributes: Attribute[];
}

export interface Device {
  path: string;
  kind: 'disk' | 'partition' | 'volume' | 'shadowCopy';
  name: string;
  size: number;
  model: string | null;
  serial: string | null;
  firmware: string | null;
  bus: string | null;
  sectorSize: number;
  physicalSectorSize: number;
  removable: boolean;
  readOnly: boolean;
  rotational: boolean | null;
  trim: boolean | null;
  mounts: string[];
  label: string | null;
  fs: string | null;
  free: number | null;
  system: boolean;
  parent: string | null;
  extents: { disk: string; offset: number; len: number }[];
  health: Health | null;
  /** It can be read with the rights the program has. */
  open: boolean;
}

export interface FsInfo {
  kind: string;
  label: string | null;
  id: string | null;
  version: string | null;
  blockSize: number;
  total: number;
  free: number | null;
  details: [string, string][];
}

export interface Partition {
  number: number;
  start: number;
  len: number;
  typeId: string;
  typeName: string;
  name: string;
  bootable: boolean;
}

export interface Table {
  kind: 'gpt' | 'mbr' | 'none';
  guid: string | null;
  partitions: Partition[];
  fromBackup: boolean;
  damaged: boolean;
}

export interface Inspection {
  size: number;
  sector: number;
  format: string;
  table: Table;
  parts: { partition: Partition | null; start: number; len: number; fs: FsInfo | null }[];
  gaps: [start: number, length: number][];
}

export interface Bytes {
  size: number;
  sector: number;
  offset: number;
  hex: string;
  unreadable: number;
}

// ---- searches --------------------------------------------------------------

export type Mode = 'quick' | 'deep' | 'carve';
export type Stage = 'starting' | 'partitions' | 'metadata' | 'sweep' | 'checking' | 'done';

export interface ScanOptions {
  mode: Mode;
  existing: boolean;
  traces: boolean;
  types: string[];
  usedSpace: boolean;
  check: boolean;
}

export interface VolumeBrief {
  index: number;
  origin: 'whole' | 'partition' | 'lost' | 'previous';
  len: number;
  fs: string | null;
  label: string | null;
  error: Text | null;
}

export interface ScanBrief {
  id: number;
  source: string;
  label: string;
  size: number;
  isDevice: boolean;
  mode: Mode;
  status: 'running' | 'finished' | 'cancelled' | 'failed';
  stage: Stage;
  paused: boolean;
  /** Gives way to files being saved. */
  waiting: boolean;
  stopping: boolean;
  progress: number;
  left: number | null;
  startedAt: number;
  elapsedMs: number;
  found: number;
  bytes: number;
  service: number;
  lost: number;
  marked: number;
  markedBytes: number;
  rescued: number;
  revision: number;
  complete: boolean;
  swept: number;
  savedAs: string | null;
  volumes: VolumeBrief[];
}

/** The program does not know which language the page speaks: see `say` in `words/index.ts`. */
export interface Text {
  en: string;
  ru: string;
  /** The English sentence with `{}` in place of `args`. A number is a size. */
  pattern?: string;
  args?: (string | number)[];
}

export interface Failure {
  error: string;
  message: string;
  ru?: string;
  pattern?: string;
  args?: (string | number)[];
}

export interface LogLine extends Text {
  at: number;
  level: 'info' | 'warn' | 'error';
}

export interface ScanFull extends Omit<ScanBrief, 'volumes'> {
  speed: number;
  done: number;
  total: number;
  position: number;
  map: string;
  bytesRead: number;
  readErrors: number;
  badBytes: number;
  freeSeen: number;
  freeZero: number;
  sector: number;
  format: string;
  options: ScanOptions;
  volumes: { index: number; origin: VolumeBrief['origin']; start: number; len: number; fs: FsInfo | null; error: Text | null; found: number }[];
  error: Failure | null;
  log: LogLine[];
}

export type Family = 'photo' | 'video' | 'document' | 'sound' | 'mail' | 'archive' | 'data' | 'program' | 'other';
export type Quality = 'excellent' | 'good' | 'fair' | 'poor' | 'lost';
export type What = 'emptied' | 'inBin' | 'fromBin' | 'folder' | 'part' | 'loose' | 'volume' | 'nameless' | 'living';
export type Order = 'natural' | 'deleted' | 'name' | 'folder' | 'size' | 'state';

/** The place a page is at and the conditions set there. */
export interface Query {
  by: 'time' | 'folder' | 'kind';
  event?: string;
  kind?: Family;
  volume?: number;
  dir?: string;
  text: string;
  only?: Family;
  whole: boolean;
  exts: string[];
  minSize?: number;
  maxSize?: number;
  after?: number;
  before?: number;
  service: boolean;
  lost: boolean;
  set?: 'marked' | 'basket';
  order: Order;
  desc: boolean;
}

export interface Face {
  id: number;
  name: string;
  picture: boolean;
  dims: [number, number] | null;
  quality: Quality;
  intact: number;
}

/** What a heading or a group is called by. */
export interface Key {
  event?: string;
  what?: What;
  kind?: Family;
  volume?: number | null;
  dir?: string;
  from?: number | null;
  to?: number | null;
}

export interface Group extends Key {
  count: number;
  bytes: number;
  damaged: number;
  marked: number;
  rescued: number;
  faces: Face[];
}

export interface View {
  serial: number;
  version: number;
  /** The disk remembers when files were deleted. */
  timed: boolean;
  place: (Key & { up?: { volume: number | null; dir: string } | null; gone?: boolean }) | null;
  groups: Group[];
  groupsTotal: number;
  count: number;
  bytes: number;
  damaged: number;
  marked: number;
  rescued: number;
  kinds: [Family, number][];
  files: number;
  pictures: number;
  hidden: { service: number; lost: number };
  position: number | null;
}

export interface Wall {
  serial: number;
  shapes: string;
  sections: (Key & { at: number; count: number })[];
}

export interface Row {
  id: number;
  name: string;
  dir: string;
  kind: 'file' | 'stream' | 'symlink' | 'directory';
  state: 'deleted' | 'recycled' | 'lost' | 'carved' | 'existing';
  size: number;
  created: number | null;
  modified: number | null;
  accessed: number | null;
  deleted: number | null;
  quality: Quality;
  intact: number;
  category: string;
  flags: string[];
  volume: number | null;
  origin: string;
  offset: number | null;
  fragments: number;
  picture: boolean;
  dims: [number, number] | null;
  service: boolean;
  marked: boolean;
  rescued: boolean;
}

export interface Totals {
  version: number;
  marked: number;
  bytes: number;
  rescued: number;
}

export interface Peek {
  kind: 'image' | 'audio' | 'video' | 'text' | 'binary';
  text: { encoding: string; text: string } | null;
  size: number;
  hex: string;
  unreadable: number;
}

// ---- writing ---------------------------------------------------------------

export interface Verdict {
  verdict: 'safe' | 'sameSource' | 'unknown';
  sameDisk: boolean;
  free: number | null;
  total: number | null;
  absolute?: boolean;
  /** Such a folder is there already. */
  exists?: boolean;
}

export interface Spot extends Verdict {
  path: string;
  mount: string;
  label: string;
  disk: string;
  removable: boolean;
}

export interface Browse {
  path: string;
  exists: boolean;
  parent: string | null;
  roots: { name: string; path: string }[];
  dirs: { name: string; path: string }[];
  files: { name: string; path: string; size: number }[];
}

export interface Saved {
  id: number;
  path: string;
  savedAs: string | null;
  size: number;
  quality: Quality;
  intact: number;
  outcome: 'saved' | 'damaged' | 'blank' | 'skipped' | 'failed';
  missing: number;
  error: string | null;
}

interface AnyJob {
  id: number;
  scan: number | null;
  source: string;
  running: boolean;
  paused: boolean;
  startedAt: number;
  finishedAt: number | null;
  elapsedMs: number;
  done: number;
  total: number;
  speed: number;
  left: number | null;
  error: Failure | null;
}

export interface SaveJob extends AnyJob {
  kind: 'recover';
  folder: string;
  files: number;
  filesDone: number;
  bytesWritten: number;
  current: string;
  saved: number;
  damaged: number;
  blank: number;
  skipped: number;
  failed: number;
  /** Saved as they are, though a part of them was lost long before. */
  partial: number;
  /** A report lies beside the files. */
  report: boolean;
  results: Saved[] | null;
}

export interface ImageJob extends AnyJob {
  kind: 'image';
  path: string;
  pass: 'copy' | 'remains' | 'trim' | 'scrape' | 'retry' | 'done';
  copied: number;
  bad: number;
  unfinished: number;
  errors: number;
}

export type Job = SaveJob | ImageJob;

export interface Format {
  id: string;
  name: string;
  nameRu: string;
  ext: string;
  extensions: string[];
}
