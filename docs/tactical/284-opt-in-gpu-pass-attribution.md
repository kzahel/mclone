# Tactical 284: Opt-in GPU pass attribution

Status: completed 2026-07-29

## Motivation

Tactical 283 reduced procedural-horizon geometry and submission cost, but the
fixed elevated Quest 3 view still reports about `9.5 ms` of app GPU time. CPU
preparation is no longer large enough to explain that result. The next useful
question is which existing GPU workloads consume the interval: exact terrain,
procedural-horizon terrain and vegetation, horizon compute preparation, sky,
actors, or UI.

The existing desktop timestamp-query helper is asynchronous and ring-buffered,
but ordinary window runs currently request and exercise timestamp queries.
XR does not expose the same attribution. Timestamp instrumentation is a debug
workload and must not silently become part of the product baseline.

## Contract

- Add one explicit `--gpu-timestamps` launch opt-in on supported native window,
  desktop OpenXR, and Android OpenXR paths.
- When the opt-in is absent:
  - do not request `TIMESTAMP_QUERY`;
  - do not allocate query, resolve, or readback buffers;
  - do not write or resolve timestamps;
  - do not map buffers or add timestamp-only queue submissions.
- When enabled, keep a bounded multi-frame query/readback ring. Poll mappings
  without waiting, drop a sample when every slot is occupied, and report
  submitted, resolved, pending, and dropped counts.
- Timestamp the boundaries of existing broad render and compute passes. Do not
  split the combined horizon ground/tree render pass merely to improve labels:
  on tiled mobile GPUs that split can itself change tile load/store behavior.
- Attribute at least sky, exact opaque/translucent terrain, procedural horizon,
  horizon refill compute, horizon prepared-vertex compute, actors, and UI where
  those passes are present.
- In dual-eye or array-per-eye XR, sum matching left/right pass labels into one
  frame sample. In multiview, record the single two-layer pass directly.
- Results are diagnostic attribution, not the product frame-time authority.
  Compare the Quest sums with `XR_META_performance_metrics` app GPU time and
  record any systematic unlabelled interval.

## Implementation sequence

1. Make the existing native-window timestamp path genuinely opt-in while
   preserving the explicit accounting calibration path.
2. Extend the shared query encoder with compute-pass timestamp writes and add
   stable procedural-horizon pass identities.
3. Thread the optional frame encoder through shared terrain-backdrop and XR
   render targets without introducing OpenXR ownership into shared scene code.
4. Add bounded asynchronous aggregation and machine-readable summaries.
5. Request the optional device feature only at device creation on desktop
   Vulkan/Metal OpenXR and Android Vulkan OpenXR.
6. Add explicit Steam Deck and Quest validation invocations.

## Validation gates

- Unit tests prove aggregation sums duplicate per-eye labels, ignores invalid
  queries, bounds retained samples, and resets without accepting already
  pending frames.
- CLI tests prove the flag is accepted and defaults off.
- Native checks cover changed shared crates and both native client adapters.
- An ordinary diagnostic run reports timestamp support as disabled and has no
  timestamp-query allocation log.
- An opt-in run reports asynchronous progress (`resolved > 0`) without a
  timestamp-readback wait.
- Steam Deck is useful for label coverage and driver sanity. Quest 3 is the
  deciding attribution lane because its tiled mobile GPU and OpenXR runtime are
  the performance target.
- Capture one ordinary and one instrumented run with the same fixed elevated
  pose. Instrumented numbers are not substituted for the ordinary baseline;
  the pair records the debug workload's observer effect.

## Deferred

- Pipeline statistics queries and vendor counters.
- Artificially splitting the procedural-horizon ground and proxy-tree pass.
- Always-on timestamp sampling.
- Treating the sum of labelled passes as interchangeable with runtime-reported
  app GPU time.

## Implementation record

The shared implementation now:

- requests `TIMESTAMP_QUERY` only when `--gpu-timestamps` is present;
- leaves ordinary window, headless, desktop OpenXR, and Android OpenXR device
  creation timestamp-free;
- retains the explicit synchronous calibration only in the standalone
  accounting smoke; live window and XR capture expose polling only;
- uses four query/readback slots with 64 queries per slot, non-blocking
  `Poll`, `map_async`, and a dropped-sample counter instead of waiting;
- sums duplicate per-eye labels into one frame total and retains at most 4,096
  samples per label;
- labels sky, exact opaque/translucent terrain, the combined procedural
  horizon, horizon refill/prepared compute, actors, and UI;
- emits machine-readable desktop XR JSON and bounded Android summary/pass
  markers; and
- exposes the horizon render and compute fields in opt-in native-window frame
  reports for the Steam Deck matrix.

The Quest validator forwards `--gpu-timestamps` explicitly. The Steam Deck
`perf-matrix-attribution` mode is the only Deck matrix that adds the flag.
Other matrix and product runs remain timestamp-free.

## Quest 3 result

