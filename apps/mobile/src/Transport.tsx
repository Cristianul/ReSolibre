import React, { useEffect, useRef, useState } from "react";
import {
  View,
  Text,
  Image,
  Pressable,
  ScrollView,
  StyleSheet,
} from "react-native";
import { ui, Slider, colors } from "./Controls";
import { Icon, type IconName } from "./Icon";
import type { Cover } from "./Artwork";
import {
  details,
  sliderDelay,
  time,
  type View as Snapshot,
  type Track,
  type Intent,
  type Device,
} from "./model";

type Send = (intent: Intent) => void;

/** Render an icon with a full touch target and an accessible name even without a caption. */
function Action({
  icon,
  press,
  active,
  caption,
  label = icon,
}: {
  icon: IconName;
  press: () => void;
  active?: boolean;
  caption?: boolean;
  label?: string;
}) {
  const primary = icon === "Play" || icon === "Pause";
  const tint = primary ? colors.bg : active ? colors.green : colors.ink;
  const size = primary
    ? 32
    : icon === "Next" || icon === "Previous"
    ? 29
    : caption
    ? 18
    : 23;
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      accessibilityState={{ selected: active }}
      onPress={press}
      style={({ pressed }) => [
        styles.action,
        primary && styles.primary,
        caption && ui.flex,
        { opacity: pressed ? 0.6 : 1 },
      ]}
    >
      <Icon name={icon} color={tint} size={size} />
      {caption && (
        <Text style={[ui.text, { fontSize: 13, color: tint }]}>{label}</Text>
      )}
      {active && !caption && <View style={styles.dot} />}
    </Pressable>
  );
}

/** Show each audible track's own measured tempo, leaving missing estimates blank. */
function Tempo({ bpm }: { bpm?: number }) {
  if (!bpm || bpm <= 0 || !Number.isFinite(bpm)) return null;
  return (
    <View style={[ui.row, { gap: 5 }]}>
      <Icon name="Tempo" color={colors.green} size={16} />
      <Text style={[ui.text, { fontSize: 13, color: colors.green }]}>
        {Math.round(bpm)} BPM
      </Text>
    </View>
  );
}

/** Display only facts confirmed by the selected player. */
function Facts({ local }: { local: Device }) {
  const values = details(local.format);
  if (!values.length) return null;
  return (
    <View style={styles.facts}>
      {local.format?.lossless && (
        <View style={styles.badge}>
          <Icon name="Lossless" color={colors.green} size={16} />
          <Text
            style={[styles.fact, { color: colors.green, fontWeight: "700" }]}
          >
            Lossless
          </Text>
        </View>
      )}
      {values.map((value) => (
        <Text key={value} style={styles.fact}>
          {value}
        </Text>
      ))}
    </View>
  );
}

/** Put shuffle and repeat beside playback on either target. */
function PlaybackRow({ target, send }: { target: Device; send: Send }) {
  return (
    <View style={[ui.spread, { gap: 4 }]}>
      <Action
        icon="Shuffle"
        active={target.shuffle}
        press={() => send({ shuffle: true })}
      />
      <Action icon="Previous" press={() => send({ previous: true })} />
      <Action
        icon={target.playing ? "Pause" : "Play"}
        press={() => send({ play: !target.playing })}
      />
      <Action icon="Next" press={() => send({ next: true })} />
      <Action
        icon={target.repeat === 1 ? "RepeatOne" : "Repeat"}
        label={["Repeat", "Repeat 1", "Repeat all"][target.repeat]}
        active={!!target.repeat}
        press={() => send({ repeat: true })}
      />
    </View>
  );
}

/** Keep all target transitions in a single row with explicit labels. */
function Effects({ local, send }: { local: Device; send: Send }) {
  return (
    <View style={styles.effects}>
      <Action
        icon="Trim"
        caption
        active={local.trim}
        press={() => send({ trim: true })}
      />
      <View style={styles.divider} />
      <Action
        icon="Mix"
        caption
        active={local.mix}
        press={() => send({ mix: true })}
      />
      <View style={styles.divider} />
      <Action
        icon="Fade"
        caption
        active={!!local.fade}
        press={() => send({ fade: true })}
      />
    </View>
  );
}

/** Preview the gesture and hold the final value through delayed player snapshots. */
function useSliderPreview(confirmed: number, tolerance = 0) {
  const [preview, setPreview] = useState<{
    value: number;
    released?: number;
  }>();
  useEffect(() => {
    if (preview?.released === undefined) return;
    const delay = sliderDelay(
      confirmed,
      preview.value,
      tolerance,
      Date.now() - preview.released
    );
    const timer = setTimeout(() => setPreview(undefined), delay);
    return () => clearTimeout(timer);
  }, [preview, confirmed, tolerance]);
  return {
    value: preview?.value ?? confirmed,
    move: (value: number) => setPreview({ value }),
    release: (value: number) => setPreview({ value, released: Date.now() }),
    cancel: () => setPreview(undefined),
  };
}

/** Show the selected time during a drag, committing just one seek to the player. */
function SeekControl({ target, send }: { target: Device; send: Send }) {
  const preview = useSliderPreview(target.position, target.playing ? 1 : 0);
  return (
    <View>
      <View style={ui.row}>
        <Slider
          label="Seek"
          value={preview.value}
          max={target.duration}
          live={preview.move}
          cancel={preview.cancel}
          change={(seek) => {
            preview.release(seek);
            send({ seek });
          }}
        />
      </View>
      <View style={[ui.spread, { marginTop: -7 }]} pointerEvents="none">
        <Text style={ui.sub}>{time(preview.value)}</Text>
        <Text style={ui.sub}>{time(target.duration)}</Text>
      </View>
    </View>
  );
}

