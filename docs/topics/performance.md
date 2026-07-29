# Performance Topic

Topic: `performance`

Status: active living index.

This document is the current map for native performance work. Tactical docs
remain the implementation records; this topic doc records priority, Java
alignment, current measured state, and where to look next.
The holistic accounting model for frame pacing, terrain streaming, local
integrated server work, remote-host contrast, workers, GPU upload, and debug
counter requirements lives in
[`../frame-pipeline-accounting.md`](../frame-pipeline-accounting.md).

Update this file whenever a performance slice changes the priority order,
invalidates an older recommendation, or establishes a new baseline.

Tactical
[`191`](../tactical/191-guarded-generation-planning-refactor.md) applies this
topic's A/B and frame-tail rules to a behavior-preserving worldgen planning
refactor and is now complete and Quest-proxy-clean. Exact target/dependency
work and cache/output rows stayed unchanged. Current-host release alternation
found no raw worldgen, scheduler, startup-streaming, movement, or frame-tail
regression; the final primary AVD host baseline/candidate row was
16.523/16.542 ms average, 18.531/18.620 ms p95, and 25.255/24.850 ms p99 with
zero conservation failures. One complete candidate `host`/`auto` pair also
passed the identical workload. On the current Apple host, AVD `host` selects
Apple M4 Pro Vulkan while `auto` selects software SwiftShader; retain them as
separate adapter-specific lanes, with `host` primary and `auto` a
compatibility/stress canary. Repeated AVD attempts also showed large host and
emulator-lifecycle variance, so no numeric AVD policy gate was promoted. The
known SwiftShader black-region artifact remains. Physical Quest RD5
orbit/churn is still pending and remains the final hardware gate; AVD numbers
are relative Android/shared-path evidence, not standalone Quest evidence.

## Quest Procedural-Horizon Baseline

Tactical
[`277`](../tactical/277-quest-procedural-horizon-performance.md) establishes
the first full-quality procedural-horizon Quest 3 baseline at RD5, 72 Hz,
`1680x1760` per eye, render scale 1, foveation off, and the production per-eye
frame-overlap path.

Before culling, stationary exact/composed/exact measured:

| Lane | FPS | App work avg / p95 | App GPU | Headroom avg |
|---|---:|---:|---:|---:|
| exact A | `72.00` | `5.397 / 6.175ms` | `2.330ms` | `8.492ms` |
| composed | `51.91` | `19.157 / 20.313ms` | `11.906ms` | `-5.268ms` |
| exact repeat | `72.00` | `5.382 / 6.404ms` | `2.267ms` | `8.506ms` |

The shared horizon renderer was submitting all 160 resident tiles to each eye,
including tiles hidden by finer clipmap levels and outside the physical-eye
frustum. Commit `99d6c5b6` conservatively culls those tiles and retains a
16-block vegetation-crown margin. The synthetic stereo reference remains
byte-identical.

Post-change stationary composed repeats draw 27–28 terrain tiles and hold
`72.01 FPS`, `10.65–10.78ms` average app work, `11.57–11.77ms` p95,
`5.63–5.71ms` Meta app GPU, and zero over-period frames. This is the current
stationary acceptance baseline.

Continuous presentation is close but not locked. Settled composed orbit
repeats measure `71.81 FPS`, `11.19–11.23ms` average app work,
`13.46–13.73ms` p95, and `2.2–2.8%` over-period frames. A five-minute
`34.4`-block/second composed flight measures `71.70 FPS`, `13.944ms` p95, and
`5.6%` over-period frames while Meta app GPU is only `4.748ms`.

Those RD5 renderer and bounded-persistence results remain valid, but a later
RD7 flight planned for 20 minutes reproduced low-memory termination after
about 12 minutes and 25 kiloblocks. A two-minute diagnostic measured Features
at `42.916/s`, Light at `20.266/s`, and 1,026 pending unbounded copied-input
Light statuses while the server-update queue stayed empty.

Tactical
[`279`](../tactical/279-chunk-lighting-admission-and-backpressure.md) closes
that P0 with four-at-a-time Player promotion, keyed/cancellable Light demand,
request tokens and Light tickets, shared raw inputs, an 18-status / 64 MiB
mailbox lifetime bound, fixed scheduler history, and a 4,096-item bound on the
adjacent native-client deferred payload owner found during hardware
acceptance. The final physical Quest 3 RD7 flight completed 20 minutes and
41,277 blocks normally, kept admitted Light ownership below 10.7 MiB, published
Features and Light at matching `26.46/s`, and showed a reclaiming
working-set plateau rather than distance-proportional growth. The complete RD7
view converged in `17.772s` after stopping, and the 1.60 GB pulled database
passed integrity checking with 31,960 chunk records.

The exact final RD5 churn and RD7 flight rows pass their absolute frame gates.
Settled orbit still has the pre-existing presentation tail: the adjacent
parent already missed RD5 p95 and RD7 p95/over-period limits, while the final
candidate retains near-threshold RD5 work and one isolated over-2x RD7 frame.
That gate is not waived, but it is no longer a reason to expand scheduler or
Light ownership.

The 2026-07-28 post-closeout A/B removed a dynamic-scene confound. Exact-only
parent/final 45-second RD5 orbits with actors skipped measured
`4.918/4.841ms` average app work, `8.127/8.005ms` app-work p95,
`3.275/3.271ms` average thread CPU, and `4.888/4.887ms` thread-CPU p95.
Stable foreground cost is unchanged even though final Light request count rose
from 37 to 70. The final settle time also rose from `19.627s` to `33.186s`, so
request fragmentation remains a useful-throughput/setup concern rather than a
frame-time reason to relax memory bounds.

The explicit LOD-on control clarifies the product problem. On
`mclone-overworld-v1`, exact/composed actor-skipped orbits measured
`4.068/10.723ms` average app work and `4.858/12.889ms` p95. The composed lane
was horizon-active and target-ready and spent only `0.2%` of frames over the
period. Restoring ten actors raised composed work to `12.252ms` average,
`15.151ms` p95, and `16.3%` over-period. Earlier accepted composed rows had
only six actors. Actor-skipped rows are attribution controls, never product
acceptance; normal actors plus LOD remain binding.

Commit `41fc9fae` addresses the discovered route defect: cow entities carried a
prepared figure ID but were rejected by a stale player/chicken whitelist and
fell through to whole-mesh CPU baking. Capability-driven admission landed,
and `32fcffaf` subsequently instanced compatible prepared figures. The
isolated lane improves ten cows by `15.9x` versus legacy and 1,000 animated
cows from `9.184ms` to `1.939ms` versus the non-instanced prepared path.

The first post-instancing Quest actor control was invalid: its
`5.954/8.864ms` actor-skipped row had no procedural horizon or proxy trees, so
it was not the same scene minus actors. The corrected 45-second composed
control measures `14.485/18.137ms` average/p95 app work, `8.316/9.679ms`
thread CPU, and `6.684ms` app GPU. The ten-actor row measures
`14.384/17.507ms`, `8.523/9.729ms`, and `7.052ms`, respectively. That is
`-0.101ms` average app work, `+0.207ms` average thread CPU, and `+0.368ms`
reported app GPU: a sub-millisecond actor signal dominated by single-run
variance, not the previously claimed `8.430ms` regression.

