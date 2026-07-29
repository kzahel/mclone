# Tactical 283: Procedural-Horizon Geometry And Submission Reuse

Status: completed 2026-07-29.

Topics: `procedural-horizon-clipmap`,
`procedural-horizon-surface-appearance`, `performance`

## Originating Request

Preserve the explanation and ordered implementation path that followed the
fixed-pose Quest LOD investigation. The current nested-ring system and its
resident samples are sound, but the presentation path appears to redo
avoidable geometry work every eye and frame. The proposed improvements should
be recorded durably before implementation:

1. index the existing terrain grid so triangles reuse logical vertices;
2. collapse proxy-tree uniform/bind/draw submission;
3. consider a prepared world-space vertex cache if indexing is insufficient;
   and
4. consider reusable terrain command encoding or broader tile batching only
   after the first two experiments identify the remaining owner.

These are ordered experiments, not one mandatory architecture rewrite.

## Binding Evidence

Tactical
[`282`](282-quest-procedural-horizon-quality-scaling.md) establishes the
physical baseline on Quest 3 at 72 Hz, RD5, `1680x1760` per eye, scale 1,
foveation off, dual-per-eye frame overlap, actors skipped, and the receipted
synthetic stereo pose `(8,220,8)`, yaw 180 degrees.

| Mode | App avg / p95 | Thread CPU avg / p95 | App GPU | Over |
|---|---:|---:|---:|---:|
| exact-only | `3.383 / 3.723ms` | `2.793 / 3.034ms` | `0.900ms` | `0%` |
| full `10/1` A | `16.864 / 18.028ms` | `7.323 / 8.552ms` | `10.503ms` | `98.6%` |
| full `10/1` B | `17.102 / 17.992ms` | `7.610 / 8.552ms` | `9.984ms` | `100%` |
| full, trees off | `14.027 / 14.913ms` | `4.697 / 5.131ms` | `9.636ms` | `48.1%` |

Full presentation draws 34–35 terrain tiles and 523 proxy trees per eye. One
representative eye submits exactly:

```text
35 * (64 * 64 * 6) terrain vertices = 860,160
523 * 108 proxy-tree vertices          =  56,484
reported submitted vertices            = 916,644
```

Atlas sampling off, high fixed foveation, classic fog, and render scale
`0.75` do not materially reduce app GPU. The one-level floor reduces app GPU
to `1.832ms`. This makes repeated topology/vertex work the strongest current
hypothesis, but only an indexed A/B can confirm it.

The full renderer owns about `123.0 MiB` of fixed resources. Exact-only remains
the zero-horizon, zero-allocation mode. Any new resident cache must publish its
own fixed byte cost rather than disappearing into the existing total.

## Current Geometry Contract

Each of ten levels owns sixteen fixed tile slots arranged as a four-by-four
square. Every tile represents a 64-by-64-cell heightfield with a 65-by-65
logical sample grid. Sample spacing doubles at every level. The four central
tiles of each coarser level are covered by its finer child, leaving a
twelve-tile annulus before view culling.

Small movement changes only view presentation. Crossing a level's alignment
boundary requests entering rows or columns through the toroidal slot plan.
Retained tiles keep their physical storage, and committed old coverage remains
visible until the replacement band is complete.

The fine/coarse seam is part of the accepted quality contract:

- even fine-edge vertices coincide with coarse vertices;
- odd fine-edge vertices weld to coarse linear interpolation;
- normal footprints consume the stitched surface and fixed halo; and
- render-cell stride remains `1`.

Indexing must preserve those exact triangles and shader results. It does not
authorize the rejected stride-eight topology or a new quality tier.

## Slice A: Shared Indexed Terrain Grid

### Objective

Replace the horizon's non-indexed triangle list with one shared indexed grid
without changing tile samples, triangles, winding, seams, materials, depth,
fog, exact-coverage discard, culling, or pixels.

The current tile submits:

```text
64 * 64 * 2 = 8,192 triangles
8,192 * 3   = 24,576 vertex shader inputs
```

The same topology has only:

```text
65 * 65 = 4,225 logical vertices
```

