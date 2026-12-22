# Desktop resource investigation

Read with profile `desktop-resources`. Measurements below are local observations
on 2026-11-06, not release/performance acceptance. Budgets remain 200 MiB desktop
and 100 MiB audio. No increase or analysis-policy change is approved by this report.

## Environment and method

Linux x86_64, AMD Radeon 8060S integrated GPU, accelerated Mesa 26.2.4 OpenGL,
Slint 1.18.1/FemtoVG, libmpv 0.41, current development build. Production idle
measurements launch only the explicit newly built player in a temporary empty
XDG profile, at X11 scale 1, sample `/proc/<child>/smaps_rollup` and CPU ticks once
per second for six seconds, then terminate/reap that owned child. Software mode
adds `LIBGL_ALWAYS_SOFTWARE=1`; native Wayland uses `--native-display`.

RSS counts all resident process pages, including shared executable/library pages.
PSS divides shared pages among processes; it is a useful attribution estimate,
not a replacement for the approved RSS budget. Anonymous memory includes private
working buffers. Neither number includes all compositor/GPU memory. Mapping
categories identify resident code/data; they do not attribute anonymous allocations
to a particular library. Private original paths/tags are never reported.

## Production idle observations

Player, open EQ and empty Library, no playback:

| Renderer/backend | Settled RSS | Settled PSS | Anonymous | CPU after first second |
| --- | ---: | ---: | ---: | ---: |
| GPU, X11 | 203.0 MiB | 121.2 MiB | 51.2 MiB | 2.6% of one core |
| Software, X11 | 299.8 MiB | 219.8 MiB | 129.6 MiB | 18.8% including initialization |
| GPU, Wayland | 191.5 MiB | 106.6 MiB | 43.7 MiB | 1.6% of one core |

The software run settles near 2% CPU after its first three seconds. Its extra
~97 MiB compared with accelerated X11 is mostly anonymous memory (+78 MiB), with
another ~16 MiB resident in graphics-library mappings. Accelerated X11 has ~51 MiB
graphics mappings, ~53 MiB executable mappings, ~35 MiB unnamed/heap mappings,
~3.5 MiB audio-library mappings and ~61 MiB other mappings. This explains why the
old virtual/software observations must be distinguished from GPU playback.
The X11 result is still slightly above the unchanged 200 MiB RSS budget.

## Controlled playback/analysis observations

`resource_tests::native_resource_probe` uses production hosts/controller/session,
a fresh private cache, one generated 120-second 44.1 kHz stereo WAV (two queue
occurrences) and silent native output. It changes one workload at a time and
prints measurements once per second. This is a test executable, so compare its
own stages; its initial mapped test code differs from the production binary.

| Workload | Highest sampled RSS | Final RSS | Final PSS |
| --- | ---: | ---: | ---: |
| Player, EQ collapsed | 196.7 MiB | 196.7 MiB | 85.4 MiB |
| EQ expanded | 197.5 MiB | 197.5 MiB | 86.9 MiB |
| Library visible | 202.1 MiB | 202.1 MiB | 120.2 MiB |
| Playback with first automatic full analysis | 582.8 MiB | 256.9 MiB | 170.9 MiB |
| Completed diagnostics window | 260.2 MiB | 260.2 MiB | 174.0 MiB |
| Confirmed MIX overlap | 277.0 MiB | 277.0 MiB | 189.4 MiB |
| Stop, diagnostics closed | 262.2 MiB | 262.2 MiB | 174.6 MiB |
| Minimized | 262.2 MiB | 262.2 MiB | 174.6 MiB |

The playback/analysis interval averages ~70% of one core (initialization included),
with ~25% during completed diagnostics/playback, ~30% in MIX and ~6.5% after Stop
in this development test. These figures include UI and probe work; the generated
fixture, null output and single run do not establish device CPU or underruns.
One-second sampling can miss higher transient peaks and child-helper memory.
A second fresh-process run additionally reads kernel `VmHWM`: it recorded **612.3 MiB**
maximum RSS during automatic full analysis and returned to 261.8 MiB after Stop.
That high-water mark includes peaks between samples; it is not an idle footprint.

At the analysis peak, anonymous memory rises to ~391 MiB, while graphics mappings
stay at ~50 MiB. After inference it returns near 65 MiB. The embedded lossy-source
stage is the primary investigation target: `Excerpts::score` lazily constructs a
`lossprint::Scanner`; the pinned dependency loads/optimizes an ONNX graph through
tract and allocates inference tensors. One scanner serves the bounded excerpts of
one job and is dropped with that job. The app can run this full stage automatically
for current/MIX-next tracks. This matches the earlier ~570 MiB detector observation
in [lossy-source evidence](../architecture/features/lossy-source-detection.md).

This is strong stage/source evidence, not a heap-allocation trace distinguishing
model initialization from individual inference operations. Falling memory after
completion does not prove absence of leaks across repeated sessions. The remaining
post-analysis delta also includes newly resident executable/model pages and caches.

## Reproduction and next investigation

Use the [native environment](../development/native-environment.md), then run alone:

```sh
MALLOC_MMAP_THRESHOLD_=65536 cargo test -p resolibre-desktop --locked --offline \
  resource_tests::native_resource_probe -- --exact --ignored --nocapture
```

The probe writes only generated music/private cache in an owned temporary directory,
uses no user profile/network/system-mix capture, stops workers and cleans up.
Do not run concurrent builds/resource probes when comparing CPU. Raw observations
remain ignored local output, not committed machine/private-state artifacts.

Next, compare repeated fresh/cached analyses in Release and profile tract graph
initialization versus inference. Evaluate reducing the model's peak working set
before changing cache retention. Moving provenance detection from automatic work
to explicit demand would change accepted behavior and needs a product decision;
this investigation does not silently make that change. Measure physical output,
helper/compositor/GPU resources and repeated warm/cold workloads separately.