The explicit fog/LOD matrix now identifies the binding feature. With actors
skipped, RD5 exact Off/Natural measures `4.771/4.943ms` average app work,
while composed Off/Natural measures `14.067/14.345ms`. Natural fog adds only
`0.172–0.278ms`; composed terrain adds `9.296–9.402ms`, about `4.96ms` thread
CPU and `3.4–4.0ms` reported app GPU. The procedural horizon, not fog or ten
prepared cows, is the current RD5 target.

The full execution and exception disposition are in
[`chunk-lighting-admission-and-backpressure.md`](chunk-lighting-admission-and-backpressure.md).

The independent horizon experiment is complete under coordinating Tactical
[`280`](../tactical/280-xr-multiview-render-path-workstream.md), which also
owns safe live XR path selection and the final keep/default/remove decision.
Focused child Tactical
[`278`](../tactical/278-quest-procedural-horizon-multiview.md) adds the real
two-layer horizon and its matched device comparison. Multiview cuts average
thread CPU from `8.523ms` to `5.771ms` versus dual per-eye but increases app
GPU from `7.052ms` to `9.244ms` and app work from `14.384ms` to `17.053ms`.
Dual per-eye remains the default; all three live modes remain available for
future optimization without retaining an inactive target family.

Tactical
[`282`](../tactical/282-quest-procedural-horizon-quality-scaling.md) adds a
fixed synthetic-stereo altitude lane so the physical headset's resting pose
cannot hide the horizon. The release Quest 3 RD5 actor-skipped exact-only row
measures `3.383/3.723ms` average/p95 app work and `0.900ms` app GPU. Two
full `10/1` repeats measure `16.864–17.102ms` average,
`17.992–18.028ms` p95, `9.984–10.503ms` app GPU, and
`98.6–100%` over-period. They draw 34–35 terrain tiles and 523 proxy trees.
This more exposed stress view explains why the earlier headset-down captures
understated the altitude cost; it does not replace moving product lanes.

The quality matrix rejects several tempting but ineffective fixes. Atlas
sampling off, high fixed foveation, classic fog, a 32K cap, and render scale
`0.75` are neutral or worse. Eight levels save `24.6 MiB` but only about
`0.9ms`; six levels already recover full GPU cost. Four levels with trees off
holds 72 Hz at `12.833/13.387ms`, `0.1%` over-period, `7.548ms` app GPU, and
`49.2 MiB`, but inspected pixels lose distant water/mountains and all proxy
vegetation. It is an explicit performance tier, not a default.

## High-Priority Known Performance Issues

This is the first pickup list for measured, broadly applicable performance
work. Entries here must distinguish an existing engine cost from the feature
that happened to expose it, name the current owner, and describe a bounded
first improvement. Start here when looking for high-value, low-hanging work.

### HP-0: Bound Live Frame Accounting Cost

**Priority: immediate. Status: corrected, Steam Deck soak-clean, and Quest
overhead revalidated. Scope: shared live native frame accounting, not world
simulation.**

The old always-on `FramePipelineAccountant` recorded every observation in an
unbounded `FrameAccumulator`, then rebuilt percentile inputs and sorted both
percentiles and all historical worst-frame candidates whenever it published
the next report. Live clients published that rich report every frame. The
result was growing resident memory and per-frame work that increased with
process uptime; a static title menu exposed the defect but did not cause it.

The implemented correction:

1. uses O(1), allocation-free steady-state live frame recording with separate
   monotonic frame identity;
2. maintains lifetime counts, sums, extrema, budget tiers, and conservation
   failures;
3. retains 512 recent observations for rolling percentiles;
4. maintains the configured fixed top-K worst-frame detail;
5. sends a lightweight per-frame budget signal distinct from the rich
   diagnostic report;
6. publishes the rich report once per 30 frames; and
7. keeps exact finite benchmark accumulation but defers rich report
   construction until the measured interval has ended.

The fixed SteamRT4 RD13 aerial run stayed at 89.98-90.01 FPS through ten
minutes. `VmData` stayed exactly 792,936 KiB across the measured four-to-ten
minute interval, RSS page residency flattened, and a late `perf` sample had no
frame-accounting symbol above 0.5%. The matching unbounded run declined from
about 87 FPS at 2:40 to about 65 FPS at 5:28 while RSS continued growing; its
late profile spent roughly 29% of all sampled process cycles cloning and
sorting frame history.

Preserve the measurement semantics and overhead ceiling in
[`../frame-pipeline-accounting.md`](../frame-pipeline-accounting.md). The
menu-first lifecycle and idle sanity gate are tracked in
[`client-entry-lifecycle.md`](client-entry-lifecycle.md).

The 2026-07-24 Quest pass found that its finite exact collector was still
rebuilding the growing rich report in `after_frame`, outside the reported
OpenXR frame-work boundary. At identical frozen RD10 geometry this suppressed
actual submission cadence from `1440` to `925` frames per 20 seconds while
remaining invisible in `app_work_*`. Exact-on-demand publication restored
`1440` submissions. The active RD5 traversal accounting on/off guardrail then
measured app-work p95 `5.669/5.750ms` at `72.01/72.00 FPS`, revalidating the
cross-platform `<= 0.2ms` ceiling. A constructor audit also moved the
offscreen host to bounded live mode, changed desktop startup report replay to
one final publication, and made the flat Android pacing probe restore bounded
live accounting after its one on-demand exact report.

### HP-1: Extend Prepared Actor Scaling

**Priority: conditional follow-up. Status: stable entity figures are
capability-routed and per-figure instanced as of 2026-07-28; the corrected
2026-07-29 physical Quest control finds no release-blocking ten-actor cost.
Scope: general actor rendering, not embedded worlds. CPU-baked fallback
cleanup and prepared draw submission are no longer cow-path blockers.**

Tactical 131 already fixed the old per-eye/per-frame GPU allocation defect.
`ActorMeshCache` now owns reusable CPU scratch plus persistent, grow-only
vertex and index buffers, and the second eye reuses the first eye's prepared
geometry. Do not reopen or duplicate that completed resource-lifetime work.

The fallback invalidation remains too coarse. `ActorMeshCache::prepare` in
`native/crates/mclone-render/src/entity.rs` compares the complete
`[ActorInstance]` list. Any position, rotation, walk-distance, or figure-pose
change then:

1. CPU-rebuilds the entire combined vertex and index mesh;
2. serializes the complete vertex and index arrays; and
3. uploads both arrays to the persistent GPU buffers.

A single moving actor therefore rewrites stationary actors and re-uploads
unchanged indices. Tactical 179 made this general cost easy to see but did not
create it: its roughly six-to-seven-second joined-player probes recorded
105/116 cumulative native and 111/103 desktop/mobile browser mesh rebuilds and
uploads while GPU capacity stayed bounded at 589,824 bytes. There was no leak,
queue growth, or feature-off regression. The risk is proportional CPU and
upload work as visible actor count, animation cadence, browser load, or XR
refresh rate grows.

