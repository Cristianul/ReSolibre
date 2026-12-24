export type Track = {
  id: string;
  title: string;
  artist: string;
  album: string;
  ms: number;
};
export type Device = {
  service?: ServicePage;
  revision: number;
  title: string;
  playing: boolean;
  position: number;
  duration: number;
  volume: number;
  bands: number[];
  enabled: boolean;
  preamp: number;
  total: number;
  index: number | null;
  artist?: string;
  cover?: string;
  coverId?: number;
  fade: boolean | number;
  trim: boolean;
  mix: boolean;
  shuffle: boolean;
  repeat: number;
  format?: StreamFormat;
  bpm?: number;
};
export type Link = {
  status: string;
  incoming: boolean;
  device: string;
  session: number;
  loaded: number;
  notice?: string;
  pairings: number;
  storage: string;
  discovering: boolean;
  external: boolean;
  remoteSelected: boolean;
  suggestions: { name: string; address: string }[];
  address: string;
  warning: string;
  peer?: (Device & { catalog: number }) | null;
};
export type View = Device & {
  index: number;
  version: number;
  scanning: boolean;
  pending: number;
  analyzed: number;
  unavailable: number;
  message: string;
  buffering: boolean;
  incoming?: string;
  incomingBpm?: number;
  link: Link;
};
export type Intent =
  | { service: { page: number; intent: Browse } }
  | { play: boolean }
  | { next: true }
  | { previous: true }
  | { select: number }
  | { seek: number }
  | { volume: number }
  | { enabled: boolean }
  | { band: { index: number; db: number } }
  | { preamp: number }
  | { reset: true }
  | { shuffle: true }
  | { repeat: true }
  | { trim: true }
  | { mix: true }
  | { fade: true };

/** Unit variants use Rust's external enum representation on the wire. */
export function remote(session: number, revision: number, action: Intent) {
  if ("reset" in action) throw Error("Local control");
  const variant = [
    "next",
    "previous",
    "shuffle",
    "repeat",
    "trim",
    "fade",
    "mix",
  ].find((key) => key in action);
  return JSON.stringify([session, revision, variant ?? action]);
}

/** Keep original queue offsets when searching, including duplicate titles. */
export function search(tracks: Track[], query: string) {
  const needle = query.trim().toLowerCase();
  return tracks
    .map((track, index) => ({ track, index }))
    .filter(
      ({ track }) =>
        !needle ||
        (track.title + " " + track.artist).toLowerCase().includes(needle)
    );
}

/** Format confirmed media time in whole seconds. */
export function time(seconds: number) {
  return (
    Math.floor(seconds / 60) +
    ":" +
    String(Math.floor(seconds % 60)).padStart(2, "0")
  );
}

/** Round touch values to the nearest supported step, including out-of-bounds drags. */
export function scale(ratio: number, min: number, max: number, step: number) {
  return Math.min(
    max,
    Math.max(min, Math.round((min + ratio * (max - min)) / step) * step)
  );
}

/** Queue indexes are usable only in the same catalog revision. */
export function toggle(rows: number[], index: number) {
  return rows.includes(index)
    ? rows.filter((row) => row !== index)
    : [...rows, index];
}

export type StreamFormat = {
  codec: string;
  lossless: boolean;
  depth: number | null;
  channels: number | null;
  rate: number | null;
  kbps?: number;
};

/** Keep source precision separate from output settings and omit unavailable measurements. */
export function details(format?: StreamFormat) {
  const values: string[] = [];
  if (format) {
    const { codec, depth, rate, channels, kbps } = format;
    values.push(codec);
    if (depth) values.push(depth + "-bit");
    if (kbps) values.push(kbps + " kbps");
    if (rate) values.push(rate / 1000 + " kHz");
    if (channels)
      values.push(
        channels === 1 ? "Mono" : channels === 2 ? "Stereo" : channels + " ch"
      );
  }
  return values;
}

/** Keep the requested position visible until the owner catches up or the request expires. */
export function sliderDelay(
  confirmed: number,
  requested: number,
  tolerance: number,
  elapsed: number
) {
  const remaining = Math.max(0, 2000 - elapsed);
  if (Math.abs(confirmed - requested) > tolerance) return remaining;
  // A fast reversal can already equal the last poll before the request was delivered.
  return Math.max(0, 400 - elapsed);
}

/** Wait for the active queue row, including a late desktop page, before centering it. */
export function libraryOffset(
  index: number | null | undefined,
  loaded: number,
  height: number,
  row: number
): number | undefined {
  if (
    index == null ||
    !Number.isInteger(index) ||
    index < 0 ||
    index >= loaded ||
    height <= 0 ||
    row <= 0
  )
    return;
  const center = (index + 0.5) * row - height / 2;
  return Math.max(0, Math.min(center, loaded * row - height));
}

export type Browse =
  | { section: number }
  | { library: number }
  | { search: string }
  | { move: number }
  | { activate: number }
  | "back"
  | "add"
  | "reload";

export type ServicePage = {
  page: number;
  libraries: string[];
  library: number;
  heading: string;
  section: number;
  back: boolean;
  offset: number;
  total: number;
  busy?: boolean;
  failed?: boolean;
  rows: {
    title: string;
    detail: string;
    playable: boolean;
    collection: boolean;
    seconds: number;
  }[];
};
