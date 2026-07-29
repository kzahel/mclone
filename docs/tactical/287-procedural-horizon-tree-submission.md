# Tactical 287: Procedural-Horizon Tree Submission Experiments

Status: active 2026-07-29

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

## Acceptance

- [ ] Shared selectors preserve the current default and all client boundaries.
- [ ] Timing instrumentation is opt-in and cumulative.
- [ ] CPU cache hits avoid record materialization and comparison.
- [ ] GPU resident mode performs no per-frame CPU compaction.
- [ ] GPU compute uses bounded dispatches and no synchronous readback.
- [ ] All modes publish exact memory/work ledgers.
- [ ] Inspected mono/stereo/multiview/browser pixels preserve tree ownership.
- [ ] Physical fixed and moving comparisons decide promotion or retention.
- [ ] Living horizon and performance topics record the final priority.
