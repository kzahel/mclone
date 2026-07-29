# Tactical 282: Quest Procedural-Horizon Quality Scaling

Status: complete 2026-07-29.

Topics: `procedural-horizon-clipmap`,
`procedural-horizon-surface-appearance`, `performance`

## Originating Request

Investigate the unexpectedly large Quest cost of the procedural distant
terrain using repeatable views and separable quality controls. The prior
settled-orbit rows depended on the physical headset orientation, and an ADB
capture showed a close, downward-looking view when the headset was resting.
That is useful runtime evidence but not a deterministic LOD comparison.

The requested investigation should explore:

- no horizon through the full-quality horizon;
- a far clip comparable to visible fog reach;
- atlas texture sampling on and off;
- procedural tree proxies on and off;
- fewer clipmap levels;
- coarser sampling closer to the viewer; and
- other measured performance/quality levers discovered during attribution.

## Objective

Establish one deterministic physical-Quest camera and a composable set of
host-neutral launch controls, then use them to separate CPU encoding, GPU
geometry, fragment/texture, tree-proxy, distance, and fixed-residency costs.

This is an investigation surface, not a player-facing quality preset. Any
shipping tier must be named only after matched performance and inspected
pixels establish a useful combination.

## Binding Benchmark Contract

The primary lane is Quest 3 standalone at 72 Hz, render scale 1, foveation
off, dual-per-eye frame overlap, RD5 exact terrain, actors skipped, and frozen
runtime rendering. It uses the fixed synthetic stereo pose:

```text
position: 8,220,8
yaw:      180 degrees
```

The fixed pose must be carried in the perf receipt. OpenXR still owns frame
cadence, image acquisition, and presentation, but headset position and
orientation do not affect the rendered view during the sample. The horizon
must be target-ready before the timed window.

Each pixel-changing row needs a native or physical Quest capture inspected
before its timing is accepted. Report exact draw counts, horizon levels,
tiles, vertices, proxy trees, fixed resident bytes, thread CPU, blocked time,
app GPU, app-work percentiles, and over-period frames.

## Launch Controls

Add shared CLI and browser-query inputs for independent axes:

| Axis | CLI | Browser query | Default |
|---|---|---|---:|
| clipmap levels | `--terrain-lod-levels` | `terrainLodLevels` | `10` |
| finest spacing | `--terrain-lod-base-spacing` | `terrainLodBaseSpacing` | `1` |
| tree proxies | `--terrain-lod-trees` | `terrainLodTrees` | `true` |
| atlas textures | `--terrain-lod-textures` | `terrainLodTextures` | `true` |
| maximum distance | `--terrain-lod-distance` | `terrainLodDistance` | full clipmap |

Levels and base spacing form a validated `TerrainClipmapConfig`. Base spacing
must remain a supported power of two. Maximum distance affects both the
shared scene projection and conservative whole-tile visibility; it must not
silently alter fog settings.

Turning trees off must avoid constructing the vegetation executor and all
proxy products. Turning textures off may retain the resident atlas binding,
but the terrain shader must skip atlas sampling. Exact chunks remain
unchanged in both cases.

Render-cell stride stays fixed at `1`. Tactical 271 established that a larger
stride changes topology, stitching, and normal footprints rather than acting
as a safe scalar quality reduction. A later stride experiment must implement
and inspect those contracts instead of reviving the rejected `8`-stride path.

## Measurement Matrix

Use staged attribution rather than a full Cartesian product:

1. exact-only reference;
2. full `10` levels, spacing `1`, textures and trees on;
3. full geometry with trees off;
4. full geometry with textures off;
5. full geometry clipped at `32,768` blocks;
6. `8` levels, spacing `1`, full appearance;
7. `9` levels, spacing `2`, full appearance, retaining approximately the
   default outer reach while becoming coarse one level sooner;
8. one-level minimal horizon as the near-zero LOD setup/draw floor; and
9. one combined candidate selected from the preceding rows.

