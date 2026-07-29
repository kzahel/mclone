# Tactical 285: Procedural-horizon adaptive topology

Status: completed 2026-07-29

## Motivation

Tactical 284 attributes about `8.95 ms` of a fixed elevated Quest 3 frame to
procedural-horizon ground alone. The latest eye submits 53 terrain tiles,
1,302,528 indices, 223,925 logical vertices, and roughly 434,176 triangles.
Stereo therefore approaches 0.87 million ground triangles even though distant
mountain relief projects to only a small number of pixels.

The current ten-level clipmap changes world sample spacing by level, but every
resident tile renders the full `64x64` cell grid. Level count, sample spacing,
render distance, textures, and tree proxies are already independent diagnostic
controls. This slice makes render topology another independent control, proves
fixed quality/performance curves, and only then adds a conservative
frame-budget controller.

## Product contract

- Keep the current ten-level, sixteen-slot-per-level residency and the same
  `65x65` sampled height/material records. Render density must not trigger
  terrain resampling, clipmap admission, or another persistent terrain cache.
- Retain one bounded `1x/2x/4x` index-topology ladder. Runtime selection changes
  which retained index range is submitted; it does not rebuild index data.
- Choose one cell stride for a whole clipmap level. All tiles in that level
  therefore share topology along same-level boundaries.
- Level strides must be powers of two, divide 64, and be nondecreasing from
  inner to outer levels. The initially proven ladder is limited to 1, 2, and 4.
- Generalize the existing fine-to-parent edge weld to the selected parent
  stride. Finer boundary vertices between two parent vertices must be placed
  on the parent's linear edge, including when the parent renders at stride 2
  or 4.
- Keep exact coverage, material sampling, fog, vegetation ownership, and the
  4x4 level layout unchanged.
- Apply one curve to both eyes and to multiview. A frame may not select
  different geometry for the two eyes.
- Keep the current all-stride-1 curve as the compatibility and visual-reference
  default until fixed Quest evidence accepts another default.

## Memory and switching contract

The selected path keeps prepared vertices at the existing full `65x65` shape
for every physical terrain slot. Coarser index buffers address a subset of
those same vertices. The three global `u16` index buffers contain:

| Stride | Cells | Indices | Bytes |
|---|---:|---:|---:|
| 1 | `64x64` | 24,576 | 49,152 |
| 2 | `32x32` | 6,144 | 12,288 |
| 4 | `16x16` | 1,536 | 3,072 |
| Total | | 32,256 | 64,512 |

This adds 15,360 bytes over the current single stride-1 index buffer. It does
not multiply the approximately 15.55 MB prepared-vertex pool, sample buffers,
normal halos, or vegetation buffers.

A curve change updates the per-slot render/stitch facts and invalidates only
prepared vertex records whose effective render or parent-stitch stride
changed. The existing bounded compute preparation recreates those records;
terrain sampling and admission remain untouched. Curves change infrequently,
so this one-time asynchronous GPU work is preferable to retaining three copies
of every prepared tile.

## Fixed curves

Land these as diagnostic names first; benchmark evidence may move their
boundaries before any product promotion.

| Curve | Levels 0-9 |
|---|---|
| `quality` | `1,1,1,1,1,1,1,1,1,1` |
| `balanced` | `1,1,1,2,2,2,2,4,4,4` |
| `performance` | `1,1,2,2,2,4,4,4,4,4` |

Also accept an explicit ten-value diagnostic curve so calibration is not
limited to compiled presets. Validation rejects decreasing, unsupported,
short, or overlong curves before GPU resources are created.

## Adaptive policy

Adaptation selects among fixed, visually validated curves; it does not invent
per-tile topology or continuously move a geometric boundary.

- `off` preserves the selected fixed curve exactly.
- `auto` begins at the selected upper-quality curve and uses ordinary
  completed-frame timing already available to the scene/runtime. It does not
  enable timestamp queries, synchronous readbacks, or another profiling pass.
- Compare a smoothed completed-frame interval with the active display period
  and preserve an explicit safety margin.
- Degrade quickly after a bounded run of over-budget frames.
- Recover one curve at a time only after a materially longer under-budget run.
- Use a cooldown after every change so preparation work and ordinary workload
  variance cannot cause oscillation.
- Reset timing history after display-period, target-topology, world/session,
  render-scale, or explicit quality changes.
- Expose active curve, requested bounds, transitions, cooldown, over/under
  streaks, and selected per-level strides in diagnostics.
- Keep the controller in shared scene/render-session ownership. Platform apps
  may provide display-period observations and launch overrides, but do not own
  terrain quality policy.

