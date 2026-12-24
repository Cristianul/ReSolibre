import React from "react";
import { Image } from "react-native";
import { colors } from "./Controls";

const icons = {
  Search: require("../assets/icons/search.png"),
  Chevron: require("../assets/icons/chevron-down.png"),
  Player: require("../assets/icons/disc-3.png"),
  Library: require("../assets/icons/list-music.png"),
  Jellyfin: require("../assets/icons/chart-no-axes-column-decreasing.png"),
  EQ: require("../assets/icons/sliders-vertical.png"),
  Devices: require("../assets/icons/monitor-smartphone.png"),
  Desktop: require("../assets/icons/monitor.png"),
  Phone: require("../assets/icons/smartphone.png"),
  Shuffle: require("../assets/icons/shuffle.png"),
  Previous: require("../assets/icons/skip-back.png"),
  Next: require("../assets/icons/skip-forward.png"),
  Repeat: require("../assets/icons/repeat.png"),
  RepeatOne: require("../assets/icons/repeat-1.png"),
  Play: require("../assets/icons/play.png"),
  Pause: require("../assets/icons/pause.png"),
  Trim: require("../assets/icons/scissors.png"),
  Mix: require("../assets/icons/blend.png"),
  Fade: require("../assets/icons/chart-no-axes-column-decreasing.png"),
  Tempo: require("../assets/icons/activity.png"),
  Volume: require("../assets/icons/volume-2.png"),
  Lossless: require("../assets/icons/lossless.png"),
};
export type IconName = keyof typeof icons;

/** Tint bundled Lucide masks at the display size. The parent owns the accessible name. */
export function Icon({
  name,
  size = 22,
  color = colors.ink,
}: {
  name: IconName;
  size?: number;
  color?: string;
}) {
  return (
    <Image
      accessible={false}
      source={icons[name]}
      fadeDuration={0}
      style={{ width: size, height: size, tintColor: color }}
    />
  );
}
