# Tactical 287: Procedural-Horizon Tree Submission Experiments

Status: completed 2026-07-29

Topic: `procedural-horizon-tree-submission`

## Originating request

The procedural horizon renders only hundreds of deliberately simple proxy
trees, yet matched Quest controls show a surprisingly large tree-enabled
render-thread signal. Investigate CPU reuse and GPU-owned visibility instead
of assuming that CPU compaction is the correct permanent architecture. Retain
explicit modes when different CPU/GPU balances remain useful on different
devices or under different frame pressure.

## Corrected current model

The fixed elevated Quest view draws 523 proxy trees per eye. Each tree is
three boxes, 36 triangles, 108 vertex invocations, and one 48-byte absolute
world-space instance record. One representative eye therefore submits 56,484
tree vertices from about 25 KiB of visible instance data.

The CPU does not currently frustum-test all 523 trees. It:

1. tests roughly 25–32 vegetation tiles against the current view;
2. copies every record from accepted tiles into a temporary per-eye stream;
3. patches the tile-derived view mask into each copied record;
4. rebuilds the three level groups; and
5. compares the complete bytes against two retained 32 KiB products before
   usually discovering that no GPU upload is required.

The current batched path uses three draws and zero settled uploads. It still
reconstructs the candidate product before recognizing a cache hit. Trees-off
repeats average about 4.635 ms render-thread CPU versus 7.713 ms with trees,
while pass attribution assigns only about 0.50 ms of GPU time to proxy trees.
That whole-path delta motivates attribution; it is not proof that byte copying
alone costs 3 ms.

## Objective

Implement and compare selectable shared tree-submission modes:

| Mode | Visibility/packing owner | Draw shape |
| --- | --- | --- |
| `legacy-tiles` | CPU tile culling, no compaction | one draw per visible tile |
| `cpu-compact` | current CPU rebuild-and-compare | up to three level draws |
| `cpu-cached` | CPU tile-key lookup before record copying | up to three level draws |
| `gpu-resident` | GPU fixed-function clipping of retained level streams | up to three level draws |
| `gpu-compute` | compute cull/compact plus indirect counts | up to three indirect level draws |

Keep the current `cpu-compact` default until matched physical evidence chooses
another default. The existing boolean batching selector remains a compatible
alias for `legacy-tiles` versus the selected batched experiment.

## Contracts

- Own the policy in `mclone-terrain-view`, route its startup selector through
  shared app-runtime and scene settings, and avoid Quest-only renderer code.
- Keep exact-only allocation-free.
- Preserve stable tree identity, whole-record exact/proxy ownership,
  suppressed records, level inner holes, crown cull margin, fog, distinct eye
  projections, and multiview layer masks.
- Do not read visibility or indirect counters back to the CPU synchronously.
- Any compute output consumed by later frames must be frame-slotted for the
  active submission topology.
- Ordinary runs add no CPU clocks, GPU timestamps, query resolves, or
  readbacks. Stage timings are explicitly opt-in.
- Publish immutable source-arena bytes, mutable output bytes, counters,
  dispatch commands, workgroups/invocations, indirect draws, candidates,
  visible instances, cache hits/misses, rebuilds, uploads, and upload bytes.
- Retain the winning fixed mode. Retain multiple modes only when physical
  evidence demonstrates a useful CPU/GPU tradeoff or unique diagnostic value;
  do not add an adaptive policy during this tactical.

## Stage A: selectors and attribution

Add a stable startup selector:

```text
--terrain-lod-tree-submission \
  legacy-tiles|cpu-compact|cpu-cached|gpu-resident|gpu-compute
```

Add an opt-in timing selector:

```text
--terrain-lod-tree-stage-timings true|false
```

When enabled, accumulate calls and CPU microseconds for vegetation
presentation/visibility, cache-key construction, instance materialization and
comparison, resident-arena rebuild, compute preparation, and render-command
encoding. Report cumulative counters so a Quest sample can subtract its start
snapshot from its final snapshot. Do not use timed rows for the final
promotion comparison unless timer overhead is independently shown negligible.