One stride-one `u16` index buffer needs 24,576 entries, approximately 48 KiB,
and can be shared by every horizon tile and render topology. A cache-friendly
row-local triangle order should allow the GPU post-transform cache to reuse
nearby logical vertices. The theoretical invocation reduction is `5.8x`; the
physical Quest result, not that theoretical ratio, is authoritative.

### Implementation Contract

- Generate the index sequence in `mclone-terrain-view`, with a focused test
  proving that it names the same ordered triangle corners and winding as the
  current `grid_corner` expansion.
- Add a horizon-specific vertex entry point which maps one logical grid index
  to `sample_x/sample_z`. Do not disturb detached preview/compare modes merely
  to reuse an entry point.
- Allocate the immutable index buffer once per compatible renderer/device
  lifetime, not once per tile or frame.
- Use the indexed path for mono, ordinary per-eye, array-per-eye, and
  full-frame multiview horizon terrain.
- Keep one instance per tile so per-tile sample storage, seam flags, inner
  bounds, source facts, and visibility masks remain explicit.
- Preserve the existing material atlas, exact-coverage, and reversed-Z target
  bindings.
- Report submitted indices, logical grid vertices, terrain tile draws, and
  proxy-tree vertices separately. Do not label logical vertices as measured
  hardware shader invocations; post-transform cache behavior remains a GPU
  implementation fact.

### A/B Shape

Use a launch-scoped shared diagnostic selector, or two otherwise identical
release artifacts, for legacy non-indexed versus indexed rendering. The
legacy comparator is temporary: remove it after promotion unless it remains
cheap and uniquely useful for regression diagnosis.

Run an alternating fixed-pose Quest comparison:

1. non-indexed A;
2. indexed;
3. non-indexed B; and
4. indexed repeat if run-order variance is decision-relevant.

Use at least 30 seconds per row and retain the Tactical 282 target-ready,
fixed-view, actor-skipped contract. Compare app-work percentiles, thread CPU,
blocked time, Meta app GPU, submission cadence, over-period frames, draw
counts, logical vertices/indices, fixed bytes, and device state.

### Promotion Gate

- Native mono and synthetic stereo pixels must be identical, or differ only
  through an explicitly explained raster-order effect accepted by review.
- Per-eye and multiview seams, exact handoff, proxy ownership, and distinct eye
  projections must remain correct.
- The indexed path must not grow fixed residency beyond the shared index
  buffer and normal allocator alignment.
- Promote only from physical evidence. If GPU/app work is neutral or worse,
  stop and attribute cache behavior, storage-buffer latency, draw overhead, or
  another stage before adding a prepared cache.

## Slice B: Proxy-Tree Submission Batching

### Objective

Preserve all current proxy-tree records and pixels while reducing the 32
visible tile uniform/bind/buffer/draw sequences issued per eye in the fixed
full-quality view.

The tree-off control saves about `2.6–2.9ms` average thread CPU and
`0.35–0.87ms` reported app GPU. Tree generation is already settled before the
frozen sample. The immediate target is presentation submission, not lower tree
density or a different forest model.

### Design Requirements

- Instrument tree uniform writes, bind-group changes, vertex-buffer changes,
  draws, submitted instances, and submitted vertices before changing the
  topology.
- Prefer one visible instance stream or one bounded stream per vegetation
  level. Do not assume one CPU-compacted upload every eye/frame is cheaper
  than the current draws; measure the bytes and construction time.
- Plausible representations include:
  - one fixed resident instance arena plus per-slot descriptors and a visible
    descriptor/indirect list;
  - one packed absolute-world instance stream rebuilt only when committed
    vegetation or visibility changes; or
  - one level stream retaining level-specific inner-boundary facts.
- Preserve stable tree identity, exact-or-proxy whole-record ownership,
  suppressed-instance state, crown cull margin, per-eye visibility, and
  multiview layer masks.
- Keep mutable per-eye facts in correctly slotted frame/view storage. Do not
  reintroduce shared mutable stereo uniforms.
