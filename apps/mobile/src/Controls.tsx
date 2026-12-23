import React, { useRef, useState } from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";
import { scale } from "./model";

export const colors = {
  bg: "#0d1314",
  panel: "#192123",
  rail: "#344245",
  ink: "#f0f6f2",
  soft: "#a4b9b3",
  green: "#80eda0",
  warn: "#ffb490",
};
export const ui = StyleSheet.create({
  row: { flexDirection: "row", alignItems: "center", gap: 9 },
  spread: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 8,
  },
  text: { fontSize: 15, color: colors.ink, fontWeight: "600" },
  sub: { fontSize: 13, color: colors.soft, lineHeight: 19 },
  heading: {
    fontSize: 25,
    color: colors.ink,
    fontWeight: "700",
    letterSpacing: -0.6,
  },
  tag: {
    fontSize: 11,
    color: colors.green,
    fontWeight: "800",
    letterSpacing: 1.6,
  },
  button: {
    backgroundColor: colors.panel,
    borderRadius: 16,
    alignItems: "center",
    justifyContent: "center",
    minHeight: 44,
    paddingHorizontal: 9,
  },
  field: {
    backgroundColor: colors.panel,
    color: colors.ink,
    borderRadius: 14,
    paddingHorizontal: 16,
    height: 50,
    fontSize: 16,
  },
  card: {
    padding: 16,
    backgroundColor: colors.panel,
    borderRadius: 18,
    gap: 12,
  },
  flex: { flex: 1 },
});

/** A single accessible action style across transport, device and library views. */
export function Button({
  text,
  press,
  active = false,
  label = text,
  disabled = false,
}: {
  text: string;
  press: () => void;
  active?: boolean;
  label?: string;
  disabled?: boolean;
}) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      disabled={disabled}
      accessibilityState={{ disabled, selected: active }}
      onPress={press}
      style={({ pressed }) => [
        ui.button,
        active && { backgroundColor: colors.green },
        { opacity: disabled ? 0.38 : pressed ? 0.64 : 1 },
      ]}
    >
      <Text
        style={{
          color: active ? colors.bg : colors.ink,
          fontWeight: "700",
          fontSize: 14,
        }}
      >
        {text}
      </Text>
    </Pressable>
  );
}

/** Preview a captured drag locally. Only live controls receive intermediate values. */
export function Slider({
  value,
  min = 0,
  max = 100,
  step = 1,
  label,
  change,
  live,
  cancel,
  tint = colors.green,
}: {
  value: number;
  min?: number;
  max?: number;
  step?: number;
  label: string;
  change: (n: number) => void;
  live?: (n: number) => void;
  cancel?: () => void;
  tint?: string;
}) {
  const [width, setWidth] = useState(1);
  const [draft, setDraft] = useState<number>();
  const origin = useRef(0);
  const current = draft ?? value;
  const radius = 7.5;
  /** Align the touch range with both ends of the fully visible thumb. */
  function at(x: number) {
    const travel = Math.max(1, width - 2 * radius);
    return scale((x - radius) / travel, min, max, step);
  }
  const fraction = Math.max(0, Math.min(1, (current - min) / (max - min || 1)));
  return (
    <View
      style={{
        height: 40,
        paddingHorizontal: radius,
        justifyContent: "center",
        flex: 1,
        minWidth: 48,
      }}
      accessible
      accessibilityRole="adjustable"
      accessibilityLabel={label}
      accessibilityValue={{ min, max, now: current }}
      accessibilityActions={[{ name: "increment" }, { name: "decrement" }]}
      onAccessibilityAction={(e) =>
        change(
          Math.max(
            min,
            Math.min(
              max,
              current +
                (e.nativeEvent.actionName === "increment" ? step : -step)
            )
          )
        )
      }
      onLayout={(e) => setWidth(e.nativeEvent.layout.width)}
      onStartShouldSetResponder={() => max > min}
      onResponderGrant={({ nativeEvent }) => {
        origin.current = nativeEvent.pageX - nativeEvent.locationX;
        const next = at(nativeEvent.locationX);
        setDraft(next);
        live?.(next);
      }}
      onResponderMove={({ nativeEvent }) => {
        const next = at(nativeEvent.pageX - origin.current);
        setDraft(next);
        live?.(next);
      }}
      onResponderTerminationRequest={() => false}
      onResponderTerminate={() => {
        setDraft(undefined);
        cancel?.();
      }}
      onResponderRelease={(e) => {
        setDraft(undefined);
        change(at(e.nativeEvent.pageX - origin.current));
      }}
    >
      <View
        pointerEvents="none"
        style={{ height: 5, borderRadius: 4, backgroundColor: colors.rail }}
      >
        <View
          style={{
            height: 5,
            borderRadius: 4,
            width: (fraction * 100 + "%") as `${number}%`,
            backgroundColor: tint,
          }}
        />
        <View
          style={{
            position: "absolute",
            top: -5,
            left: (fraction * 100 + "%") as `${number}%`,
            marginLeft: -radius,
            width: radius * 2,
            height: radius * 2,
            borderRadius: 8,
            backgroundColor: colors.ink,
          }}
        />
      </View>
    </View>
  );
}