## Stage B: keyed CPU reuse

Key each of the two retained eye products before touching tree records. The
exact key includes:

- committed vegetation/source generation;
- exact-tree ownership generation;
- the bounded per-slot visibility/view-mask vector;
- level grouping and active presentation identity; and
- mono/per-eye/multiview target facts that affect the stream.

A hit reuses retained bytes and groups immediately. A miss runs the existing
materialization path, preserving its byte-for-byte output. Keep key storage
bounded and allocation-free after warmup. Validate stationary hits, head
rotation, level-boundary movement, refill, ownership changes, and source reset.

## Stage C: GPU-resident draw comparator

Build one retained absolute-world source arena, grouped into the currently
eligible vegetation levels, only when admitted vegetation or exact ownership
changes. Draw its active level ranges directly and let existing view
projection, clipping, inner-hole discard, exact coverage, depth, and fog reject
irrelevant geometry.

This mode intentionally trades extra vertex work for almost no per-frame CPU
visibility or compaction. It is a useful CPU/GPU balance comparator even if it
is not the final default. Report resident candidates and submitted vertices
instead of labeling all submitted instances visible.

## Stage D: GPU compute cull and indirect draw

Use the same retained source arena. One compute dispatch per complete target
when practical—not one dispatch per tree, tile, or level—runs one invocation
per candidate instance. It conservatively tests tree bounds against:

- one mono/per-eye view or the union of both multiview eyes;
- configured/fog far distance;
- its level's finer inner hole; and
- active source/ownership descriptors.

The shader compacts accepted 48-byte records into fixed per-level output
segments, writes a one- or two-eye view mask, and updates three indirect
instance counts. Render with three `draw_indirect` commands and no CPU
readback. A workgroup size such as 64 means 800 candidates require one dispatch
command, 13 workgroups, and 832 invocations—not hundreds of dispatch commands.

Start with atomic append because trees are opaque. If nondeterministic order
changes accepted pixels at overlapping equal-depth surfaces, replace it with a
stable prefix-sum compaction rather than weakening pixel acceptance.

## Memory ledger

Before physical promotion, record:

- existing per-slot tree instance bytes;
- existing two-product CPU compact cache: currently 65,536 GPU bytes;
- GPU-resident source arena logical/capacity bytes;
- compute output bytes multiplied by frames in flight/target topology;
- indirect/counter/descriptor bytes; and
- retained CPU staging/key capacity.

An experimental duplicate arena is acceptable for attribution. Promotion must
either replace redundant per-slot/batch residency or justify the bounded
increment. Exact-only must continue to allocate none of it.

## Validation and experiment matrix

For every implemented mode:

1. focused key, arena, workgroup, indirect-layout, and reset tests;
2. inspected native elevated, low-angle, rotating, and exact-frontier pixels;
3. synthetic stereo with distinct eye projections;
4. dual per-eye, array per-eye, and full-frame multiview;
5. headed browser WebGPU because compute/indirect portability is material;
6. flat Android and Android XR package gates;
7. fixed elevated Quest 3 alternation at Quality and Balanced; and
8. moving Quest orbit/refill evidence for any candidate considered for
   promotion.

Use actors skipped for isolated horizon attribution, then restore ordinary
actors for the final product guardrail. Compare app work, p95/p99, thread CPU,
blocked time, Meta app GPU, labelled tree GPU time where available,
over-period frames, tree candidates/visible/submitted vertices, cache and
dispatch counters, memory, and device state.

## Decision rules

- Prefer `cpu-cached` when it removes the stable CPU work without a moving-tail
  or memory regression.
- Keep `gpu-resident` when a CPU-constrained device gains materially and its
  extra GPU work remains inside that device's useful headroom.
- Prefer `gpu-compute` when it beats or complements CPU reuse without moving
  the binding Quality-mode frame further over budget.
- A mode may remain an explicit lever when it wins on a real CPU-bound device
  and loses on a real GPU-bound device. Record that as platform evidence, not
  an inferred vendor default.