Alternate the full baseline around the most decision-relevant candidates if
sub-millisecond differences affect the conclusion. The first pass may stop
early when one axis is clearly irrelevant or invalid.

## Interpretation Rules

- A tree-off CPU/GPU win attributes proxy preparation or draw cost.
- A texture-off GPU win with unchanged CPU and geometry attributes atlas or
  fragment cost.
- A distance or level-count win that tracks tile/vertex count identifies draw
  and raster coverage as the main quality lever.
- A spacing change with similar draw count but better time can identify
  projected coverage, culling, or fragment pressure; it is not automatically
  a quality win.
- A large fixed-residency change without a frame-time change is a memory tier,
  not a render optimization.
- Frozen-view results isolate steady rendering. Moving orbit/flight remains a
  separate validation lane for presentation updates and streaming tails.

## Implementation

Shared startup policy now exposes all five axes through native CLI arguments
and browser query parameters. The scene validates level/spacing combinations,
rebuilds clipmap ownership when the policy changes, and applies the same
presentation to mono, per-eye, and multiview rendering.

The controls have deliberately different resource semantics:

- exact-only remains the zero-horizon mode and allocates no clipmap;
- fewer levels reduce fixed residency by about `12.3 MiB` per level;
- maximum distance changes projection and conservative draw admission, not
  fixed residency;
- trees off avoids the vegetation executor, jobs, and products, but the
  current renderer still owns tree-capable fixed slot buffers; and
- textures off skips only block-atlas sampling. It preserves hydrology,
  material color, approximate lighting, and proxy trees, and retains the
  already-resident atlas binding.

Android XR receipts now include the configured level count, finest spacing,
texture state, fixed bytes, terrain/tree vertex counts, and a required fixed
view marker:

```text
MCLONE_ANDROID_XR_PERF_FIXED_VIEW x=8.000 y=220.000 z=8.000
    yaw_degrees=180.000 stereo=synthetic runtime_updates=frozen
```

## Physical Quest Result

One release APK was measured on the attached Quest 3 at 72 Hz, RD5,
`1680x1760` per eye, scale 1, foveation off, dual-per-eye frame overlap,
actors skipped, and the fixed pose above. The full-quality lane was repeated
after the matrix. Its two app-work averages differ by only `0.238ms`.

| Mode | App avg / p95 | CPU avg / p95 | App GPU | Over | Tiles / trees | Fixed |
|---|---:|---:|---:|---:|---:|---:|
| exact-only | `3.383 / 3.723ms` | `2.793 / 3.034ms` | `0.900ms` | `0.0%` | `0 / 0` | `0` |
| full A, `10/1` | `16.864 / 18.028ms` | `7.323 / 8.552ms` | `10.503ms` | `98.6%` | `34 / 523` | `123.0 MiB` |
| full B, `10/1` | `17.102 / 17.992ms` | `7.610 / 8.552ms` | `9.984ms` | `100%` | `35 / 523` | `123.0 MiB` |
| trees off | `14.027 / 14.913ms` | `4.697 / 5.131ms` | `9.636ms` | `48.1%` | `34 / 0` | `123.0 MiB` |
| atlas textures off | `16.706 / 17.717ms` | `7.883 / 8.597ms` | `9.988ms` | `100%` | `35 / 523` | `123.0 MiB` |
| max distance `32,768` | `16.996 / 17.815ms` | `7.793 / 8.616ms` | `10.342ms` | `100%` | `33 / 523` | `123.0 MiB` |
| `8/1` | `16.061 / 16.932ms` | `7.503 / 8.282ms` | `9.705ms` | `98.9%` | `32 / 523` | `98.4 MiB` |
| `9/2` | `16.161 / 16.985ms` | `7.116 / 7.828ms` | `9.950ms` | `99.8%` | `25 / 452` | `110.7 MiB` |
| `6/1` | `16.508 / 17.217ms` | `7.417 / 8.084ms` | `10.032ms` | `100%` | `31 / 523` | `73.8 MiB` |
| `4/1` | `13.821 / 14.676ms` | `7.321 / 7.917ms` | `8.004ms` | `37.2%` | `28 / 523` | `49.2 MiB` |
| `1/1` floor | `5.631 / 6.097ms` | `4.282 / 4.571ms` | `1.832ms` | `0.0%` | `13 / 71` | `12.3 MiB` |
| `4/1`, trees off | `12.833 / 13.387ms` | `4.548 / 4.990ms` | `7.548ms` | `0.1%` | `29 / 0` | `49.2 MiB` |