/** Keep the number and thumb together while the service or paired player catches up. */
function VolumeControl({ value, send }: { value: number; send: Send }) {
  const preview = useSliderPreview(value);
  const last = useRef({ value: -1, time: 0 });

  /** Throttle intermediate movements only. Release always sends the exact final value. */
  function adjust(volume: number, final = false) {
    if (final) preview.release(volume);
    else preview.move(volume);
    const now = Date.now();
    if (
      !final &&
      (volume === last.current.value || now - last.current.time < 65)
    )
      return;
    last.current = { value: volume, time: now };
    send({ volume });
  }

  return (
    <View style={[ui.row, { gap: 16 }]}>
      <Icon name="Volume" size={20} color={colors.soft} />
      <Slider
        label="App volume"
        value={preview.value}
        tint={colors.ink}
        live={adjust}
        cancel={preview.cancel}
        change={(n) => adjust(n, true)}
      />
      <Text style={styles.volume}>{preview.value}</Text>
    </View>
  );
}

/** Fit cover art to the available space. Allow scrolling with large text or a short viewport. */
export function Transport({
  pc,
  target,
  song,
  local,
  cover,
  scan,
  send,
}: {
  target: Device;
  pc: boolean;
  send: Send;
  song?: Track;
  local?: Snapshot;
  cover: Cover;
  scan: React.ReactNode;
}) {
  const [{ width, height }, setViewport] = useState({
    width: 320,
    height: 640,
  });
  const phone = pc ? undefined : local;
  const needsScan = !!phone && !phone.total;
  const [infoHeight, setInfoHeight] = useState(85);
  const gap = height < 620 ? 3 : 8;
  // Reserve the measured title and facts, including wrapped metadata on narrow screens.
  const controls = needsScan ? 44 : 52 + 68 + 40 + 46;
  const gaps = needsScan ? 2 : 5;
  const available = height - infoHeight - controls - gaps * gap - 12;
  const artSize = Math.max(120, Math.min(width, 460, available));
  const artist = needsScan
    ? "Scan the songs on your device to get started."
    : target.artist ||
      song?.artist ||
      (target.total === 1 ? "1 track" : target.total + " tracks");
  return (
    <ScrollView
      onLayout={(e) => setViewport(e.nativeEvent.layout)}
      showsVerticalScrollIndicator={false}
      contentContainerStyle={{
        flexGrow: 1,
        justifyContent: "space-evenly",
        gap,
        paddingVertical: 5,
      }}
    >
      <Image
        key={cover.key}
        resizeMethod={pc ? "scale" : "resize"}
        source={cover.source}
        onError={cover.fail}
        style={[styles.cover, { width: artSize, height: artSize }]}
      />
      <View
        style={{ gap: 3 }}
        onLayout={(e) => setInfoHeight(e.nativeEvent.layout.height)}
      >
        <Text numberOfLines={2} style={ui.heading}>
          {target.title ||
            (needsScan ? "Find your music" : "No track selected")}
        </Text>
        <View style={ui.spread}>
          <Text style={[styles.artist, ui.flex]} numberOfLines={1}>
            {artist}
          </Text>
          <Tempo bpm={target.bpm} />
        </View>
        <Facts local={target} />
        {phone?.buffering && <Text style={ui.tag}>BUFFERING</Text>}
        {!!phone?.incoming && (
          <View style={ui.spread}>
            <Text style={[ui.tag, ui.flex]} numberOfLines={1}>
              MIX → {phone.incoming}
            </Text>
            <Tempo bpm={phone.incomingBpm} />
          </View>
        )}
      </View>
      {needsScan ? (
        scan
      ) : (
        <>
          <SeekControl
            key={String(pc) + "/" + target.revision}
            target={target}
            send={send}
          />
          <PlaybackRow target={target} send={send} />
          <VolumeControl
            key={String(pc) + "/" + target.revision}
            value={target.volume}
            send={send}
          />
          <Effects local={target} send={send} />
        </>
      )}
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  cover: {
    alignSelf: "center",
    borderRadius: 20,
    backgroundColor: colors.panel,
  },
  artist: { fontSize: 16, color: "#cedbd6" },
  facts: {
    flexDirection: "row",
    alignItems: "center",
    flexWrap: "wrap",
    columnGap: 10,
    rowGap: 4,
    marginTop: 5,
  },
  fact: { fontSize: 12, color: "#c4d4cf", fontWeight: "500" },
  badge: {
    flexDirection: "row",
    alignItems: "center",
    gap: 4,
    backgroundColor: "#80eda01a",
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: 6,
  },
  action: {
    minWidth: 46,
    minHeight: 46,
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 6,
  },
  primary: {
    width: 68,
    height: 68,
    borderRadius: 34,
    backgroundColor: colors.green,
  },
  dot: {
    position: "absolute",
    bottom: 0,
    width: 4,
    height: 4,
    borderRadius: 2,
    backgroundColor: colors.green,
  },
  effects: {
    flexDirection: "row",
    alignItems: "center",
    borderRadius: 16,
    backgroundColor: "#e9fff50d",
  },
  divider: { height: 16, width: 1, backgroundColor: "#ffffff24" },
  volume: {
    color: colors.soft,
    width: 26,
    textAlign: "right",
    fontVariant: ["tabular-nums"],
  },
});