- Do not claim the whole 3 ms tree-on/off delta unless opt-in stage totals and
  matched product A/B agree.

## Implemented result

All five modes are available through the shared startup/query selector. The
old batching boolean still forces `legacy-tiles` when disabled. Exact-only
does not construct tree compute resources, and the compute pipeline itself is
created only when selected.

The first stage-timed Quest runs corrected the suspected owner. In the fixed
RD5 pose, stable-window CPU compaction cost only about `0.061ms` per stereo
frame: roughly `0.020ms` visibility plus `0.041ms` materialization. Instead,
frame diagnostics rebuilt resident/ownership ID sets and the complete
vegetation receipt every eye, consuming about `1.57ms` per stereo frame.

The renderer now caches that immutable diagnostic product by the same
vegetation/ownership source generation. Volatile coordinator counters still
refresh every frame. On the fixed CPU-compacted lane this reduced average
render-thread CPU from `7.506ms` to `5.814ms`; stable diagnostics fell to
about `0.008ms` per stereo frame. App work improved only from `13.768ms` to
`13.627ms` because the released CPU time became presentation/GPU wait.

`cpu-cached` proves that keyed byte-product reuse is correct but not material:
after the common diagnostic fix it measured `5.807ms` thread CPU versus
`5.814ms` for `cpu-compact`. It avoids about `0.032ms` per frame of copying,
but key work and run variance consume that margin. `gpu-resident` eliminates
CPU visibility but submits all 750 candidates per eye; it raised fixed app
work to `13.999ms`, Meta app GPU to `8.022ms`, and over-period frames to
`46.7%`. It remains a useful explicit CPU-for-GPU comparator, not a default.

The final `gpu-compute` path uses one dispatch command. Three 256-lane
workgroups, one per fixed level segment, process candidates in bounded chunks,
perform a stable workgroup prefix scan, preserve source order, write per-eye
view masks, and publish three indirect counts. The fixed RD5 workload reports
one dispatch, three workgroups, 768 nominal invocations, and no readback.

## Physical Quest decision

Quest 3 release rows use the receipted `(8,220,8)`, yaw 180 pose, RD5,
Balanced topology, `1680x1760` per eye, 72 Hz, scale 1, foveation off,
per-eye frame overlap, and actors skipped for isolated attribution.

Final timer-off fixed comparison:

| Mode | App avg / p95 | Thread CPU avg / p95 | Meta app GPU | Over period |
| --- | ---: | ---: | ---: | ---: |
| `cpu-compact` | `13.627 / 14.138ms` | `5.757 / 6.345ms` | `7.705ms` | `20.3%` |
| `gpu-compute` | `13.350 / 14.075ms` | `6.078 / 6.636ms` | `7.480ms` | `14.2%` |

Matched 20-second moving orbit with opt-in stage attribution:

| Mode | App avg / p95 | Thread CPU avg / p95 | Meta app GPU | Over period |
| --- | ---: | ---: | ---: | ---: |
| `cpu-compact` | `10.714 / 12.758ms` | `6.578 / 7.660ms` | `5.278ms` | `0.1%` |
| `gpu-compute` | `10.287 / 12.377ms` | `6.712 / 7.829ms` | `4.742ms` | `0.1%` |

Compute therefore saves `0.277ms` fixed and `0.427ms` moving app work plus
`0.225–0.536ms` Meta app GPU, while spending `0.134–0.321ms` more thread CPU.
That is the requested real balance lever. Android XR now defaults to
`gpu-compute`; an explicit selector can choose any other mode. Desktop, flat
Android, and browser retain `cpu-compact` until their own hardware evidence
supports promotion.

## Desktop continuation

A clean release continuation on the Linux desktop's Radeon 890M used the same
RD5 Balanced horizon, a fixed eye at `(8,220,8)` aimed at `(8,70,-300)`,
1280x800 native rendering, fog off, passive actors disabled, and a 120 Hz
Wayland surface. Three timer-off 15-second repeats per mode were alternated.
Both modes held the same VSync cadence: `cpu-compact` averaged `8.369ms` per
frame and `gpu-compute` averaged `8.373ms`.

