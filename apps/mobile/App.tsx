import { Backdrop, useCover } from "./src/Artwork";
import { Icon } from "./src/Icon";
import { Library } from "./src/Library";
import { Jellyfin } from "./src/Jellyfin";
import { Transport } from "./src/Transport";
import { Equalizer } from "./src/Equalizer";
import { Devices, Pairing } from "./src/Devices";
import React, { useEffect, useRef, useState } from "react";
import {
  AppState,
  Platform,
  Image,
  Pressable,
  StatusBar,
  Text,
  View,
} from "react-native";
import { SafeAreaProvider, SafeAreaView } from "react-native-safe-area-context";
import { Button, colors, ui } from "./src/Controls";
import { allowed, catalog, remoteRows, request } from "./src/api";
import {
  remote,
  type Intent,
  type Track,
  type View as Snapshot,
} from "./src/model";

const controllerOnly = Platform.OS === "ios";
const tabs = ["Player", "Library", "Jellyfin", "EQ", "Devices"] as const;
/** Render a shared device-aware player. No local paths or native playback handles enter React. */
function Player() {
  const [local, setLocal] = useState<Snapshot>();
  const [tracks, setTracks] = useState<Track[]>([]);
  const [page, setPage] = useState<(typeof tabs)[number]>("Player");
  const openedDevices = useRef(false);
  // Use the native selection for both the visible controls and the notification.
  const pc = !!local?.link.remoteSelected;
  const [remoteCatalog, setRemoteCatalog] = useState<{
    key: string;
    rows: Track[];
  }>({ key: "", rows: [] });
  const [catalogVersion, setCatalogVersion] = useState(-1);
  const [error, setError] = useState("");
  const peer = local?.link.peer;
  const target = pc
    ? local?.link.external
      ? peer
      : undefined
    : controllerOnly
    ? undefined
    : local;
  const peerKey = peer ? local?.link.session + "/" + peer.catalog : "";
  const song =
    !pc && local?.version === catalogVersion ? tracks[local.index] : undefined;
  const cover = useCover(
    song?.album === "-1" ? undefined : song?.album,
    catalogVersion,
    pc ? target?.cover : undefined
  );
  const needsDevice = controllerOnly && !target;
  const showingPlayer = page === "Player" && !!target;

  useEffect(() => {
    let active = true,
      version = -1,
      boot = true;
    let cachedKey = "";
    let imageKey = "";
    let image = "";
    let cachedRows: Track[] = [];
    let timer: ReturnType<typeof setTimeout>;
    /** Poll only while visible. Native playback and paired controls survive UI suspension. */
    async function refresh() {
      try {
        if (AppState.currentState !== "background") {
          const view = await request("view");
          if (active && view) {
            const { session, peer, loaded } = view.link;
            const coverId = view.link.external ? peer?.coverId : undefined;
            const nextImage = coverId ? session + "/" + coverId : "";
            if (nextImage !== imageKey) {
              image = "";
              if (coverId) {
                const result = await request<{ cover?: string }>("peerImage", {
                  session,
                  coverId,
                });
                if (!active) return;
                image = result?.cover ?? "";
              }
              imageKey = nextImage;
            }
            if (peer) peer.cover = image;
            setLocal(view);
            const key = peer ? session + "/" + peer.catalog : "";
            if (cachedKey !== key) {
              cachedKey = key;
              cachedRows = [];
              setRemoteCatalog({ key, rows: cachedRows });
            }
            if (peer && loaded > cachedRows.length) {
              const batch = await remoteRows(
                session,
                peer.catalog,
                cachedRows.length
              );
              if (active && batch.length) {
                cachedRows = cachedRows.concat(batch);
                setRemoteCatalog({ key, rows: cachedRows });
              }
            }
            if (boot) {
              boot = false;
              if (!view.version && (await allowed(false, false)))
                await request("scan");
            }
            if (version !== view.version) {
              const rows = await catalog(view.version, view.total);
              if (rows && active) {
                version = view.version;

                setCatalogVersion(version);
                setTracks(rows);
              }
            }
          }
        }
      } catch {
        if (active) setError("Playback service unavailable on this device.");
      }
      if (active) timer = setTimeout(refresh, 320);
    }
    refresh();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, []);
  /** Submit one ordered interaction. State is refreshed from the native owner. */
  async function run(op: string, data: object = {}) {
    try {
      setError("");
      if (
        (op === "scan" || op === "join" || op === "discover") &&
        !(await allowed(op !== "scan", true))
      ) {
        setError(
          op === "scan"
            ? "Allow music access in Android Settings to scan."
            : "Allow local network access to pair."
        );
        return;
      }
      if (!(await request(op, data))) setError("Player starting. Try again.");
    } catch {
      setError("Action unavailable. Check your connection.");
    }
  }
  // Ask for local network access only after the user opens Devices. Respect Off on later visits.
  useEffect(() => {
    if (
      (page === "Devices" || needsDevice) &&
      local &&
      !openedDevices.current
    ) {
      openedDevices.current = true;
      if (!local.link.discovering) run("discover");
    }
  }, [page, !!local, needsDevice]);
  /** Losing a remote must never route its controls to the local player. */
  function send(action: Intent) {
    if (!target || !local) return;
    if (pc)
      run("send", {
        value: remote(local.link.session, target.revision, action),
      });
    else run("control", { revision: target.revision, action });
  }
  /** Save a picker choice only for the installation shown in this session. */
  function selectDevice(desktop: boolean) {
    if (local) {
      run("selectDevice", {
        value: JSON.stringify([local.link.session, desktop]),
      });
    }
    setPage("Player");
    setError("");
  }
  const notice = error || local?.message;
  const scan = (
    <Button
      active
      text={local?.scanning ? "Scanning…" : "Scan music"}
      disabled={local?.scanning}
      press={() => run("scan")}
    />
  );
  return (
    <View style={{ flex: 1, backgroundColor: colors.bg }}>
      {showingPlayer && <Backdrop cover={cover} />}
      <Pairing link={local?.link} run={run} />
      <SafeAreaView style={ui.flex}>
        <StatusBar barStyle="light-content" />
        <View
          style={{
            flex: 1,
            width: "100%",
            maxWidth: 680,
            alignSelf: "center",
            paddingHorizontal: 20,
            paddingTop: 3,
            gap: showingPlayer ? 5 : 10,
          }}
        >
          {(page !== "Jellyfin" || !target || needsDevice) && (
            <View style={ui.spread}>
              <View style={ui.row}>
                {!!local && (
                  <Image
                    source={require("./assets/resolibre.png")}
                    style={{ width: 30, height: 30 }}
                  />
                )}
                <Text style={[ui.text, { fontSize: 18 }]}>ReSolibre</Text>
              </View>
              <Pressable
                accessibilityRole="button"
                onPress={() => setPage("Devices")}
                style={({ pressed }) => [
                  ui.row,
                  { minHeight: 44, opacity: pressed ? 0.6 : 1, gap: 5 },
                ]}
              >
                {!!local && (
                  <Icon
                    name={pc ? "Desktop" : "Phone"}
                    size={16}
                    color={peer ? colors.green : colors.ink}
                  />
                )}
                <Text
                  style={[
                    ui.text,
                    { fontSize: 13 },
                    !!peer && { color: colors.green },
                  ]}
                >
                  {pc
                    ? "Desktop"
                    : controllerOnly
                    ? "Devices"
                    : peer
                    ? "Phone • linked"
                    : "This phone"}
                </Text>
              </Pressable>
            </View>
          )}
          {!!notice && (
            <Text style={[ui.sub, { color: colors.warn }]}>{notice}</Text>
          )}
          {page === "Devices" || needsDevice ? (
            <Devices
              link={local?.link}
              pc={pc}
              selectDevice={selectDevice}
              run={run}
            />
          ) : !target ? (
            <View style={ui.flex}>
              <Text style={ui.heading}>
                {pc ? "Desktop disconnected" : "Opening player…"}
              </Text>
              {pc && (
                <Button
                  text="Return to phone"
                  press={() => selectDevice(false)}
                />
              )}
            </View>
          ) : page === "Player" ? (
            <Transport
              pc={pc}
              target={target}
              cover={cover}
              song={song}
              local={local}
              scan={scan}
              send={send}
            />
          ) : page === "Jellyfin" ? (
            <Jellyfin
              key={pc ? "pc/" + local?.link.session : "phone"}
              pc={pc}
              remote={target.service}
              send={send}
              player={() => setPage("Player")}
              library={() => setPage("Library")}
            />
          ) : page === "EQ" ? (
            <Equalizer pc={pc} target={target} send={send} />
          ) : pc ? (
            <Library
              jellyfin={() => setPage("Jellyfin")}
              key={"remote/" + peerKey}
              peer={peer}
              tracks={remoteCatalog.key === peerKey ? remoteCatalog.rows : []}
              catalogVersion={-1}
              scan={<Text style={ui.tag}>DESKTOP</Text>}
              run={run}
              play={(index) => {
                send({ select: index });
                setPage("Player");
              }}
            />
          ) : (
            <Library
              jellyfin={() => setPage("Jellyfin")}
              key={catalogVersion}
              local={local}
              tracks={tracks}
              catalogVersion={catalogVersion}
              run={run}
              scan={scan}
              play={(index) => {
                send({ select: index });
                setPage("Player");
              }}
            />
          )}
          <View
            style={[
              ui.spread,
              {
                borderTopWidth: 1,
                borderColor: "#ffffff1a",
                paddingVertical: 6,
              },
            ]}
          >
            {(needsDevice ? (["Devices"] as const) : tabs).map((tab) => (
              <Pressable
                key={tab}
                accessibilityRole="tab"
                accessibilityLabel={tab}
                accessibilityState={{ selected: needsDevice || page === tab }}
                onPress={() => setPage(tab)}
                style={{
                  minHeight: 44,
                  gap: 3,
                  justifyContent: "center",
                  alignItems: "center",
                  flex: 1,
                }}
              >
                {!!local && (
                  <Icon
                    name={tab}
                    size={21}
                    color={page === tab ? colors.green : colors.soft}
                  />
                )}
                <Text
                  style={[
                    ui.text,
                    {
                      fontSize: 12,
                      color: page === tab ? colors.green : colors.soft,
                    },
                  ]}
                >
                  {tab}
                </Text>
              </Pressable>
            ))}
          </View>
        </View>
      </SafeAreaView>
    </View>
  );
}

/** Apply safe areas to all four shared screens. */
export default function App() {
  return (
    <SafeAreaProvider>
      <Player />
    </SafeAreaProvider>
  );
}
