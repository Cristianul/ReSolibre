import React, { useState } from "react";
import {
  Image,
  StyleSheet,
  View,
  type ImageSourcePropType,
} from "react-native";

export type Cover = {
  source: ImageSourcePropType;
  key: string;
  fail: () => void;
};

/** Use one album identity and fallback for both layers, and retry after a scan. */
export function useCover(
  album: string | undefined,
  version: number,
  peerImage?: string
): Cover {
  const identity = album ? version + "/" + album : "";
  const [failed, setFailed] = useState("");
  if (
    peerImage?.startsWith("data:image/png;base64,") &&
    peerImage.length < 2 * 1024 * 1024
  ) {
    return { source: { uri: peerImage }, key: "peer", fail: () => {} };
  }
  if (!identity || identity === failed) {
    return {
      source: require("../assets/forest.jpg"),
      key: "forest",
      fail: () => {},
    };
  }
  return {
    key: identity,
    source: { uri: "content://media/external/audio/albumart/" + album },
    fail: () => setFailed(identity),
  };
}

/** Fill the player behind its safe areas and maintain contrast over bright covers. */
export function Backdrop({ cover }: { cover: Cover }) {
  return (
    <View pointerEvents="none" style={StyleSheet.absoluteFill}>
      <Image
        key={cover.key}
        accessible={false}
        source={cover.source}
        resizeMethod="resize"
        blurRadius={32}
        resizeMode="stretch"
        fadeDuration={0}
        style={StyleSheet.absoluteFill}
      />
      <View
        style={[
          StyleSheet.absoluteFill,
          {
            backgroundColor: "rgba(5,11,14,0.44)",
            experimental_backgroundImage:
              "linear-gradient(to bottom, rgba(5,11,14,0.16) 0%, rgba(5,11,14,0.02) 38%, rgba(5,11,14,0.36) 54%, rgba(5,11,14,0.20) 79%, rgba(5,11,14,0.76) 100%)",
          },
        ]}
      />
    </View>
  );
}