Pre-fix physical Quest attribution made that risk release-relevant. In the
same LOD-on RD5 orbit, suppressing ten actors reduced average app work from
`12.252ms` to `10.723ms`, p95 from `15.151ms` to `12.889ms`, and average
thread CPU from `9.363ms` to `8.258ms`. The no-actor row passes the main p95
and over-period limits; the normal-actor row does not. This proves material
actor-enabled cost. The 2026-07-28 investigation found the concrete cow-path
cause: both prepared-resource creation and prepared-actor admission still had
the original player/chicken whitelist. Cow joined render-session figure mapping
on 2026-07-24, but that later promotion did not update either whitelist. Stable
cow entities therefore fell through to the CPU-baked combined mesh, rebuilding
and uploading all cow vertices and indices whenever any cow moved.

Commit `41fc9fae` removes figure-name admission. Every stable
`ActorInstanceId::Entity` with a prepared `Figure` now uses immutable compiled
geometry and world-local actor/palette records when that figure resource is
available. Local and remote player identities deliberately remain on their
player-specific legacy route; debug cubes, items, unsupported figures, and
actors without stable entity identity also retain the fallback. Exact unchanged
actor input now reuses its prepared actor and palette state without pose
evaluation or queue writes.

The new deterministic headless `actor_render_perf` lane isolates actor
rendering and can select prepared or legacy admission, animated or stationary
input, cow/chicken/mixed figures, and arbitrary actor counts. Five clean release
runs on `41fc9fae`, Linux/Radeon 880M, measured:

| Workload | Prepared avg / p95 | Legacy avg / p95 | Legacy upload / frame | Relative avg |
|---|---:|---:|---:|---:|
| 10 animated cows | `0.208 / 0.262ms` | `3.302 / 3.525ms` | `7.84 MB` | `15.9x` faster |
| 100 animated cows | `0.837 / 1.015ms` | `31.782 / 32.192ms` | `78.38 MB` | `38.0x` faster |

Prepared mutable allocation was `1.39 MB` at ten cows and `1.77 MB` at 100,
versus `36.43 MB` and `403.48 MB` in the legacy route. At 1,000 prepared cows,
animated input measured `9.184 / 9.656ms` average/p95 and performed 120,000
pose evaluations over 120 frames. Identical stationary input measured
`1.290 / 1.369ms`, with 120,000 unchanged-record reuses and zero pose,
palette, or actor writes. Both still issue one draw per actor, so instancing is
the next credible high-count optimization. These numbers include a synchronous
GPU wait and no terrain, scene simulation, or OpenXR presentation; they are
path attribution and scaling evidence, not Quest acceptance.

Commit `32fcffaf` completes that instancing experiment. Actors sharing a
prepared figure now use one instance bucket and one draw per compatible
material pass. Every vertex still carries its rigid `part_id`; the instance
selects its own actor transform and the base of its independently evaluated
part-matrix palette in a shared texture. Actors can therefore have unrelated
animation phases without splitting the batch. Affine 3x4 packing reduces both
palette traffic and actor-record traffic, and startup-precomputed engine-space
clip channels remove repeated coordinate and Euler-to-quaternion conversion
from presentation-rate evaluation.

Five clean release runs on the same Linux/Radeon 880M host and 120/30-frame
protocol measured:

| Animated cows | Instanced avg / p95 | Previous avg / p95 | Draws / frame | Pose / upload / poll |
|---:|---:|---:|---:|---:|
| 10 | `0.145 / 0.189ms` | `0.208 / 0.262ms` | `1` | `0.015 / 0.006 / 0.094ms` |
| 100 | `0.373 / 0.428ms` | `0.837 / 1.015ms` | `1` | `0.146 / 0.026 / 0.170ms` |
| 1,000 | `1.939 / 2.594ms` | `9.184 / 9.656ms` | `1` | `1.150 / 0.195 / 0.570ms` |
| 2,000 | `4.135 / 4.659ms` | — | `1` | `2.137 / 0.332 / 1.640ms` |

The 1,000-cow result is `4.74x` faster on average. Its five average-frame
samples ranged from `1.656ms` to `2.336ms`, so the table does not hide host/GPU
scheduling variance. The stationary 1,000-cow control improved from
`1.290/1.369ms` to `0.531/0.569ms`, retained zero pose/upload work, and also
used one draw. The remaining animated CPU cost is now approximately
`1.15ms/1,000` cows for exact pose evaluation; the full-detail workload still
executes 528,000 vertices and 792,000 indices. GPU pose expansion and actor LOD
are the next distinct high-count levers, not further draw-call cleanup.

[`actor-rendering-performance.md`](actor-rendering-performance.md) now owns the
actor-specific memory model, benchmark controls, ordered future work, and
acceptance criteria. Its current order is measured hybrid sparse/dense bucket
uploads, capability-gated GPU palette expansion, projected-size actor LOD, and
only then bounded CPU-baked fallback topology reuse. Quest route/stage and
actor-pass GPU counters remain useful diagnostic hardening, but no longer
precede active procedural-horizon work. Update that topic rather than adding
another actor TODO list here; this section retains only the cross-system
priority and concise evidence.