The combined four-level/tree-off row is a useful performance tier, not an
automatic product recommendation. Inspected pixels show a conspicuous far
cutoff and loss of distant water/mountains with fog off. Six levels recover
most of the accepted view but also recover almost all of the GPU cost.

Additional controls sharpen the attribution:

| Full `10/1` control | App avg / p95 | App GPU | Over |
|---|---:|---:|---:|
| classic fog | `17.293 / 18.263ms` | `10.712ms` | `100%` |
| high fixed foveation | `17.191 / 18.127ms` | `10.500ms` | `100%` |
| render scale `0.75` | `16.596 / 17.874ms` | `10.274ms` | `99.7%` |

Classic fog currently shades but does not far-cull this horizon. A 32K cap
rejects only one or two visible tiles in this pose. Atlas sampling, fixed
foveation, and a 44% pixel-count reduction are all neutral within run
variance. The limiting GPU work is therefore not primarily atlas bandwidth
or fragment resolution.

## Interpretation And Next Optimization

Follow-up Tactical
[`283`](283-procedural-horizon-geometry-and-submission-reuse.md) owns the
implementation and decision sequence recorded below.

The terrain path currently submits a non-indexed grid:

```text
64 * 64 cells * 6 vertex invocations = 24,576 invocations per tile
```

Each repeated triangle corner performs procedural-sample selection, stitched
height lookup, multiple neighbour-height reads, normal/lighting work, and
projection. A shared indexed `65x65` grid would retain the same 24,576
indices and pixels while exposing only 4,225 unique logical vertices per
tile to the post-transform cache, a theoretical `5.8x` reduction in the
expensive vertex work. This is the highest-value next no-quality-loss
experiment. It needs a horizon-specific indexed entry point and pixel/seam
equivalence before Quest A/B.

Proxy trees are the second independent target. The full lane writes one
uniform and issues one bind/buffer/draw sequence for each of 32 visible tree
tiles per eye. Trees off saves about `2.6–2.9ms` thread CPU and
`0.35–0.87ms` reported GPU. Packing absolute tree facts into one visible
instance stream, or at least one stream per level, should retain unrelated
tree placement while collapsing those submissions.

The fixed-pose result does not invalidate earlier headset-orbit measurements.
It proves that their lower/downward physical view underrepresented an
altitude case with much greater horizon exposure.

Raw device evidence remains outside the repository:

```text
/tmp/mclone-282-{exact,full-a,full-b,no-trees}.txt
/tmp/mclone-282-no-textures-corrected.txt
/tmp/mclone-282-{distance32768,levels8,levels9-spacing2}.txt
/tmp/mclone-282-{level1,levels4,levels6,levels4-no-trees}.txt
/tmp/mclone-282-{full-classic-fog,full-foveation-high,full-scale075}.txt
/tmp/mclone-282-fixed-full.png
```

## Acceptance

- [x] Shared startup parsing and validation cover every new axis on native and
  browser hosts.
- [x] Exact-only defaults and the accepted full-quality `10/1` presentation are
  unchanged when no override is supplied.
- [x] Dual-per-eye, array-per-eye, and multiview consume the same LOD policy.
- [x] The Quest receipt proves a fixed elevated view independent of headset
  pose.
- [x] Changed pixels are captured and inspected before timing conclusions.
- [x] The physical matrix identifies the dominant scalable costs and records one
  recommended next optimization or quality-tier experiment.
- [x] Living topic docs and the Quest performance ledger are updated.