The first controller is intentionally coarse. Projected-error selection,
per-tile refinement, camera-velocity prediction, and coupling to render scale
remain future work until the three-curve controller is stable.

## Implementation sequence

### Stage A: durable plan and topology contract

1. Record this tactical and link it from the tactical index and the procedural
   horizon/performance topics.
2. Add a shared curve value with strict validation and stable diagnostic names.
3. Add unit tests for the default and explicit curves, monotonicity, and the
   exact bounded memory ledger.

### Stage B: retained topology ladder

1. Build the three full-grid-addressed index buffers once in the shared terrain
   viewport renderer.
2. Keep prepared records full-grid and choose the buffer/count per level draw.
3. Publish actual submitted indices, logical referenced vertices, triangles,
   per-stride tile counts, and fixed index bytes.
4. Preserve the non-indexed diagnostic comparator only for the all-stride-1
   curve; reject incompatible combinations clearly.

### Stage C: generalized seams and manual proof

1. Put render stride and parent stitch stride in each tile's existing uniform.
2. Generalize edge interpolation and normal footprints for a parent render
   step of 1, 2, or 4.
3. Invalidate prepared records when either effective stride changes.
4. Add CPU topology/edge fixtures and shader-contract tests for each legal
   adjacent pair.
5. Capture fixed elevated, low grazing, cardinal, and diagonal pixels for every
   preset before device benchmarking.

### Stage D: fixed Quest calibration

For each curve, use the same fixed elevated Quest pose, RD5 exact coverage,
ten horizon levels, fog/textures/tree settings, render scale, target topology,
settle interval, and sample duration. Run timestamps only in a separate
attribution row.

Record:

- app-work average/p95 and over-period rate;
- Meta app GPU average;
- labelled horizon GPU in the opt-in row;
- latest-eye visible tiles, submitted indices/triangles, and per-stride tile
  counts;
- prepared dispatches during the transition and after settle; and
- inspected screenshots with seam and mountain-silhouette notes.

Accept a fixed curve only when topology reduction produces a material GPU/frame
benefit and no visible crack, hole, exact-coverage overlap, objectionable
silhouette collapse, or stereo mismatch.

### Stage E: adaptive controller

1. Add a deterministic controller with injected frame interval/display period
   tests, asymmetric hysteresis, and cooldown.
2. Route only accepted fixed curves into it.
3. Prove static, overload, recovery, and alternating-noise traces in unit tests.
4. Exercise runtime switching in native offscreen/window and synthetic stereo.
5. Run a Quest fixed-load, induced-load, recovery, and moving-orbit sequence.

## Validation gates

- Focused `mclone-terrain-view`, `mclone-scene`, and affected render-session
  tests.
- Native offscreen screenshots at the first drawable topology milestone and
  after generalized seams.
- Synthetic stereo and multiview captures use identical active curves and show
  no layer mismatch.
- Headed browser WebGPU smoke verifies shader portability and pixels.
- Flat Android build gate plus Android XR APK/validator.
- Physical Quest 3 fixed-pose manual curves, then adaptive load/recovery.
- Steam Deck is useful for Vulkan portability and curve scaling when reachable,
  but Quest remains the acceptance device.

## Stop conditions

Stop before adaptive promotion if:

- a legal curve produces a visible seam or material/exact-coverage mismatch;
- topology switching requires duplicate per-slot terrain/prepared caches;
- settled prepared work continues every frame;
- the fixed curves do not materially reduce Quest GPU time; or
- ordinary frame timing cannot distinguish sustained overload from expected XR
  pacing without timestamp instrumentation.

In those cases retain the manual diagnostic ladder and record the rejected
adaptive direction rather than hiding the result behind a default change.

## Deferred

- Per-tile projected-error topology.
- More than three retained index grids.
- Geomorphing or temporal cross-fades between curves.
- Compute-generated indirect draw lists or GPU-driven culling.
- Dynamic coupling between horizon topology, render scale, exact render
  distance, tree proxies, fog, or XR foveation.
- Replacing the clipmap's fixed `4x4` level layout or sampled height hierarchy.

## Execution record

### 2026-07-29: retained ladder and fixed Quest curves

Commit `29813927` retains the three global index grids and routes quality,
balanced, performance, and explicit curves through the shared terrain engine.
Prepared records remain full-grid and retain their 15,548,000-byte bound.
The only new fixed GPU ownership is the expected 15,360 index bytes. Settled
curves perform zero preparation dispatches.

