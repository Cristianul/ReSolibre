import React, { useEffect, useRef, useState, useMemo } from "react";
import {
  View,
  Text,
  Pressable,
  FlatList,
  TextInput,
  useWindowDimensions,
} from "react-native";
import { ui, Button, colors } from "./Controls";
import {
  libraryOffset,
  search,
  toggle,
  time,
  type View as Snapshot,
  type Track,
} from "./model";
/** Keep selections scoped to one local catalog version and search result. */
export function Library({
  local,
  peer,
  tracks,
  catalogVersion,
  run,
  scan,
  play,
  jellyfin,
}: {
  local?: Snapshot;
  peer?: Snapshot["link"]["peer"];
  tracks: Track[];
  catalogVersion: number;
  run: (op: string, data?: object) => Promise<void>;
  scan: React.ReactNode;
  play: (index: number) => void;
  jellyfin: () => void;
}) {
  const [selection, setSelection] = useState<number[]>([]);
  const [query, setQuery] = useState("");
  const filtered = useMemo(() => search(tracks, query), [tracks, query]);
  const list = useRef<FlatList<(typeof filtered)[number]>>(null);
  const [height, setHeight] = useState(0);
  const row = Math.max(66, Math.ceil(50 * useWindowDimensions().fontScale));
  const index = peer ? peer.index : local?.index;
  const pending = useRef(true);
  const loaded = tracks.length;
  const total = peer?.total ?? loaded;

  // Center once per visit. Never pull the user back after a drag, search or selection.
  useEffect(() => {
    if (!pending.current || query || selection.length) return;
    const offset = libraryOffset(index, loaded, height, row);
    if (offset === undefined) return;
    const frame = requestAnimationFrame(() => {
      if (!pending.current || !list.current) return;
      list.current.scrollToOffset({ offset, animated: false });
      // Near a page boundary, finish centering when the next rows arrive.
      pending.current = loaded < total && offset + height >= loaded * row;
    });
    return () => cancelAnimationFrame(frame);
  }, [index, loaded, total, row, height, query, selection.length]);

  /** Batch editing belongs to the local queue only, with an observed version. */
  function batch(op: string) {
    run(op, { version: catalogVersion, rows: selection });
    setSelection([]);
  }

  return (
    <>
      <View style={[ui.spread, { flexWrap: "wrap" }]}>
        <Text style={ui.heading}>Library</Text>
        {!selection.length && (
          <Button text="Jellyfin" label="Browse Jellyfin" press={jellyfin} />
        )}
        {selection.length ? (
          <Button text="Cancel" press={() => setSelection([])} />
        ) : (
          scan
        )}
      </View>
      <TextInput
        style={ui.field}
        placeholder="Search songs and artists"
        placeholderTextColor={colors.soft}
        value={query}
        onChangeText={(text) => {
          pending.current = false;
          setQuery(text);
          setSelection([]);
        }}
      />
      {selection.length ? (
        <View style={[ui.spread, { flexWrap: "wrap" }]}>
          <Text style={ui.sub}>{selection.length} selected</Text>
          <Button text="Analyze" press={() => batch("analyze")} />
          <Button text="Remove" press={() => batch("remove")} />
        </View>
      ) : (
        <Text style={ui.sub}>
          {filtered.length} {filtered.length === 1 ? "song" : "songs"}{" "}
          {peer
            ? tracks.length < peer.total
              ? "· " + tracks.length + " / " + peer.total + " loaded"
              : ""
            : "· Hold to select"}
        </Text>
      )}
      {selection.length > 0 && (
        <Text style={ui.sub}>
          Remove from this queue only. Music files stay unchanged.
        </Text>
      )}
      {!!local &&
        (local.analyzed > 0 || local.pending > 0 || local.unavailable > 0) && (
          <View style={ui.spread}>
            <Text style={ui.sub}>
              {local.analyzed} analyzed · {local.unavailable} unavailable
            </Text>
            {local.pending > 0 && (
              <Button
                text={"Cancel · " + local.pending}
                press={() => batch("cancel")}
              />
            )}
          </View>
        )}
      <FlatList
        ref={list}
        onLayout={({ nativeEvent }) => setHeight(nativeEvent.layout.height)}
        onScrollBeginDrag={() => {
          pending.current = false;
        }}
        getItemLayout={(_, i) => ({ index: i, length: row, offset: row * i })}
        data={filtered}
        keyExtractor={(row) => row.track.id}
        keyboardShouldPersistTaps="handled"
        renderItem={({ item: { track, index } }) => (
          <Pressable
            disabled={!peer && catalogVersion !== local?.version}
            accessibilityState={{ selected: selection.includes(index) }}
            onLongPress={
              peer
                ? undefined
                : () => {
                    pending.current = false;
                    setSelection((old) => toggle(old, index));
                  }
            }
            onPress={() => {
              if (selection.length) {
                setSelection((old) => toggle(old, index));
                return;
              }
              play(index);
            }}
            style={[
              ui.row,
              {
                backgroundColor: selection.includes(index)
                  ? "#204634"
                  : "transparent",
                height: row,
                borderBottomWidth: 1,
                borderColor: colors.panel,
              },
            ]}
          >
            <View style={ui.flex}>
              <Text
                numberOfLines={1}
                style={[
                  ui.text,
                  index === (peer ? peer.index : local?.index) && {
                    color: colors.green,
                  },
                ]}
              >
                {track.title}
              </Text>
              {!!track.artist && (
                <Text numberOfLines={1} style={ui.sub}>
                  {track.artist}
                </Text>
              )}
            </View>
            <Text style={ui.sub}>{time(track.ms / 1000)}</Text>
          </Pressable>
        )}
      />
    </>
  );
}
