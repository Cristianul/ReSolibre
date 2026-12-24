import React, { useEffect, useRef, useState } from "react";
import { Pressable, ScrollView, Text, TextInput, View } from "react-native";
import { Icon } from "./Icon";
import { Button, colors, ui } from "./Controls";
import { allowed, request } from "./api";
import { type Browse, type Intent, type ServicePage, time } from "./model";

const sections = [
  "Artists",
  "Albums",
  "Songs",
  "Playlists",
  "Favorites",
  "Recent",
];

type DirectPage = ServicePage & { pendingImport?: number };

type Props = {
  pc: boolean;
  remote?: ServicePage;
  send: (action: Intent) => void;
  player: () => void;
  library: () => void;
};

/** One responsive catalog for local Android playback and paired desktop navigation. */
export function Jellyfin({ pc, remote, send, player, library }: Props) {
  const [direct, setDirect] = useState<DirectPage>();
  const [address, setAddress] = useState("");
  const [user, setUser] = useState("");
  const [password, setPassword] = useState("");
  const [panel, setPanel] = useState<"menu" | "search">();
  const [search, setSearch] = useState("");
  const [error, setError] = useState("");
  const [waiting, setWaiting] = useState(!pc);
  const mounted = useRef(true);
  const page = pc ? remote : direct;
  const busy = waiting || !!page?.busy;
  const list = useRef<React.ComponentRef<typeof ScrollView>>(null);

  /** Never forward login inputs to a device link or retain them in navigation state. */
  async function local(data: object, play = false) {
    setWaiting(true);
    setError("");
    try {
      if ("address" in data) {
        setPassword("");
        await allowed(true, true);
      }
      const result = await request<DirectPage>("jellyfin", data);
      if (!result) throw Error();
      if (!mounted.current) return;
      setDirect(result.page ? result : undefined);
      if (result.pendingImport) {
        list.current?.scrollTo({ y: 0, animated: false });
      } else if (play) player();
      else if (
        ("intent" in data && data.intent === "add") ||
        ("decision" in data && data.decision !== "cancel")
      )
        library();
    } catch {
      setError(
        "Jellyfin unavailable. Check the address, login and network access."
      );
      const restored = await request<ServicePage>("jellyfin").catch(() => null);
      if (restored?.page) setDirect(restored);
    } finally {
      setWaiting(false);
    }
  }

  useEffect(() => {
    mounted.current = true;
    if (!pc) local({});
    return () => {
      mounted.current = false;
    };
  }, []);
  useEffect(() => {
    setPanel(undefined);
    list.current?.scrollTo({ y: 0, animated: false });
  }, [page?.page]);

  /** Attach the exact displayed page so old gestures cannot target a newer row. */
  function browse(intent: Browse, play = false) {
    if (!page || busy) return;
    setPanel(undefined);
    if (pc) {
      send({ service: { page: page.page, intent } });
      if (play) player();
    } else local({ page: page.page, intent }, play);
  }

  /** Keep local Library decisions out of paired navigation intents. */
  function decide(decision: "add" | "replace" | "cancel") {
    if (busy || pc || !direct?.pendingImport) return;
    local({ decision, pendingImport: direct.pendingImport });
  }

  const field = {
    style: ui.field,
    placeholderTextColor: colors.soft,
    autoCorrect: false,
    autoCapitalize: "none" as const,
  };
  const end = page ? page.offset + page.rows.length : 0;
  return (
    <ScrollView
      ref={list}
      style={{ flex: 1 }}
      keyboardShouldPersistTaps="handled"
      contentContainerStyle={{
        gap: page && !direct?.pendingImport ? 4 : 12,
        paddingBottom: 16,
      }}
    >
      {(!page || !!direct?.pendingImport) && (
        <View style={ui.spread}>
          <Text style={ui.heading}>Jellyfin</Text>
          <Text style={ui.tag}>{pc ? "REMOTE · PC" : "ON PHONE"}</Text>
        </View>
      )}
      {!!error && <Text style={ui.text}>{error}</Text>}
      {!pc && direct?.pendingImport ? (
        <>
          <Text style={ui.heading}>Import into Library</Text>
          <Text style={ui.text}>
            Replace all removes the current Library entries. Music files stay on
            your device.
          </Text>
          <Button
            text="Add"
            active
            disabled={busy}
            press={() => decide("add")}
          />
          <Button
            text="Replace all"
            disabled={busy}
            press={() => decide("replace")}
          />
          <Button
            text="Cancel"
            disabled={busy}
            press={() => decide("cancel")}
          />
        </>
      ) : !page ? (
        pc ? (
          <Text style={ui.sub}>
            Saved Jellyfin logins connect automatically. If the catalog stays
            empty, open Jellyfin on the paired PC and sign in.
          </Text>
        ) : waiting ? (
          <Text style={ui.sub}>Connecting…</Text>
        ) : (
          <>
            <Text style={ui.sub}>Server address · HTTPS by default</Text>
            <TextInput
              {...field}
              accessibilityLabel="Server address"
              autoComplete="off"
              importantForAutofill="no"
              keyboardType="url"
              maxLength={512}
              placeholder="https://music.example.com"
              value={address}
              onChangeText={setAddress}
            />
            <Text style={ui.sub}>
              Use :port for a custom port. HTTP is limited to private networks
              and sends your login unencrypted.
            </Text>
            <TextInput
              {...field}
              accessibilityLabel="Username"
              autoComplete="username"
              importantForAutofill="yes"
              placeholder="Username"
              maxLength={256}
              value={user}
              onChangeText={setUser}
            />
            <TextInput
              {...field}
              accessibilityLabel="Password"
              placeholder="Password"
              secureTextEntry
              autoComplete="current-password"
              importantForAutofill="yes"
              maxLength={1024}
              value={password}
              onChangeText={setPassword}
            />
            <Button
              text="Connect"
              active
              disabled={!address.trim() || !user.trim()}
              press={() =>
                local({
                  address: /^https?:\/\//i.test(address.trim())
                    ? address.trim()
                    : "https://" + address.trim(),
                  user: user.trim(),
                  password,
                })
              }
            />
          </>
        )
      ) : (
        <>
          <View style={[ui.row, { gap: 2, minHeight: 54 }]}>
            {page.back && (
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="Back"
                disabled={busy}
                onPress={() => browse("back")}
                style={[
                  ui.button,
                  { width: 44, backgroundColor: "transparent" },
                ]}
              >
                <View style={{ transform: [{ rotate: "90deg" }] }}>
                  <Icon name="Chevron" />
                </View>
              </Pressable>
            )}
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={`Jellyfin menu, ${page.heading}`}
              accessibilityState={{ expanded: panel === "menu" }}
              onPress={() => setPanel(panel === "menu" ? undefined : "menu")}
              style={[ui.flex, { minHeight: 48, justifyContent: "center" }]}
            >
              <View style={[ui.row, { gap: 4 }]}>
                <Text
                  numberOfLines={1}
                  style={[ui.heading, { fontSize: 21, flexShrink: 1 }]}
                >
                  {page.heading || "Jellyfin"}
                </Text>
                <View
                  style={{
                    transform: [
                      { rotate: panel === "menu" ? "180deg" : "0deg" },
                    ],
                  }}
                >
                  <Icon name="Chevron" size={18} color={colors.green} />
                </View>
              </View>
              <Text numberOfLines={1} style={ui.sub}>
                {pc ? "Desktop" : "Phone"} · {page.libraries[page.library]}
              </Text>
            </Pressable>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Toggle search"
              accessibilityState={{ expanded: panel === "search" }}
              onPress={() =>
                setPanel(panel === "search" ? undefined : "search")
              }
              style={[ui.button, { width: 44, backgroundColor: "transparent" }]}
            >
              <Icon
                name="Search"
                size={21}
                color={panel === "search" ? colors.green : colors.ink}
              />
            </Pressable>
            {page.total > 0 && page.rows.length > 0 && (
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="Add to Library"
                accessibilityHint={
                  pc ? "Confirm imports on the PC" : "Includes all pages"
                }
                disabled={busy}
                onPress={() => browse("add")}
                style={({ pressed }) => [
                  ui.button,
                  { paddingHorizontal: 10, opacity: busy || pressed ? 0.5 : 1 },
                ]}
              >
                <Text style={[ui.text, { color: colors.green, fontSize: 14 }]}>
                  + Library
                </Text>
              </Pressable>
            )}
          </View>
          {panel === "menu" && (
            <View style={[ui.card, { padding: 10, gap: 4 }]}>
              {page.libraries.length > 1 && (
                <>
                  <Text style={ui.tag}>MUSIC LIBRARY</Text>
                  {page.libraries.map((name, i) => (
                    <Button
                      key={i}
                      text={name}
                      active={page.library === i}
                      disabled={busy}
                      press={() => browse({ library: i })}
                    />
                  ))}
                </>
              )}
              {sections.map((name, i) => (
                <Pressable
                  key={name}
                  accessibilityRole="button"
                  accessibilityLabel={name}
                  accessibilityState={{
                    selected: page.section === i,
                    disabled: busy,
                  }}
                  disabled={busy}
                  onPress={() => browse({ section: i })}
                  style={({ pressed }) => [
                    ui.row,
                    {
                      minHeight: 44,
                      borderRadius: 10,
                      paddingHorizontal: 12,
                      backgroundColor: pressed
                        ? colors.rail
                        : page.section === i
                        ? "#80eda01a"
                        : "transparent",
                    },
                  ]}
                >
                  <Text
                    style={[
                      ui.text,
                      page.section === i && { color: colors.green },
                    ]}
                  >
                    {name}
                  </Text>
                </Pressable>
              ))}
              <View
                style={[
                  ui.row,
                  {
                    flexWrap: "wrap",
                    borderTopWidth: 1,
                    borderColor: colors.rail,
                  },
                ]}
              >
                <Button
                  text="Reload"
                  disabled={busy}
                  press={() => browse("reload")}
                />
                <Button text="Library" label="Show Library" press={library} />
                {!pc && (
                  <Button
                    text="Disconnect"
                    disabled={busy}
                    press={() => {
                      setPanel(undefined);
                      local({ page: page.page, intent: "disconnect" });
                    }}
                  />
                )}
              </View>
              <Text style={ui.sub}>
                {pc
                  ? "Confirm imports on the PC."
                  : "Add to Library includes all pages."}
              </Text>
            </View>
          )}
          {panel === "search" && (
            <View style={ui.row}>
              <TextInput
                {...field}
                autoFocus
                style={[ui.field, { flex: 1, height: 44 }]}
                accessibilityLabel="Search Jellyfin"
                autoComplete="off"
                importantForAutofill="no"
                placeholder="Artists, albums and songs"
                maxLength={128}
                value={search}
                onChangeText={setSearch}
                returnKeyType="search"
                onSubmitEditing={() =>
                  search.trim() && browse({ search: search.trim() })
                }
              />
              <Button
                text="Search"
                disabled={busy || !search.trim()}
                press={() => browse({ search: search.trim() })}
              />
            </View>
          )}
          {busy ? (
            <Text style={ui.sub}>Loading…</Text>
          ) : page.failed ? (
            <Text style={ui.sub}>Could not load this page. Try Reload.</Text>
          ) : (
            page.rows.length === 0 && <Text style={ui.sub}>No results</Text>
          )}
          {panel !== "menu" &&
            page.rows.map((row, i) => (
              <Pressable
                key={i}
                accessibilityRole="button"
                accessibilityLabel={
                  (row.playable ? "Play " : "Open ") + row.title
                }
                disabled={busy || (!row.playable && !row.collection)}
                onPress={() => browse({ activate: i }, row.playable)}
                style={({ pressed }) => [
                  ui.row,
                  {
                    minHeight: 54,
                    paddingVertical: 6,
                    paddingHorizontal: 4,
                    borderBottomWidth: 1,
                    borderColor: colors.panel,
                    backgroundColor: pressed ? colors.rail : "transparent",
                  },
                ]}
              >
                <Icon
                  name={row.playable ? "Play" : "Player"}
                  color={row.playable ? colors.green : colors.soft}
                  size={19}
                />
                <View style={{ flex: 1 }}>
                  <Text numberOfLines={2} style={ui.text}>
                    {row.title}
                  </Text>
                  {!!row.detail && (
                    <Text numberOfLines={1} style={ui.sub}>
                      {row.detail}
                    </Text>
                  )}
                </View>
                {row.seconds > 0 && (
                  <Text style={ui.sub}>{time(row.seconds)}</Text>
                )}
              </Pressable>
            ))}
          {panel !== "menu" && page.total > page.rows.length && (
            <View style={ui.spread}>
              <Button
                text="Previous"
                disabled={busy || !page.offset}
                press={() => browse({ move: -1 })}
              />
              <Text style={[ui.sub, { flexShrink: 1 }]}>
                {page.offset + 1}–{end} / {page.total}
              </Text>
              <Button
                text="Next"
                disabled={busy || end >= page.total}
                press={() => browse({ move: 1 })}
              />
            </View>
          )}
        </>
      )}
    </ScrollView>
  );
}
