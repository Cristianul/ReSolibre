import React, { useState } from "react";
import {
  Platform,
  View,
  Text,
  ScrollView,
  TextInput,
  Modal,
  Pressable,
} from "react-native";
import { ui, Button, colors } from "./Controls";
import { Icon } from "./Icon";
import { type Link } from "./model";

type Run = (op: string, data?: object) => Promise<void>;

/** Incoming consent appears over any screen. Dismissal cancels this specific request. */
export function Pairing({ link, run }: { link?: Link; run: Run }) {
  const status = link?.status || "";
  const pending = status.startsWith("Verifying ");
  if (!link || (!pending && !status.startsWith("Compare "))) return null;
  const device = link.device || "ReSolibre";
  /** Do not silently accept a dismissed request. */
  function decline() {
    run("stop");
  }
  return (
    <Modal transparent animationType="fade" onRequestClose={decline}>
      <View
        style={{
          flex: 1,
          justifyContent: "center",
          padding: 22,
          backgroundColor: "#030909ba",
        }}
      >
        <View style={ui.card}>
          <Text style={ui.heading}>
            {link.incoming
              ? device + " wants to connect"
              : "Connect to " + device}
          </Text>
          <Text style={ui.sub}>
            Check both codes. Confirm to remember this device and share both
            queues, artwork and playback controls.
          </Text>
          <Text style={[ui.heading, { color: colors.green, letterSpacing: 1 }]}>
            {status.slice(status.indexOf(" ") + 1)}
          </Text>
          {pending && <Text style={ui.sub}>Waiting for the other device…</Text>}
          <View style={ui.spread}>
            <Button
              text={link.incoming ? "Decline" : "Cancel"}
              press={decline}
            />
            <Button
              active
              disabled={pending}
              text="Confirm"
              press={() => run("confirm", { value: status })}
            />
          </View>
        </View>
      </View>
    </Modal>
  );
}

/** Pair in either direction and choose which session supplies the regular player. */
export function Devices({
  link,
  pc,
  selectDevice,
  run,
}: {
  link?: Link;
  pc: boolean;
  selectDevice: (desktop: boolean) => void;
  run: Run;
}) {
  const [address, setAddress] = useState("");
  const [adding, setAdding] = useState(false);
  const waiting = link?.status === "Connecting";
  const suggestions = link?.suggestions ?? [];
  const notice = link?.notice || link?.warning;

  /** Store only a validated local address. Pairing is always a separate user action. */
  function addAddress() {
    if (!address.trim()) return;
    run("addDevice", { value: address.trim() });
    setAddress("");
    setAdding(false);
  }

  return (
    <ScrollView
      keyboardShouldPersistTaps="handled"
      contentContainerStyle={{ gap: 14, paddingBottom: 16 }}
    >
      <View style={ui.spread}>
        <Text style={ui.heading}>Devices</Text>
        {!link?.peer && !waiting && (
          <Button
            text={adding ? "Cancel" : "＋"}
            label={adding ? "Cancel" : "Add by IP"}
            press={() => setAdding(!adding)}
          />
        )}
      </View>
      {link?.peer || (pc && Platform.OS !== "ios") ? (
        <View style={ui.card}>
          <Text style={ui.tag}>PLAYBACK DEVICE</Text>
          {Platform.OS !== "ios" && (
            <Button
              text="This phone"
              active={!pc}
              press={() => selectDevice(false)}
            />
          )}
          {link?.peer && (
            <Button
              text={link.device || "Desktop"}
              active={pc}
              press={() => selectDevice(true)}
            />
          )}
          <Text style={ui.sub}>
            {Platform.OS === "ios"
              ? "Select the PC to control its player. Allow notifications for background controls."
              : "Player, Library and EQ follow your selection."}
          </Text>
        </View>
      ) : null}
      {!link?.peer && !waiting && (
        <>
          {adding && (
            <View style={ui.row}>
              <TextInput
                style={[ui.field, ui.flex]}
                accessibilityLabel="PC address"
                value={address}
                onChangeText={setAddress}
                keyboardType="decimal-pad"
                autoFocus
                maxLength={15}
                autoCorrect={false}
                placeholder="PC IPv4 address"
                placeholderTextColor={colors.soft}
                onSubmitEditing={addAddress}
              />
              <Button
                text="Add"
                active
                disabled={!address.trim()}
                press={addAddress}
              />
            </View>
          )}
          <Text style={ui.tag}>SUGGESTED</Text>
          {suggestions.map((row) => (
            <Pressable
              key={row.address}
              accessibilityRole="button"
              accessibilityLabel={row.name + " " + row.address}
              onPress={() => run("join", { value: row.address })}
              style={({ pressed }) => [
                ui.card,
                ui.row,
                { opacity: pressed ? 0.6 : 1 },
              ]}
            >
              <Icon name="Desktop" size={26} color={colors.green} />
              <View style={ui.flex}>
                <Text numberOfLines={1} style={ui.text}>
                  {row.name}
                </Text>
                <Text style={ui.sub}>{row.address}</Text>
              </View>
              <Text style={ui.sub}>Connect</Text>
            </Pressable>
          ))}
          {!suggestions.length && (
            <View style={ui.card}>
              <Text style={ui.text}>
                {link?.discovering ? "Looking for PCs…" : "Discovery is off"}
              </Text>
              <Text style={ui.sub}>
                Open Devices on your PC on the same Wi-Fi, or use + to add its
                IP.
                {Platform.OS === "android"
                  ? " For configured USB, add 127.0.0.1."
                  : ""}
              </Text>
            </View>
          )}
          {!!notice && (
            <Text style={[ui.sub, { color: colors.warn }]}>{notice}</Text>
          )}
          <View style={ui.spread}>
            <View style={ui.flex}>
              <Text style={ui.text}>This phone</Text>
              {!!link?.address && <Text style={ui.sub}>{link.address}</Text>}
            </View>
            <Button
              text={link?.discovering ? "Discovery on" : "Discovery off"}
              active={link?.discovering}
              press={() => run(link?.discovering ? "disable" : "discover")}
            />
          </View>
        </>
      )}
      {!waiting && link && (
        <View style={ui.spread}>
          <Text style={[ui.flex, ui.sub]}>
            {link.storage || "Remembered devices · " + link.pairings}
          </Text>
          {(!!link.peer || link.pairings > 0 || !!link.storage) && (
            <Button
              text={link.peer ? "Forget device" : "Forget all"}
              press={() => {
                selectDevice(false);
                run(link.peer ? "forget" : "forgetAll");
              }}
            />
          )}
        </View>
      )}
      {waiting && <Text style={ui.text}>Connecting…</Text>}
      {(!!link?.peer || waiting) && (
        <Button
          text={waiting ? "Cancel" : "Disconnect"}
          press={() => run("stop")}
        />
      )}
    </ScrollView>
  );
}
