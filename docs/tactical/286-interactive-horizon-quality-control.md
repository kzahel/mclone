# Tactical 286: Interactive horizon quality control

Status: active 2026-07-29

Topic: `procedural-horizon-adaptive-topology`

## Originating request

The retained quality, balanced, performance, and adaptive procedural-horizon
topologies need subjective comparison in the actual product. Startup flags
are insufficient: the same setting must be interactively available on
desktop, browser, flat Android, desktop XR, and Android XR / Quest.

## Objective

Extend the shared Graphics page:

```text
Graphics
  Distant Terrain: Off | Experimental
  Distant Quality: Quality | Balanced | Performance | Adaptive
```

The selection must be persisted, apply in the current session, and use the
same shared UI action and scene policy on every client. While Adaptive is
selected, the row must expose its current tier, for example
`Adaptive (Balanced)`, so visual judgments can be correlated with the
controller's decision.

## Contracts

- Add one host-neutral player selection and one active-tier projection to
  `mclone-ui`; do not put the policy in native, browser, Android, or OpenXR
  adapters.
- Persist the selection as a backward-compatible optional field in the
  existing schema-1 graphics document. A missing field means Quality.
- Preserve explicit startup CLI/query topology inputs as the initial
  launch-time authority. A later menu action intentionally replaces that
  diagnostic choice and becomes the persisted player preference.
- Quality, Balanced, and Performance select their fixed named curves with
  adaptation off. Adaptive starts from Quality and enables the shared
  quality-to-balanced-to-performance controller.
- Keep Distant Terrain Off allocation-free. The quality selection remains
  stored while the horizon is off or unavailable.
- Disable the quality row while distant terrain is off or incompatible, but
  retain and display its stored value.
- Apply a live change by switching the retained global index topology and
  resetting the controller. Do not restart the world/session, resample
  terrain, duplicate the 15.55 MiB prepared pool, or retain multiple terrain
  views.
- Let the existing bounded asynchronous prepared-vertex invalidation update
  only records whose render/stitch stride changes. Continue rendering valid
  records during convergence and return to zero settled preparation work.
- Use one selection and active tier for mono, stereo, per-eye, array-per-eye,
  and full-frame multiview rendering.

## Implementation sequence

### Stage A: shared value, action, and persistence

1. Add `Quality`, `Balanced`, `Performance`, and `Adaptive` to the shared UI
   model with stable labels and cycling.
2. Add the setting to the shared client-experience reducer, exhaustive action
   classification, capability projection, and scene effect dispatcher.
3. Add the optional schema-1 graphics field and round-trip/missing-field
   tests.
4. Track whether topology/adaptation startup inputs were explicit so stored
   preferences do not silently replace diagnostic launches.

### Stage B: live scene application

1. Keep the player selection in `McloneSceneHost` and derive the effective
   `TerrainLodSettings` without changing unrelated LOD controls.
2. Add a live terrain-view reconfiguration method that selects the named
   retained topology and replaces/reset the adaptive controller.
3. Update projection, lazy view creation, world replacement, persistence, and
   diagnostics from the same effective settings.
4. Add controller and scene tests for every mapping, static switching,
   Adaptive reset, explicit-startup precedence, and persistence restoration.

### Stage C: shared Graphics UI and active feedback

1. Put Distant Quality immediately after Distant Terrain.
2. Show the stored fixed label or `Adaptive (<active tier>)`.
3. Disable interaction when Distant Terrain is Off or unavailable.
4. Cover layout, click action, unavailable state, and adaptive-label updates.

### Stage D: cross-platform validation

1. Inspect native mono Graphics-menu pixels and a live four-mode terrain
   sequence.
2. Exercise headed browser WebGPU selection, live scene effect, persistence
   across reload, and composed pixels.
3. Build flat Android and Android XR packages and inspect the shared menu on
   available hardware/emulation.
4. Inspect synthetic stereo and exercise the control on desktop OpenXR and
   Quest where the configured runtimes are reachable.
5. Record selected/active tier, transitions, submitted triangles, stride tile
   counts, prepared dispatch convergence, and any platform exception.

## Acceptance

The slice is complete when every first-class client receives the same
interactive persisted control, a live selection changes the current shared
terrain topology without session replacement or duplicate residency, Adaptive
shows its current tier, and inspected mono/browser/stereo/XR pixels remain
continuous through the available hardware gates.