The release APK used RD5, the production dual-per-eye overlap path,
`1680x1760` per eye, render scale 1, foveation off, prepared/indexed/batched
full `10/1` horizon, and the fixed elevated pose `(8,220,8)`, yaw 0. Each
12-second row began after a five-second settled/frozen-render gate.

| Row | Frames | App work avg | Thread CPU avg | Meta app GPU | Timestamp total avg | Horizon avg |
|---|---:|---:|---:|---:|---:|---:|
| timestamps off, trees | 726 | `16.404ms` | `7.368ms` | `10.548ms` | disabled | disabled |
| timestamps on, trees A | 743 | `15.986ms` | `7.707ms` | `9.915ms` | `9.787ms` | `9.294ms` |
| timestamps on, trees B | 725 | `16.388ms` | `7.718ms` | `9.930ms` | `10.151ms` | `9.619ms` |
| timestamps on, trees off | 848 | `13.951ms` | `4.635ms` | `9.815ms` | `9.461ms` | `8.952ms` |

The disabled row reports `requested=false`, `supported=false`, and zero
submitted, resolved, pending, dropped, measured, and retained samples. The
three enabled rows resolved all `1,100`, `1,082`, and `1,206` submitted
readbacks with zero pending, dropped, or invalid samples.

The two tree-enabled labelled totals differ from the Meta authority by
`-0.128ms` and `+0.221ms`; the trees-off total differs by `-0.354ms`.
That agreement is sufficient for attribution without promoting wgpu
timestamps over Meta. The timestamps-on row is not slower than its ordinary
control, but the single-run differences are normal device variance rather
than evidence of negative overhead.

In tree-enabled row A, the stable non-horizon labels are:

| Pass | Average | p95 |
|---|---:|---:|
| sky | `0.344ms` | `0.416ms` |
| exact opaque | `0.023ms` | `0.024ms` |
| exact translucent | `0.002ms` | `0.003ms` |
| actors (two visible) | `0.123ms` | `0.127ms` |
| procedural horizon | `9.294ms` | `10.497ms` |

The settled prepared-compute path normally dispatches nothing. One
post-reset dispatch measured `0.279ms` in row A and `0.281ms` in row B; it is
not a per-frame cost.

The procedural horizon is therefore about 95% of labelled GPU work. Disabling
proxy trees leaves terrain submission unchanged at 53 draws, 1,302,528
indices, and 223,925 logical vertices for the latest eye. Across the two
tree-enabled repeats, proxy trees add about `0.50ms` to the timestamped pass.
The approximately `8.95ms` ground-only pass is the binding GPU owner.

Trees expose a separate CPU opportunity. The two tree-enabled repeats average
`7.713ms` render-thread CPU versus `4.635ms` with trees off, even though the
settled tree product uses only three draws and uploads zero bytes. The current
per-eye path reconstructs the compacted instance byte vector and compares it
with the retained cache every frame. A follow-up should key the two bounded
eye products by committed vegetation/ownership generations and view
visibility, preparing them once per frame and reusing an unchanged product
without rematerializing its bytes.

## Rejected in-pass split

Quest advertises `TIMESTAMP_QUERY_INSIDE_PASSES`, so a temporary experiment
wrote markers immediately around ground draws and tree draws inside the
combined pass. It reported only about `0.0019ms` and `0.0014ms` while Meta
reported about `10.1ms`, and the corresponding labelled total collapsed to
about `0.5ms`. On this Vulkan/tiled path those command-stream markers do not
bracket deferred raster completion. The experiment and optional feature
request were removed. Whole render-pass beginning/end writes are the accepted
boundary.

## Next optimization

The next GPU experiment should reduce actual ground topology rather than
submission bookkeeping. The latest eye draws 53 copies of the 8,192-triangle
grid; stereo consequently approaches 0.87 million terrain triangles even
though indexing exposes only 223,925 logical vertices per eye. Prebuild a
small bounded ladder of seam-compatible index grids and select a coarser grid
for outer/projected-small levels. Measure `1x/2x/4x` cell strides at the same
fixed pose, with exact coverage and seam pixels held constant. Cost scaling
with this ladder will also distinguish geometry/raster setup from fragment
shading more safely than in-pass timestamps.

## Validation

- `cargo test -p mclone-render gpu_timestamp --lib`
- `cargo test -p mclone-native-client cli_`
- `pnpm native:accounting:smoke`
- `pnpm native:android-xr:apk`
- physical Quest 3 fixed-pose timestamp-off/on, trees-on repeat, and
  trees-off runs
- `pnpm steamdeck:status` attempted; the configured Deck at
  `192.168.1.125` was unreachable (`No route to host`), so no Deck result is
  claimed

Raw run summaries are in:

- `/tmp/mclone-quest-gpu-attribution-lod-off-v2.txt`
- `/tmp/mclone-quest-gpu-attribution-lod-on-v2.txt`
- `/tmp/mclone-quest-gpu-attribution-lod-trees-repeat.txt`
- `/tmp/mclone-quest-gpu-attribution-lod-no-trees.txt`
