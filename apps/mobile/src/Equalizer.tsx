import React from "react";
import { View, Text, ScrollView } from "react-native";
import { ui, Button, colors, Slider } from "./Controls";
import { type Intent, type Device } from "./model";
/** Apply ten gain bands and preamp to the explicitly selected player. */
export function Equalizer({
  pc,
  target,
  send,
}: {
  target: Device;
  pc: boolean;
  send: (intent: Intent) => void;
}) {
  const hz = [
    "31.25",
    "62.5",
    "125",
    "250",
    "500",
    "1k",
    "2k",
    "4k",
    "8k",
    "16k",
    "Pre",
  ];
  const spectrum = [
    "#ff995d",
    "#ff834b",
    "#ff645e",
    "#fc668b",
    "#ed5eba",
    "#bc81f7",
    "#908aff",
    "#58a4fa",
    "#4cceea",
    "#5ae3dc",
    colors.green,
  ];

  return (
    <ScrollView contentContainerStyle={{ gap: 6, paddingHorizontal: 4 }}>
      <View style={ui.spread}>
        <Text style={ui.heading}>Equalizer</Text>
        <Button
          active={target.enabled}
          text={target.enabled ? "EQ on" : "EQ off"}
          press={() => send({ enabled: !target.enabled })}
        />
      </View>
      <Text style={ui.sub}>
        10 bands · Manual preamp · {pc ? "Desktop" : "Phone"}
      </Text>
      {hz.map((label, i) => {
        const db = i === 10 ? target.preamp : target.bands[i];
        const limit = i === 10 ? 2 : 12;
        return (
          <View style={ui.row} key={label}>
            <Text style={[ui.text, { width: 52 }]}>{label}</Text>
            <Slider
              label={i === 10 ? "Preamp" : label + " Hz"}
              tint={spectrum[i]}
              min={-limit}
              max={limit}
              value={db}
              step={0.5}
              change={(v) =>
                send(i === 10 ? { preamp: v } : { band: { index: i, db: v } })
              }
            />
            <Text style={[ui.sub, { width: 48, textAlign: "right" }]}>
              {db > 0 ? "+" : ""}
              {db.toFixed(1)}
            </Text>
          </View>
        );
      })}
      <Text style={ui.sub}>
        Gain in dB. Lower the preamp if boosts cause clipping.
      </Text>
      {!pc && (
        <Button text="Reset to flat" press={() => send({ reset: true })} />
      )}
    </ScrollView>
  );
}
