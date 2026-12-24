import test from "node:test";
import assert from "node:assert/strict";
import {
  sliderDelay,
  libraryOffset,
  search,
  scale,
  time,
  remote,
  toggle,
  details,
} from "../src/model.ts";

test("search preserves queue offsets and accepts duplicate titles and Unicode", () => {
  const rows = ["Different", "Mâine", "Mâine"].map((title, i) => ({
    title,
    artist: "Artist " + i,
    id: String(i),
  }));
  assert.deepEqual(
    search(rows, "  MÂINE ").map((row) => row.index),
    [1, 2]
  );
  assert.deepEqual(
    search(rows, "artist 2").map((row) => row.index),
    [2]
  );
  assert.deepEqual(search(rows, "unknown"), []);
});
test("remote controls retain observed revision and reject local-only settings", () => {
  assert.deepEqual(JSON.parse(remote(3, 7, { next: true })), [3, 7, "next"]);
  assert.deepEqual(JSON.parse(remote(3, 8, { play: false })), [
    3,
    8,
    { play: false },
  ]);
  assert.throws(() => remote(3, 7, { reset: true }));
  assert.deepEqual(JSON.parse(remote(3, 7, { mix: true })), [3, 7, "mix"]);
});
test("gain sliders clamp drags and round to half-decibels", () => {
  assert.equal(scale(-1, -12, 12, 0.5), -12);
  assert.equal(scale(0.52, -12, 12, 0.5), 0.5);
  assert.equal(scale(1.1, -2, 2, 0.5), 2);
  assert.equal(time(3601), "60:01");
});
test("toggling multiple rows preserves the prior selection value", () => {
  const a = toggle([], 3);
  const both = toggle(a, 7);
  assert.deepEqual(a, [3]);
  assert.deepEqual(toggle(both, 3), [7]);
  assert.deepEqual(toggle(a, 3), []);
});
test("stream labels use only available source measurements", () => {
  assert.deepEqual(details(), []);
  assert.deepEqual(
    details({
      codec: "FLAC",
      lossless: true,
      depth: 24,
      channels: 2,
      rate: 44100,
    }),
    ["FLAC", "24-bit", "44.1 kHz", "Stereo"]
  );
  assert.deepEqual(
    details({
      codec: "MP3",
      lossless: false,
      kbps: 192,
      channels: 1,
      rate: 48000,
    }),
    ["MP3", "192 kbps", "48 kHz", "Mono"]
  );
  assert.deepEqual(details({ codec: "Unknown codec", channels: 6 }), [
    "Unknown codec",
    "6 ch",
  ]);
});

test("a delayed value cannot undo a release, a rejected edit eventually expires", () => {
  assert.equal(sliderDelay(12, 75, 0, 320), 1680);
  assert.equal(sliderDelay(75, 75, 0, 10), 390);
  assert.equal(sliderDelay(12, 75, 0, 2000), 0);
  assert.equal(sliderDelay(101, 100, 1, 700), 0);
  assert.equal(sliderDelay(74, 75, 0, 700), 1300);
});

test("Library centers a loaded occurrence and waits for missing desktop pages", () => {
  assert.equal(libraryOffset(1821, 200, 400, 66), undefined);
  assert.equal(libraryOffset(1821, 4500, 400, 66), 1821.5 * 66 - 200);
  assert.equal(libraryOffset(null, 300, 400, 66), undefined);
  assert.equal(libraryOffset(-1, 300, 400, 66), undefined);
  assert.equal(libraryOffset(3, 10, 0, 66), undefined);
  assert.equal(libraryOffset(0, 50000, 400, 66), 0);
  assert.equal(libraryOffset(49999, 50000, 400, 66), 50000 * 66 - 400);
  assert.equal(libraryOffset(1, 2, 400, 66), 0);
});

test("remote Jellyfin uses the observed page and row with no source address", () => {
  const service = { page: 27, intent: { activate: 3 } };
  assert.deepEqual(JSON.parse(remote(3, 7, { service })), [3, 7, { service }]);
});