- Do not make the CPU regenerate procedural occurrences or rewrite all
  stationary tree products merely to save draw calls.

### Promotion Gate

Run trees-on legacy/batched alternation on the same fixed Quest view. Require a
material CPU/app-work improvement without a GPU, memory, pixel, or moving-tail
regression. Recheck a moving orbit after stationary promotion because
visibility changes can expose compaction or descriptor-update cost.

## Slice C: Optional Prepared World-Space Vertex Cache

This slice is conditional. Start it only if indexed terrain remains a material
GPU limit and the indexed receipts identify repeated semantic/height/normal
work rather than fixed draw or fragment cost.

### Candidate Boundary

Prepare view-independent facts when a tile is admitted or reassigned:

- base or stitched world height;
- compact normal or slope;
- material, biome, light, hydrology, and forest varyings where profitable;
  and
- any stable tile-local position facts not already cheaper to derive.

Every frame must still apply:

- left/right view projection;
- view/layer visibility;
- exact painted ownership/discard;
- dynamic fog/color transform where applicable; and
- current frame depth composition.

Do not cache clip-space vertices or final eye images as the first solution.
Real XR head pose changes every frame, and cached final images require a
separate depth-aware stereo reprojection system.

### Memory Ledger

Ten levels contain 160 tiles and 676,000 logical grid points. Before selecting
a record format, report the fixed additional residency:

| Prepared bytes / vertex | Added fixed residency |
|---:|---:|
| `16` | about `10.3 MiB` |
| `32` | about `20.6 MiB` |
| `48` | about `30.9 MiB` |
| `64` | about `41.3 MiB` |

Prefer compact derived facts over duplicating the complete resident semantic
record. Exact-only must remain allocation-free, device-loss rebuild must be
bounded, and level-count quality controls must reduce the new allocation
proportionally.

### Invalidation And Preparation

- Tile reassignment/content generation invalidates its prepared record.
- A seam-role or outer-edge change must either rebuild affected prepared edge
  vertices or leave the small stitch-dependent calculation in the draw shader.
- Exact-coverage changes must not invalidate natural world-space geometry.
- Compare CPU preparation/upload against a GPU compute preparation path before
  choosing ownership. GPU compute is not automatically cheaper if it adds a
  serialized dispatch to moving frames.
- Retain old committed prepared coverage until replacements are ready, matching
  the current clipmap admission contract.

### Promotion Gate

Require an indexed-versus-indexed-plus-prepared Quest A/B, a fixed byte ledger,
and a moving refill/teleport stress. A stationary win is insufficient if work
is merely shifted into visible streaming tails.

## Slice D: Conditional Terrain Command Reuse

If indexed terrain improves GPU time but terrain CPU encoding remains material
after tree batching, investigate command reuse separately:

- cache render bundles for a stable visible tile set while updating slotted
  uniform contents;
- rebuild the bundle only when visibility, residency, or target topology
  changes; or
- consolidate fixed tile samples into one addressable arena plus descriptor
  offsets so visible tiles can use bounded instanced/indirect submission.

Do not draw all 160 tiles again merely to make command encoding simple;
Tactical 277 already proved that covered/frustum culling is necessary. Do not
combine this slice with indexed geometry unless independent counters can still
attribute the result.

## Cross-Platform And Pixel Validation

For every promoted slice:

1. focused topology/layout/shader tests;
2. native full-quality elevated and low-angle captures;
3. synthetic stereo capture with distinct valid eye projections;
4. ordinary per-eye and full-frame multiview validation;
5. headed browser WebGPU pixels because the renderer owner is shared;
6. flat Android and Android XR build boundaries;
7. physical Quest fixed-pose alternating A/B; and
8. moving Quest orbit/refill evidence before final default promotion.

Pixel review must cover ring seams, mountain silhouettes, rivers/pools,
material texture, tree ownership, exact foreground occlusion, and fog. Save
temporary captures and raw receipts under `/tmp`.

## Ordered Decision

1. Implement and decide the indexed terrain grid alone.
2. Implement and decide proxy-tree batching alone.
3. Remeasure full `10/1` quality at scale 1 and foveation off.
4. Add the prepared vertex cache only if the remaining GPU owner justifies its
   fixed memory and refill cost.