Native quality pixels are byte-identical to the legacy stride-one path.
Inspected elevated quality, balanced, and performance captures show continuous
terrain without cracks or holes. Balanced preserves the large-scale mountain,
coast, river, and snow silhouettes with visibly broader distant facets.
Performance makes that faceting more apparent, so it is accepted as an
explicit pressure floor rather than a visual default. Synthetic stereo uses
one curve for both eyes without a layer mismatch.

The fixed Quest 3 comparison used the release APK from `29813927`, RD5,
ten levels, an elevated `(8,220,8)` pose, textures on, trees and actors off,
72 Hz, per-eye rendering, a five-second frozen settle, and a twelve-second
sample. Timestamp queries remained off; the GPU values are the ordinary Meta
performance counters.

| Curve | App avg/p95 | Meta GPU | Over period | Triangles | Tile strides |
|---|---:|---:|---:|---:|---:|
| quality | `13.770/14.240ms` | `9.558ms` | `30.6%` | 434,176 | `53/0/0` |
| balanced | `12.584/13.202ms` | `7.603ms` | `0.1%` | 196,096 | `18/20/15` |
| performance | `11.590/12.328ms` | `6.841ms` | `0.0%` | 150,016 | `13/15/25` |

Balanced removes 54.8% of quality's submitted triangles, saves 1.955 ms of
reported GPU time, and restores the fixed stress view to the frame period.
Performance removes 65.5% and saves 2.717 ms. The static compatibility default
therefore remains quality, while balanced and performance are accepted inputs
to Stage E's opt-in adaptive controller.

### 2026-07-29: shared adaptive controller and platform proof

Commits `ca250111` and `3a979424` add the opt-in shared controller and preserve
its timing history across ordinary XR UI-state publication. The startup
contract is `--terrain-lod-topology-adaptation off|auto`, with
`terrainLodTopologyAdaptation` as the browser equivalent. `off` remains the
default. `auto` starts at the selected named curve, treats it as the
upper-quality limit, and may step through quality, balanced, and performance.
Explicit diagnostic curves and the non-indexed comparator reject adaptation
instead of silently changing meaning.

The controller consumes the existing completed-frame budget signal. It uses a
one-eighth EWMA, steps down after eight frames above display period minus
`0.5ms`, steps up after 360 frames below display period minus `2.0ms`, and
waits 180 valid settled frames after a transition. Target-not-ready frames and
frames with prepared dispatches do not build transition evidence. Display
period, render-target topology, render scale, view/session, and lifecycle
changes reset timing history. There are no timestamp queries, synchronous
readbacks, or new per-frame GPU resources.

Unit traces cover fixed mode, overload, cooldown, slow recovery, alternating
noise, requested upper limits, target-period resets, and invalid signals.
Native, Android, XR, and browser hosts all route observations into the same
scene-owned policy. The browser adapter uses CPU submit duration plus
missed-vsync pressure and recognizes faster standard display periods without
GPU queries. Diagnostics expose enabled/requested/active tiers, transitions,
cooldown and streaks, smoothed work, target period, submitted triangles, and
per-stride tile counts.

The physical Quest 3 adaptive runs used the same release RD5 elevated scene
and actor/tree-disabled controls as the fixed sweep:

| Sequence | Final tier | App avg/p95 | Meta GPU | Over period |
|---|---|---:|---:|---:|
| 72 Hz stationary | balanced | `12.580/13.167ms` | `7.607ms` | `0.1%` |
| 90 Hz induced pressure | performance | `11.006/11.760ms` | `6.705ms` | `34.2%` |
| 72 Hz moving orbit/recovery | quality | `9.741/12.178ms` | `4.917ms` | `0.2%` |

The stationary run performs one quality-to-balanced transition and then
matches the fixed balanced row within measurement noise. Its settled frame
reports zero prepared dispatches. The 90 Hz run steps through balanced to
performance, proving the floor is reachable, but performance is not enough to
hold this stress view at 90 Hz. Adaptation reports that limit honestly instead
of inventing another lower-quality mode. The moving orbit first steps to
balanced during startup pressure and later recovers to quality after sustained
headroom; it ends with two transitions and zero current preparation work.

The headed browser composition probe also starts with a quality ceiling,
selects balanced once, and renders ten levels and 66 visible tiles as
`32/22/12` stride-1/2/4 tiles, or 313,344 submitted triangles. Its inspected
elevated capture contains continuous terrain, exact foreground, rivers,
mountains, tree proxies, and no clear-color or transparent leakage. Commit
`61d21919` records these fields in browser smoke receipts and exposes the two
controls directly through the Quest validator.

The static product default remains fixed quality. The adaptive path is fully
implemented and physically validated, but promotion can be decided separately
with ordinary actors, trees, and representative product motion rather than
turning an actor-skipped stress calibration into a quality-policy decision.
