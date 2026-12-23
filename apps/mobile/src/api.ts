import { NativeModules, PermissionsAndroid, Platform } from "react-native";
import type { Track, View } from "./model";

const bridge = NativeModules.Playback;

/** Local native adapter. A missing platform implementation cannot masquerade as playback. */
export async function request<T = View>(
  op: string,
  data: object = {}
): Promise<T | null> {
  if (!bridge) throw Error("Playback unavailable");
  const result = await bridge.request(op, JSON.stringify(data));
  return result ? JSON.parse(result) : null;
}

/** Read the catalog in revision-checked pages; discard obsolete scans. */
export async function catalog(version: number, total: number) {
  const tracks: Track[] = [];
  while (tracks.length < total) {
    const page = await request<{ version: number; rows: Track[] }>("page", {
      offset: tracks.length,
    });
    if (!page || page.version !== version || !page.rows.length) return null;
    tracks.push(...page.rows);
  }
  return tracks;
}

/** Only an explicit user gesture can request Android media or LAN privileges. */
export async function allowed(network: boolean, prompt: boolean) {
  if (Platform.OS !== "android") return false;
  if (network && Platform.Version < 37) return true;
  const p = network
    ? "android.permission.ACCESS_LOCAL_NETWORK"
    : Platform.Version >= 33
    ? PermissionsAndroid.PERMISSIONS.READ_MEDIA_AUDIO
    : PermissionsAndroid.PERMISSIONS.READ_EXTERNAL_STORAGE;
  const permission = p as Parameters<typeof PermissionsAndroid.check>[0];
  if (await PermissionsAndroid.check(permission)) return true;
  return prompt && (await PermissionsAndroid.request(permission)) === "granted";
}

/** Fetch one bounded read-only page without exposing MediaStore identifiers to a peer. */
export async function remoteRows(
  session: number,
  catalogId: number,
  offset: number
): Promise<Track[]> {
  const page = await request<{ rows?: { title: string; duration: number }[] }>(
    "remotePage",
    {
      value: JSON.stringify([session, catalogId, offset]),
    }
  );
  return (page?.rows ?? []).map((row, i) => ({
    id: String(offset + i),
    title: row.title,
    artist: "",
    album: "",
    ms: row.duration * 1000,
  }));
}