5. Add command reuse or broader terrain batching only for a measured remaining
   CPU owner.
6. Revisit four-level/tree-off or other quality tiers only as explicit user
   choices; they are not substitutes for the no-quality-loss experiments.

## Execution Record

Commits `9fbdc690`, `3a77ce27`, and `d3bf3203` implement, measure, and
promote Slices A through C. The legacy selectors remain available as cheap
launch-scoped diagnostic comparators:

- `terrainLodIndexedGeometry=false`;
- `terrainLodTreeBatching=false`; and
- `terrainLodPreparedVertices=false`.

The shared defaults are indexed terrain, batched proxy trees, and prepared
vertices on every horizon-capable platform. Exact-only still constructs no
horizon renderer or horizon resources.

### Indexed terrain

One immutable `49,152`-byte `u16` index buffer names the same 8,192
triangles, corners, and winding as the old expanded triangle list. Each
visible tile now exposes 4,225 logical vertices behind the same 24,576
submitted indices. Mono and synthetic-stereo legacy/indexed captures were
byte-identical.

The physical Quest 3 fixed-pose alternation used RD5, 72 Hz,
`1680x1760` per eye, scale 1, foveation off, actors skipped, and the Tactical
282 synthetic pose:

| Lane | App avg / p95 | Thread CPU avg / p95 | App GPU | Over |
|---|---:|---:|---:|---:|
| legacy A | `16.985 / 17.860ms` | `7.479 / 8.478ms` | `10.462ms` | `100%` |
| indexed A | `16.825 / 17.782ms` | `7.738 / 8.613ms` | `10.413ms` | `97.4%` |
| legacy B | `17.107 / 17.987ms` | `7.618 / 8.488ms` | `10.540ms` | `100%` |
| indexed B | `16.877 / 17.728ms` | `7.760 / 8.559ms` | `10.318ms` | `99.9%` |

The alternating mean is about `-0.20ms` app work and `-0.14ms` reported app
GPU, with about `+0.20ms` thread CPU. The theoretical 5.8x logical-vertex
reduction therefore produces a real but small physical win. It was promoted
because it preserves pixels, has negligible fixed cost, and is required by
the prepared cache.

### Proxy-tree batching

Visible absolute-world instances are compacted only when vegetation or
visibility changes, then retained in two bounded eye products. The settled
fixed view performs zero uploads and uses three tree uniform writes, bind
changes, vertex-buffer changes, and draws instead of 25–32 tile sequences.
The two retained products own `65,536` bytes total.

| Lane | App avg / p95 | Thread CPU avg / p95 | App GPU |
|---|---:|---:|---:|
| legacy repeat | `16.886 / 17.810ms` | `7.691 / 8.591ms` | `10.341ms` |
| batched repeat | `16.451 / 17.104ms` | `7.515 / 8.200ms` | `9.946ms` |

That is `-0.435ms` average app work, `-0.706ms` p95, `-0.176ms` average
thread CPU, and `-0.395ms` reported app GPU. Whole-record exact/proxy
ownership, submitted instances, vertices, and stereo visibility are
unchanged. Mono and synthetic-stereo comparison captures were byte-identical.

### Prepared vertices

Indexing left the fixed view materially GPU-limited, so Slice C proceeded. A
GPU compute pass now prepares stitched world height and derived lighting into
one 16-byte record per logical grid point when a resource slot is filled or
its fine/coarse outer-edge role changes. Ordinary frames retain those records;
view projection, exact coverage, material/biome semantics, fog, color
transfer, and per-layer visibility stay dynamic.

The allocator has 160 committed slots and 70 transition slots. One
`65 * 65 * 16 = 67,600`-byte record buffer per slot therefore adds exactly
`67,600 * 230 = 15,548,000` bytes (`14.83 MiB`), rather than the
`10.3 MiB` committed-only estimate. Full ten-level fixed residency rises from
`128,990,456` to `144,538,456` bytes. Diagnostics publish current and
cumulative preparation dispatches plus that fixed ledger.