Preserve Tactical 179's ownership contract: immutable atlas/figure/pipeline
resources may be shared, but mutable actor caches remain per drawable world.
Useful references are Tactical
[`131`](../tactical/131-quest-cpu-gpu-overlap-and-frame-cost-hygiene.md#finding-2-the-actor-pass-allocates-fresh-gpu-buffers-per-eye-per-frame),
Tactical [`179`](../tactical/179-composable-world-presentation-and-live-preview-actors.md),
[`compiled-figure-rendering.md`](compiled-figure-rendering.md), and
[`../entity-architecture.md`](../entity-architecture.md).

### HP-2: Reuse Procedural-Horizon Vertex Work

**Priority: immediate measured optimization. Status: indexed terrain, batched
proxy trees, and prepared vertices are promoted by Tactical
[`283`](../tactical/283-procedural-horizon-geometry-and-submission-reuse.md)
on 2026-07-29. Tactical
[`284`](../tactical/284-opt-in-gpu-pass-attribution.md) now identifies the
full fixed-altitude stress view's binding GPU and adjacent CPU owners. Scope:
shared `mclone-terrain-view` rendering, not Quest-only policy.**

One shared 49,152-byte `u16` grid now submits the same 24,576 indices against
4,225 logical vertices per tile. The alternating fixed Quest mean saves about
`0.20ms` app work and `0.14ms` reported app GPU, much less than the theoretical
5.8x logical-vertex reduction, while adding about `0.20ms` thread CPU.
Byte-identical native mono and stereo captures plus the negligible fixed cost
justify promotion, but post-transform reuse alone is not the main solution.

Visible proxy vegetation now compacts to two bounded eye products and settles
at three draws, writes, binds, and buffer selections instead of 25–32.
The retained cache owns 65,536 bytes. A matched repeat reduces average/p95 app
work from `16.886/17.810ms` to `16.451/17.104ms`, thread CPU from
`7.691/8.591ms` to `7.515/8.200ms`, and app GPU from `10.341ms` to
`9.946ms`. Whole-record ownership and submitted instance/vertex counts remain
unchanged.

The remaining indexed row justified a prepared cache. GPU compute stores
stitched world height and derived light in one 16-byte record per logical
vertex when a slot is filled or its seam role changes. The 160 committed and
70 transition slots add exactly `15,548,000` bytes; full fixed residency rises
from `128,990,456` to `144,538,456` bytes. Exact-only remains
allocation-free.

Prepared fixed Quest work improves from `16.474/17.185ms` average/p95 to
`15.727/16.663ms`, thread CPU from `7.484/8.173ms` to
`7.348/8.026ms`, and app GPU from `9.937ms` to `9.513ms`. A moving orbit
improves from `12.164/15.764ms` to `12.017/15.560ms` and reduces
over-period frames from `27.7%` to `21.6%`. It prepares 117 entering or
seam-role tiles in 30 seconds, about 3.9 per second, with no settled
dispatches. This clears the refill-tail promotion gate.

Tactical 284 adds strictly opt-in, bounded asynchronous pass timestamps across
window and XR paths. In two fixed-pose full-horizon Quest repeats, the labelled
GPU total is `9.787–10.151ms` and differs from Meta app GPU by only
`-0.128` to `+0.221ms`. The combined procedural-horizon pass is
`9.294–9.619ms`, about 95% of labelled work. Sky, exact opaque/translucent,
and two actors total about `0.49–0.53ms`; settled prepared compute is normally
absent.

The matched trees-off row leaves the latest-eye ground submission unchanged
at 53 draws, 1,302,528 indices, and 223,925 logical vertices. It still spends
`8.952ms` in the horizon pass. Proxy trees contribute about `0.50ms` GPU
across the two repeats and are not the binding GPU owner.

Do not prioritize render bundles or broader draw submission reuse for the
ground path. Active Tactical
[`285`](../tactical/285-procedural-horizon-adaptive-topology.md) has landed a
bounded seam-compatible `1x/2x/4x` index ladder while retaining the same
sampled/prepared tile records and adding only 15,360 global index bytes.
Quality remains byte-identical to the old stride-one path.

The fixed elevated Quest curve sweep confirms that submitted topology is the
binding lever. Quality/balanced/performance submit
434,176/196,096/150,016 triangles and report
`9.558/7.603/6.841ms` app GPU. Their app-work averages are
`13.770/12.584/11.590ms`, with `30.6/0.1/0.0%` over-period frames.
Balanced preserves the stronger silhouette and saves 1.955 ms GPU; performance
is the accepted pressure floor and saves 2.717 ms. Both feed the completed
opt-in shared adaptive controller, while the static default remains quality.
Quest in-pass timestamp writes remain rejected because they do not bracket
deferred tiled raster completion.

The adaptive controller uses existing completed-frame work and display period,
not timestamps or readbacks. At 72 Hz the fixed elevated stress view steps
quality to balanced and settles at `12.580/13.167ms` average/p95 app work,
`7.607ms` Meta app GPU, and `0.1%` over-period frames, matching the fixed
balanced curve. At 90 Hz it reaches performance and improves to
`11.006/11.760ms` and `6.705ms` GPU, but still has `34.2%` over-period frames:
the retained floor cannot fully hold that stress view at 90 Hz. A 72 Hz moving
orbit steps down during initial pressure, then returns balanced to quality
after sustained headroom, ending at `9.741/12.178ms`, `4.917ms` GPU, and
`0.2%` over-period frames.

The policy degrades after eight EWMA-over-budget frames, recovers only after
360 materially under-budget frames, and holds a 180-frame cooldown. Prepared
refills pause evidence, and settled rows report zero preparation dispatches.
Headed WebGPU also selects balanced from a quality ceiling and produces
inspected continuous composed pixels. Tactical
[`285`](../tactical/285-procedural-horizon-adaptive-topology.md) is the
execution record.

Tactical
[`287`](../tactical/287-procedural-horizon-tree-submission.md) closes the
separate proxy-tree CPU investigation. The apparent multi-millisecond tree
submission cost was mostly invariant diagnostics: rebuilding ownership ID
sets and the vegetation coverage receipt cost about `1.57ms` per stereo
frame. Generation-keyed reuse reduced fixed CPU-compacted render-thread work
from `7.506ms` to `5.814ms`; the actual visibility and instance copying total
only about `0.061ms` per stereo frame.

Five shared modes remain explicit comparators. Keyed CPU product reuse is
neutral, and GPU-resident direct drawing loses on GPU-bound Quest. Stable
compute compaction is a useful real balance lever: timer-off fixed Quest RD5
improves from `13.627/7.705/5.757ms` app/GPU/thread CPU with CPU compaction to
`13.350/7.480/6.078ms`; moving orbit improves from
`10.714/5.278/6.578ms` to `10.287/4.742/6.712ms`. Android XR therefore
defaults to one-dispatch compute while retaining an explicit CPU mode for
CPU-bound devices.

A clean Radeon 890M desktop continuation at 1280x800 and 120 Hz finds no
presented-frame difference: three timer-off repeats average `8.369ms` with CPU
compaction and `8.373ms` with compute. Asynchronous attribution does show a
small consistent GPU saving: combined horizon work falls from `1.157ms` to
`0.893ms`, while CPU encode differs by only `0.023ms`. Desktop therefore keeps
CPU compaction; the measured GPU gain is too small to justify a default change
without a product frame-time benefit. The new `steamdeck:matrix:trees` lane
then completed on the physical Deck. Two timer-off repeats per mode were an
exact cadence tie at `11.134ms` and 89.8 FPS. Compute changed mean encode by
only `0.040ms`; asynchronous attribution changed labelled horizon GPU time by
only `0.014ms`. The Deck therefore also retains CPU compaction. Flat Android
and browser retain CPU compaction pending their own physical evidence.

## Current Baseline

Current validated slice: native block render-facts parity after non-cubic model
AO render parity. The movement-frame probe remains under budget, cold startup
lighting is no longer dominated by the sky graph drain, the dark foliage-top
render bug is fixed, the textured chunk shader uses Java's default lightmap
curve, and model faces now get Java-shaped mesh-side AO including non-cubic
shape weighting plus current-block `BlockStateBase.Cache` render facts.

Latest 120 Hz release movement-frame probe was captured during that slice at:

```text
/tmp/mclone-render-facts-movement-frame-release.json
```

Summary:

| Metric | Value |
|---|---:|
| probe mode | `movement_walk` |
| target | `120 Hz` / `8.333 ms` |
| frames | `240` |
| movement speed | `32 blocks/sec` |
| over-budget frames | `0 / 240` |
| p95 frame | `4.128 ms` |
| p99 frame | `5.889 ms` |
| max frame | `8.250 ms` |
| initial face count | `121,222` |
| initial index count | `727,332` |
| average headless frame | `2.887 ms` |

Release timedemo from the same slice:

| Metric | Value |
|---|---:|
| frames | `240` |
| scene build | `1,491.873 ms` |
| section count | `1,296` |
| face count | `405,407` |
| index count | `2,432,442` |
| average frame | `2.739 ms` |
| max frame | `13.450 ms` |
| average drawn sections | `90.167` |
| max drawn sections | `125` |

Interpretation: Java `canOcclude=false` for leaves/glass-style blocks raises
mesh face pressure because leaves no longer cull adjacent hidden solid faces.
The release movement-frame lane remains within 120 Hz budget, and timedemo
stays in the existing renderer envelope. Treat the higher face count as the new
baseline for Java-style leaf non-occlusion.

For durable historical trends, use [`../performance-records.md`](../performance-records.md).

Tactical 168 Slice 7d changed probe ownership, not the JSON contracts:
timedemo, startup-streaming, frame-budget, and movement-frame now drive the
same shared Mono scene host as desktop through `OffscreenDriver`. Timedemo and
both frame-probe pre/post key-set comparisons are exact, and
frame-budget/movement retain their 1,936-section initial target and accounting
meanings. Timedemo no longer builds the retired
static tracking-halo batch, so its resident/drawable counts and culling sample
set moved to the host's actual target. Do not compare its old numeric baseline
as a regression threshold; capture a fresh release-mode baseline before the
next performance judgment. The detailed migration evidence and debug sample
are recorded in [`168`](../tactical/168-unified-native-scene-host.md#slice-7-desktop-flat-onto-the-host-delete-flatclientdriver-orchestration).

Slice 7e moved XR camera-commit attribution into the shared optional
`EngineCameraCommitTiming` output. The existing XR locomotion/report fields and
their meanings are unchanged; this is instrumentation ownership convergence,
not a new performance baseline.

Tactical 166's shared resident-tile experiment completed through Slice 4 and
recorded useful Quest/browser evidence, but its synthetic chunk-based Far LOD
consumer was retired by Tactical 245. The retained generic budget controller,
normal render-section workers, and resident upload coordination remain active.
Future distant-terrain performance work starts from a new bounded,
footprint-growing hierarchy; it must not resume Tactical 162's reduced-real
chunk producer.

Standalone Quest Android XR is not covered by the desktop/headless
movement-frame, timedemo, or desktop-hosted OpenXR baselines. Track headset
frame pacing, real OpenXR refresh state, overlay diagnostics, and standalone
Quest baseline work in
[`096`](../tactical/096-android-xr-quest-performance.md). The first moving
Quest probe is automated no-clip flight at walking-like speed, with
render-distance scripts for 1, 5, and 10, current OpenXR refresh reporting,
and max-stage timing attribution. Durable headset rows live in
[`../quest-standalone-performance-records.md`](../quest-standalone-performance-records.md).
On-device `XR_META_performance_metrics` data initially suggested the RD10 frozen
lane had GPU headroom (`7ms` app GPU at `58%` utilization) while per-eye CPU wall
was `~21ms`. **E1 (2026-06-29, in-stream wgpu GPU timestamps) revised this:** the
blocking stereo poll wait is real GPU execution (`~10.7ms` both eyes, matching
the poll within `~0.5ms`), the Meta `app/gpu_frametime` counter under-reported,
and the frame is a balanced serial `CPU(~9ms) + GPU(~10.7ms)` — so CPU reductions
cannot hit 72Hz alone and CPU/GPU overlap plus GPU-side reduction become the key
levers. The attribution,
confidence levels, Playbox cross-check, and the landed diagnostic +
shared-records slices live in
[`099`](../tactical/099-android-xr-rd10-render-cost-attribution.md). The ordered
remaining plan — container-bound-cull diagnosis, cache prepared records across
frames, flatten cull/encode off `BTreeMap`, single shared dual-frustum cull,
stereo multiview encode, then batching / CPU-GPU overlap, plus the ship-distance
decision — lives in
[`106`](../tactical/106-android-xr-static-render-cpu-reduction.md). The unsafe
single-submit slice was reverted by `d0c5161` after headset validation exposed a
left-eye projection/uniform-lifetime bug; the new gating plan is
[`107`](../tactical/107-xr-stereo-uniform-ownership-and-multiview.md): orphaned
E1/E2 perf surfaces have been removed/fenced, and all current per-view
renderers now have slotted uniform/view-data ownership. Headset validation
confirmed the per-eye-submit baseline after that migration, and a desktop
one-submit slot proof exists. Multiview then landed and was validated on Quest.
Corrected Playbox-style busy/free metrics show it is average-app-work flat
because it still renders the per-eye union, though it improves p95/over-period
tail behavior; production stays on masked per-eye submit. For Quest perf rows,
compare `MCLONE_ANDROID_XR_PERF_HEADROOM` `app_work_*`, `headroom_*`, and
`app_over_period_*`. Legacy `frame_avg_ms` mostly tracks compositor-paced frame
cadence at the selected refresh rate and does not measure headroom. With the
cheap CPU wins (Slices F/G/H) landed and RD10 only borderline, the active plan
pivots to the `~10.7ms` GPU floor and CPU/GPU overlap in
[`117`](../tactical/117-android-xr-rd10-gpu-floor-and-frame-overlap.md):
fill-vs-geometry probe, render-scale, fixed-foveated rendering (accepted by the
runtime but no measured win), a solid render layer that drops the
early-Z-defeating `discard`, frame overlap (E4), batching, greedy meshing, app
spacewarp, and a ship-distance decision. 096/099/106/107 are closed references.

Current throughput strategy, as of the July 4 baseline pass, lives in
[`142`](../tactical/142-throughput-policy-with-quest-rd5-guardrail.md). Optimize
desktop native startup-streaming throughput at RD10/RD15, keep Quest OpenXR RD5
settled-orbit clean as the safety guardrail, and use Quest RD7 settled-orbit as
the pressure check. RD5 is not a throughput benchmark; it is the lower-distance
control that catches fixed XR/render regressions while desktop throughput work
changes shared worker/admission policy. The 142 revision attributes current
desktop throughput to the server publication valve — `1` feature chunk and `1`
light status published per **gameplay tick** (20 Hz), with the next feature job
gated on full publication of the previous one — capping production near `20`
chunks/sec (measured `13.5`-`17.1` across RD5-RD20). A reverted 2-line
publish-budget prototype (`1` → `32`) validated the model on 2026-07-04:
desktop RD10 full-view-ready `27.54s` → `9.23s` and playable entry `1.08s` →
`0.30s` with unchanged frame pacing; host-only cadence `60/20/60` measured
worse and is a retired lever; compile workers `2` left the bulk mesh drain
flat. This proves a desktop throughput bottleneck, not a Quest optimization by
itself: the Quest question is whether a larger publication drain remains safely
buffered by the 72 Hz client/render budgets or leaks through as server runner
spikes, update queue age, dirty/prepare/upload tails, or dropped-frame deltas.
The ownership split matters: in local integrated play, terrain/features, light,
publication, persistence, client apply, mesh/upload, and render all compete for
the same device CPU; in remote/multiplayer play, terrain/features/light/
publication/store move to the host while the headset still pays
network/decode/apply, mesh/upload, and render. Backpressure is the target shape
for decoupling those stages, but it must be proven with queue-age and
frame-pacing evidence before opening shared levers on Quest. The 2026-07-05
waterfall pass strengthened that split: desktop RD10/RD15 still scale at about
`19` target chunks/sec with empty client update queues, while Quest RD5
local-integrated chunk-view churn stays mostly paced (`skipped_delta=0`,
`app_work_p95=12.631ms`) but already shows update queue age (`167ms`),
upload/accept backpressure, and one `2x` frame. The remote-dedicated contrast
is not yet valid because the remote path still ignores `SendOnly` and does not
surface the needed client/network/update counters.
The follow-up fixed-count sweep on the same day showed the desktop full-view
gain saturates early: publish budget `4` moves RD10 from `27.492s` to
`9.681s`, while budgets `8/16` are flat and `32` adds tail risk. Under budget
`4`, disabling lighting only improves full-view to `8.154s`, but
`--render-compile-workers 2` cuts render quiescence from `20.089s` to
`11.412s` with no workers-4 gain.
The new raw/server ceiling split prevents misreading that desktop-shaped result
as a hardware limit: raw RD10-footprint feature generation is `551.5`
chunks/sec cold (`1243.2` warm), server-only loading is `126.7` chunks/sec with
lighting off, and server-only loading with light is `40.6` chunks/sec before
any client mesh/render work.
Next decomposition is the remaining render tail: persisted server reload now
measures RD10 view-ready at `0.523s` from in-memory records and `0.572s`
through temp SQLite, both from `625` already-lit records with no
worldgen/light work. Mesh CPU-only from persisted snapshots is measured at
`11.037s` for `8464` RD10 target sections, while GPU upload-only for the same
RD10 prebuilt mesh footprint is `0.133s` for `360 MB`. Tactical 150 then split
the apparent RD10 long tail: live seed `12345` quiescence was dominated by
scheduled lava/fluid simulation, not renderer throughput. With scheduled fluids
frozen and the conservative render compile queue-depth default
(`workers=1`, `max-pending=4`), clean Slice 5 RD10 startup-streaming reaches
full target view in `9.14-9.18s`, RD15 reaches full view in `19.43s`, and
persisted RD10 reaches actionable target render quiescence in `4.925s`.
Tactical [`153`](../tactical/153-vanilla-shaped-chunk-pipeline-capacity.md)
then closed the broad capacity/valve pass: shared render compile capacity now
exists but remains explicit/context-gated, retained-light redundant rechecks are
filtered, and publication count caps became cost-derived grants. The remaining
fresh-startup ceiling is not another generic pipeline valve; it is serial
sky-light graph/storage compute. Treat future work here as lighting-specific
unless a new measurement row re-promotes a capacity or frame-pacing valve.
Remote/local host-mode treatment stays with
[`151`](../tactical/151-remote-inbound-update-pipeline.md), and Quest soak /
RD7/RD10 pressure stays with the Quest pacing tacticals.
See the publication-valve record in
[`../performance-records.md`](../performance-records.md).

### Steam Deck RD10+ priority revision

Tactical
[`232`](../tactical/232-steam-deck-rd10-plus-performance.md) now owns the
physical native-panel campaign. Its accepted bookkeeping, ticket-cache,
stable-record, column-readiness, shared-terrain-arena, and holder-plan series
moved RD13 top-down traversal from the original 46.1 FPS baseline into the
83.6-85.6 FPS range while preserving equal travel and publication work. The
arena/multi-draw slice cut terrain encode p95 from 4.18 to about 0.8 ms
without raising GPU terrain p50. Generation-gated holder plans then cut
reconciliation p95 from 3.77 to 1.10 ms. Per-section draw encoding and full
holder reapply are no longer the first Deck bottlenecks.

The current Deck pickup order is:

1. Reduce accepted-section cull/occlusion traversal, currently about
   1.3-3.4 ms p95 across RD5-RD13. The tested coarse region hierarchy was
   reverted because it saved only 0.04 ms at RD13.
2. Replace the retained plan's full runtime-target admission scan only if a
   bounded ready-candidate queue can preserve persistence/load retry and
   generation ordering. Its current p95 scales from 0.26 ms at RD5 to
   1.16 ms at RD13.
3. Attribute RD10/RD13 frame and GPU tails separately from steady terrain
   execution. RD13 terrain GPU p50 is about 2.6 ms while its traversal p95 can
   reach 10.6 ms, consistent with bursty mesh publication/upload rather than
   a steady fill-rate ceiling.
4. Keep fluid-remesh work measured, but do not add another generic coalescing
   layer. Final stationary evidence combined 2,105 mutations into 418 meshes
   with zero stale compiles; a future change first needs a counter proving
   duplicate accepted meshes for one effective revision.

On the measured artifact, stationary RD5-RD13 hold 90 Hz. Equal-distance
top-down traversal holds 89.9 FPS at RD5, 89.8 at RD8, 89.5 at RD10, and
83.6-85.6 at RD13. Use RD8 as the current refresh-rate-average handheld
default class, RD10 as a near-90 quality option with tail risk, and RD13 as
stress/quality rather than a 90 Hz promise. A release-shaped control showed
no systematic `perf-diagnostics` overhead. The detailed hashes, matrix rows,
pixel evidence, and rejected candidates remain in Tactical 232 and
[`steam-deck-test-bed.md`](steam-deck-test-bed.md).

## Priority Queue

| Priority | Work | Java-shaped | Tactical | Status | Why It Matters |
|---|---|---:|---|---|---|
| P0 | Startup loading/progress presentation | Native policy | [`027`](../tactical/027-mclone-ui-foundation.md), [`028`](../tactical/028-headless-window-frame-unification.md), [`044`](../tactical/044-native-light-status-worker-and-disable-flag.md) | next recommended for desktop feel | Radius-5 lighting-enabled startup dropped to `1,931.110 ms`, but the desktop window path still waits for the first light-ready scene. Even with faster lighting, presenting progress or a partial scene will make regressions diagnosable instead of looking like a frozen app. |
| P1 | Liquid renderer light sampling | Yes | [`054`](../tactical/054-native-block-render-facts-parity.md), [`lighting topic`](lighting.md) | next recommended for visual lighting parity | Stored sky/block values reach the renderer, the shader uses Java's default lightmap curve, mesh-side AO includes non-cubic shape weighting, and current terrain-MVP AO facts now follow Java `BlockStateBase.Cache` behavior. Liquid light sampling from `LiquidBlockRenderer` is still not ported. |
| P2 | Sky neighbor skip-through propagation | Yes | [`049`](../tactical/049-native-sky-source-section-ownership.md), [`lighting topic`](lighting.md) | pending solver parity | Source-section ownership now lives in `SkyLightSectionStorage`, but native still lacks Java `SkyLightEngine.checkNeighborsAfterUpdate(...)` behavior for vertical gaps in light-storage sections. This remains important before live deltas, but it is no longer the current foliage-top visual blocker. |
| P3 | Live light deltas and light-section dirtying | Yes | [`lighting topic`](lighting.md), [`026`](../tactical/026-lighting-pipeline.md), [`031`](../tactical/031-native-section-block-delta-updates.md) | pending larger subsystem | Section block deltas currently leave light payloads unchanged. Correct live lighting needs Java-shaped light propagation/deltas and render dirtying by changed light sections. |
| P4 | Cancellable render compile tasks | Yes | [`034`](../tactical/034-native-render-compile-revisions-and-priority.md), [`033`](../tactical/033-native-async-render-section-compile-queue.md) | deferred | Native now avoids stale queued backlog and accepts unchanged sections. This remains useful for stress-orbit streaming, but current radius-5 evidence no longer puts render compile cancellation ahead of startup presentation or lighting parity. |
| P5 | GPU upload budgeting and buffer reuse | Broadly | [`024`](../tactical/024-render-section-dirty-cache-and-upload-diffs.md), [`030`](../tactical/030-native-streaming-publish-and-render-budget.md) | conditional | Native uploads changed sections incrementally, and movement probes show upload cost is small. Do this when probes show upload/allocation cost is material again. |
| P6 | Release perf budgets and durable records | Native policy | [`029`](../tactical/029-native-frame-pacing-and-streaming-hitches.md), [`030`](../tactical/030-native-streaming-publish-and-render-budget.md), [`033`](../tactical/033-native-async-render-section-compile-queue.md), [`034`](../tactical/034-native-render-compile-revisions-and-priority.md), [`../performance-records.md`](../performance-records.md) | ongoing | Once baselines stabilize, add budget thresholds that catch regressions without failing on normal host noise. |
| P7 | Streaming throughput with Quest guardrails | Native policy | [`142`](../tactical/142-throughput-policy-with-quest-rd5-guardrail.md), [`150`](../tactical/150-adaptive-frame-budget-controller.md), [`153`](../tactical/153-vanilla-shaped-chunk-pipeline-capacity.md), [`../performance-records.md`](../performance-records.md), [`../quest-standalone-performance-records.md`](../quest-standalone-performance-records.md) | closed as broad capacity pass; lighting-specific follow-up | Optimize desktop RD10/RD15 startup-streaming throughput, not RD5. Tactical 150 promoted adaptive publication for local-integrated desktop/native-XR/Android-XR and the conservative render compile queue-depth baseline (`workers=1`, `max-pending=4`). Tactical 153 added whole-pipeline attribution, shared render compile capacity, sparse retained-light rechecks, cost-derived publication grants, light-status batch/priority evidence, and Quest metrics hygiene. Global render-capacity promotion remains declined because desktop 120 Hz still has a top-level over-2x outlier at desktop-derived `7/14`; the remaining fresh-startup ceiling is sky-light graph/storage compute, so the next throughput lever should be tracked as lighting work rather than another broad capacity default. |
| PX | Quest 72 Hz: RD5 guardrail, RD7 pressure, RD10 stress | Native policy | [`142`](../tactical/142-throughput-policy-with-quest-rd5-guardrail.md) (current guardrail policy), [`117`](../tactical/117-android-xr-rd10-gpu-floor-and-frame-overlap.md) (RD10 stress), [`119`](../tactical/119-android-xr-live-streaming-frame-pacing.md) (active checklist); [`099`](../tactical/099-android-xr-rd10-render-cost-attribution.md), [`106`](../tactical/106-android-xr-static-render-cpu-reduction.md), [`107`](../tactical/107-xr-stereo-uniform-ownership-and-multiview.md) (closed refs) | active; do not chase perfect RD7 before throughput work | E1 showed RD10 is a balanced serial `CPU(~9ms, now ~4ms) + GPU(~10.7ms)` frame (Meta `7ms` GPU counter under-reported; the poll wait is real GPU), so CPU-only work cannot make RD10 comfortably hit 72 Hz alone. Use `PERF_HEADROOM` app-work/headroom fields, not legacy `frame_avg_ms`, for Quest comparisons. Current throughput work must keep RD5 clean and avoid materially worsening RD7; RD10 remains the stress lane, not the primary pass/fail gate for desktop throughput policy. |

## Java Reference Anchors

Use these local sources when implementing or reviewing performance work:

- `reference/minecraft-1.17.1/src/net/minecraft/client/multiplayer/ClientPacketListener.java`
  - chunk packets mark all chunk sections dirty
  - section/block update packets apply changed blocks to the client level
- `reference/minecraft-1.17.1/src/net/minecraft/client/renderer/LevelRenderer.java`
  - `setBlockDirty`, `setBlocksDirty`, and `setSectionDirtyWithNeighbors`
    define section dirty granularity
  - `updateRenderChunks(...)` performs graph-aware visible-section traversal
  - `compileChunksUntil(...)` consumes render compile/upload work under a time
    budget
- `reference/minecraft-1.17.1/src/net/minecraft/client/renderer/ViewArea.java`
  - owns reusable render chunk slots and dirty flags
- `reference/minecraft-1.17.1/src/net/minecraft/client/renderer/chunk/ChunkRenderDispatcher.java`
  - owns render chunk compile tasks, upload queue, and `hasAllNeighbors()`
  - creates `RenderChunkRegion` with a one-block halo for real neighbor block
    reads
- `reference/minecraft-1.17.1/src/net/minecraft/client/renderer/chunk/VisGraph.java`
  and `VisibilitySet.java`
  - local section face-connectivity graph used by traversal
- `reference/minecraft-1.17.1/src/net/minecraft/server/level/ChunkHolder.java`
  - records changed blocks by section and broadcasts block/section update
    packets
- `reference/minecraft-1.17.1/src/net/minecraft/server/level/ThreadedLevelLightEngine.java`
  - mailbox-shaped light scheduling and batched publication

## Completed Or De-Risked

- Desktop frame pacing controls and headless frame-budget probe:
  [`029`](../tactical/029-native-frame-pacing-and-streaming-hitches.md)
- Completed chunk publication slicing and initial streaming attribution:
  [`030`](../tactical/030-native-streaming-publish-and-render-budget.md)
- Bounded synchronous render-section rebuild/upload work:
  [`030`](../tactical/030-native-streaming-publish-and-render-budget.md)
- CPU render-section dirty cache and incremental GPU section updates:
  [`024`](../tactical/024-render-section-dirty-cache-and-upload-diffs.md)
- Java `VisGraph` / `VisibilitySet` first pass:
  [`025`](../tactical/025-render-section-visibility-graph.md)
- Section block deltas replacing runtime full chunk snapshot publication:
  [`031`](../tactical/031-native-section-block-delta-updates.md)
- Neighbor-ready render boundary first pass:
  [`032`](../tactical/032-native-neighbor-stable-render-boundaries.md)
- Section-precise render dirtying/rebuilds for section block deltas:
  [`024`](../tactical/024-render-section-dirty-cache-and-upload-diffs.md),
  [`031`](../tactical/031-native-section-block-delta-updates.md)
- Async CPU render-section compile queue first pass:
  [`033`](../tactical/033-native-async-render-section-compile-queue.md)
- Movement-shaped release frame probe:
  [`029`](../tactical/029-native-frame-pacing-and-streaming-hitches.md),
  [`033`](../tactical/033-native-async-render-section-compile-queue.md)
- Render compile queue revision/priority refinement:
  [`034`](../tactical/034-native-render-compile-revisions-and-priority.md)
- Shared initial light batch:
  [`045`](../tactical/045-native-shared-initial-light-batch.md)
- Retained initial light world:
  [`046`](../tactical/046-native-retained-initial-light-world.md)
- Light graph drain instrumentation and mixed graph map optimization:
  [`047`](../tactical/047-native-light-graph-drain-instrumentation.md)
- Empty-section light setup:
  [`048`](../tactical/048-native-sky-empty-section-light-setup.md)
- Sky source-section ownership:
  [`049`](../tactical/049-native-sky-source-section-ownership.md)
- Leaf sky render parity:
  [`050`](../tactical/050-native-leaf-sky-render-parity.md)
- LightTexture render parity:
  [`051`](../tactical/051-native-light-texture-render-parity.md)
- Model AO render parity:
  [`052`](../tactical/052-native-model-ao-render-parity.md)
- Non-cubic AO render parity:
  [`053`](../tactical/053-native-non-cubic-ao-render-parity.md)
- Block render-facts parity:
  [`054`](../tactical/054-native-block-render-facts-parity.md)

## Tactical Index

Primary performance tacticals:

- [`020-native-movement-perf-and-render-culling.md`](../tactical/020-native-movement-perf-and-render-culling.md)
- [`023-render-mesh-culling-parity-and-perf.md`](../tactical/023-render-mesh-culling-parity-and-perf.md)
- [`024-render-section-dirty-cache-and-upload-diffs.md`](../tactical/024-render-section-dirty-cache-and-upload-diffs.md)
- [`025-render-section-visibility-graph.md`](../tactical/025-render-section-visibility-graph.md)
- [`029-native-frame-pacing-and-streaming-hitches.md`](../tactical/029-native-frame-pacing-and-streaming-hitches.md)
- [`030-native-streaming-publish-and-render-budget.md`](../tactical/030-native-streaming-publish-and-render-budget.md)
- [`031-native-section-block-delta-updates.md`](../tactical/031-native-section-block-delta-updates.md)
- [`032-native-neighbor-stable-render-boundaries.md`](../tactical/032-native-neighbor-stable-render-boundaries.md)
- [`033-native-async-render-section-compile-queue.md`](../tactical/033-native-async-render-section-compile-queue.md)
- [`034-native-render-compile-revisions-and-priority.md`](../tactical/034-native-render-compile-revisions-and-priority.md)
- [`096-android-xr-quest-performance.md`](../tactical/096-android-xr-quest-performance.md)
- [`099-android-xr-rd10-render-cost-attribution.md`](../tactical/099-android-xr-rd10-render-cost-attribution.md)
- [`106-android-xr-static-render-cpu-reduction.md`](../tactical/106-android-xr-static-render-cpu-reduction.md)
- [`107-xr-stereo-uniform-ownership-and-multiview.md`](../tactical/107-xr-stereo-uniform-ownership-and-multiview.md)
- [`117-android-xr-rd10-gpu-floor-and-frame-overlap.md`](../tactical/117-android-xr-rd10-gpu-floor-and-frame-overlap.md)
- [`119-android-xr-live-streaming-frame-pacing.md`](../tactical/119-android-xr-live-streaming-frame-pacing.md)
- [`140-streaming-throughput-frame-pacing-baselines.md`](../tactical/140-streaming-throughput-frame-pacing-baselines.md)
- [`142-throughput-policy-with-quest-rd5-guardrail.md`](../tactical/142-throughput-policy-with-quest-rd5-guardrail.md)

Related subsystem tacticals:

- [`021-scheduled-fluid-ticks.md`](../tactical/021-scheduled-fluid-ticks.md)
- [`026-lighting-pipeline.md`](../tactical/026-lighting-pipeline.md)
- [`028-headless-window-frame-unification.md`](../tactical/028-headless-window-frame-unification.md)
- [`044-native-light-status-worker-and-disable-flag.md`](../tactical/044-native-light-status-worker-and-disable-flag.md)
- [`045-native-shared-initial-light-batch.md`](../tactical/045-native-shared-initial-light-batch.md)
- [`046-native-retained-initial-light-world.md`](../tactical/046-native-retained-initial-light-world.md)
- [`047-native-light-graph-drain-instrumentation.md`](../tactical/047-native-light-graph-drain-instrumentation.md)
- [`048-native-sky-empty-section-light-setup.md`](../tactical/048-native-sky-empty-section-light-setup.md)
- [`049-native-sky-source-section-ownership.md`](../tactical/049-native-sky-source-section-ownership.md)
- [`050-native-leaf-sky-render-parity.md`](../tactical/050-native-leaf-sky-render-parity.md)
- [`051-native-light-texture-render-parity.md`](../tactical/051-native-light-texture-render-parity.md)
- [`052-native-model-ao-render-parity.md`](../tactical/052-native-model-ao-render-parity.md)
- [`053-native-non-cubic-ao-render-parity.md`](../tactical/053-native-non-cubic-ao-render-parity.md)

## Validation Lanes

Fast gates:

```bash
cargo fmt --manifest-path native/Cargo.toml --all -- --check
cargo test --manifest-path native/Cargo.toml -p mclone-server -p mclone-native-client
cargo check --manifest-path native/Cargo.toml --workspace
cargo check --manifest-path native/Cargo.toml -p mclone-web-client --target wasm32-unknown-unknown
pnpm --silent native:frame-budget:smoke
pnpm --silent native:movement-frame:smoke
git diff --check
```

Release comparison:

```bash
cargo run --release --quiet --manifest-path native/Cargo.toml -p mclone-native-client --bin mclone-native-client -- \
  --frame-budget-probe --frame-budget-frames 120 --target-hz 120
cargo run --release --quiet --manifest-path native/Cargo.toml -p mclone-native-client --bin mclone-native-client -- \
  --movement-frame-probe --frame-budget-frames 240 --target-hz 120
```

Movement and render pressure:

```bash
pnpm --silent native:movement:smoke
pnpm --silent native:timedemo:smoke
```

For pixel-affecting native work, capture screenshots to `/tmp` and inspect
them before considering the slice complete.

## Update Policy

- Keep this topic doc short enough to scan.
- Record detailed raw historical baselines in
  [`../performance-records.md`](../performance-records.md), not here.
- When a tactical recommendation is superseded, update the old tactical with a
  pointer to the newer tactical and update this priority queue.
- Prefer Java-shaped work when it addresses the measured bottleneck or prevents
  correctness/performance churn.
- Do not add performance thresholds until there is a stable release-mode
  baseline and the threshold would catch a real regression rather than host
  noise.