The timer-off surface-encode means were `1.566ms` and `1.332ms`, but their
wide repeat ranges overlap. Two additional asynchronous timestamp repeats
reduced that CPU difference to `0.023ms`. Those timestamp rows do show a
consistent GPU signal: combined horizon time fell from `1.157ms` with CPU
compaction to `0.893ms` with compute, and total labelled GPU time fell from
`1.288ms` to `1.003ms`.

Compute therefore saves about `0.26–0.28ms` of GPU work on this desktop
adapter, but does not improve presented frame time and has no reliable CPU
win. Desktop retains `cpu-compact`; this is measurable attribution, not enough
product evidence to spend the extra compute residency by default.

The physical Steam Deck continuation completed after the device was woken.
Run
`20260729T194145Z-57b873393972-perf-matrix-trees-472406` used clean
SteamRT4 artifact
`1c672aee723840465ee83ac11a51925dfc959c126a5a7069246318b152a7e710`.
Two timer-off 15-second repeats per mode held the same 89.8 FPS cadence.
`cpu-compact` averaged `11.133575ms` per frame and `gpu-compute` averaged
`11.133561ms`: an effective tie. Compute reduced mean surface encode from
`1.974ms` to `1.934ms`, only `0.040ms`.

One asynchronous timestamp repeat per mode likewise found no material
difference. Labelled horizon GPU time was `1.071ms` with CPU compaction and
`1.057ms` with compute, a `0.014ms` difference. The compute cull dispatch is
outside the labelled horizon render-pass span, so total frame time remains the
decisive end-to-end measure. Repeat distributions overlap, and sequential
temperature and GPU-busy samples are not suitable mode attribution.

The Deck therefore retains `cpu-compact`. Compute has no measurable
native-panel product benefit there, while Quest keeps its demonstrated
compute default.

## Memory and validation ledger

- Existing admitted per-slot tree streams collectively contain 36,000 logical
  bytes for the 750-candidate fixed workload.
- `cpu-compact` and `cpu-cached` report 65,536 bytes of retained batch GPU
  capacity.
- `gpu-resident` adds a 36,000-byte logical / 65,536-byte capacity source
  arena.
- `gpu-compute` reports 131,744 bytes total: 65,536 source, 65,536 output,
  48 indirect, and 624 parameter bytes. There is no readback allocation.
- The diagnostics cache retains only counts and one coverage receipt; the
  temporary ID sets are not retained.
- Native mono and distinct-eye synthetic stereo captures were inspected for
  all promoted paths. The stable compute scan preserves source order and
  differs from matched CPU captures only within repeated native-render noise.
- The final default compute path also passes a physical Quest full-frame
  multiview sample with one dispatch, three workgroups, both eye masks, and
  three indirect draws.
- Terrain-view tests, host checks, Wasm checks, Android XR release packaging,
  and fixed/moving physical Quest validation pass.
- Headed Wayland browser composition currently reports device destruction for
  both the CPU control and compute candidate while the browser WebGPU host
  probe passes. This is a controlled composition-lane failure, not evidence
  that the compute pipeline alone fails; browser promotion remains withheld.

## Acceptance

- [x] Shared selectors preserve client boundaries and explicit overrides.
- [x] Timing instrumentation is opt-in and cumulative.
- [x] CPU cache hits avoid record materialization and comparison.
- [x] GPU resident mode performs no per-frame CPU compaction.
- [x] GPU compute uses bounded dispatches and no synchronous readback.
- [x] All modes publish exact memory/work ledgers.
- [x] Inspected native mono/stereo plus physical Quest multiview preserve tree
  ownership; browser promotion is explicitly withheld behind the controlled
  lane failure.
- [x] Physical fixed and moving comparisons decide promotion or retention.
- [x] Living horizon and performance topics record the final priority.