| Lane | App avg / p95 | Thread CPU avg / p95 | App GPU | Over |
|---|---:|---:|---:|---:|
| fixed, prepared off | `16.474 / 17.185ms` | `7.484 / 8.173ms` | `9.937ms` | `99.9%` |
| fixed, prepared on | `15.727 / 16.663ms` | `7.348 / 8.026ms` | `9.513ms` | `97.4%` |
| orbit, prepared off | `12.164 / 15.764ms` | `7.844 / 9.090ms` | `5.459ms` | `27.7%` |
| orbit, prepared on | `12.017 / 15.560ms` | `7.906 / 9.089ms` | `5.317ms` | `21.6%` |

The fixed win is `-0.747ms` average app work, `-0.522ms` p95,
`-0.136ms` average thread CPU, and `-0.424ms` reported app GPU. During the
30-second moving orbit, cumulative dispatches rose from 85 to 202: 117
entering or seam-role tile preparations, about 3.9 per second. Moving app
work, p95, GPU, and over-period percentage all improve; thread CPU is neutral
within `0.062ms`. Work is therefore not merely shifted into visible refill
tails.

The prepared native elevated image preserves mountain silhouettes,
rivers/pools, material texture, exact foreground occlusion, tree ownership,
and fine/coarse seams. Small prepared/legacy image differences were below
the differences between repeated legacy captures and came from dynamic
foreground state. Dual per-eye, array per-eye, and full-frame multiview all
run the prepared path on Quest; the fixed multiview row reports
`15.799/16.548ms` app work, `5.046/5.652ms` thread CPU, `9.475ms` app GPU,
and zero settled preparation dispatches.

### Platform closeout and remaining owner

The focused shared tests, native World Explorer window/offscreen smoke,
synthetic stereo, Quest dual/array/multiview runs, flat Android APK, and
Android XR APK pass. The final World Explorer receipt covers 30 rebases, 842
refills, six inspected checkpoints, settled zero dispatches, three tree draws,
and the exact fixed-memory ledger.

Current Chrome WebGPU rejects `@builtin(view_index)` while parsing an otherwise
unused entry point. The renderer now removes marked multiview-only WGSL entry
points when the device lacks `MULTIVIEW`; the headed Wayland browser smoke
then passes with 143 indexed/prepared terrain draws, three tree draws, and all
160 slots ready. Its Playwright canvas capture remains solid white and is not
claimed as pixel evidence. The host WebGPU pixel probe and browser runtime
receipt pass; native and synthetic-stereo captures supply the inspected
renderer pixels, while physical Quest runs supply the XR path and timing
evidence. A direct test-only texture readback was evaluated and removed
because this `wgpu` WebGPU backend cannot map that buffer.

The full fixed-altitude stress view still misses 72 Hz after all three
promotions, so this is a meaningful reduction rather than a complete horizon
performance solution. Slice D was not implemented: the prepared row spends
`7.348ms` on thread CPU but `8.379ms` blocked with `9.513ms` reported app GPU,
so terrain command encoding is not yet the measured dominant owner. The next
step is per-pass GPU attribution. Pursue render bundles or a descriptor arena
only if that evidence makes terrain encoding material; otherwise expand the
view-independent prepared facts or reduce the remaining measured GPU stage
without changing accepted quality.

## Acceptance

- [x] Indexed topology exactly preserves the current stride-one triangles,
      winding, seams, and pixels.
- [x] Indexed mono, per-eye, array-per-eye, and multiview paths pass.
- [x] Fixed bytes and logical-index diagnostics are explicit.
- [x] A physical alternating Quest A/B decides indexed promotion.
- [x] Tree submission counts are measured before and after batching.
- [x] Batched trees preserve whole-record ownership and stereo visibility.
- [x] Any prepared cache has an explicit fixed-memory and invalidation ledger.
- [x] Stationary gains survive moving/refill validation.
- [x] Living horizon, appearance, and performance topics record the final
      decisions.
- [x] The worktree is clean and commits retain the topic trailers above.
