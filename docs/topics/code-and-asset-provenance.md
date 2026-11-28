# Code and Asset Provenance

Topic: `code-and-asset-provenance`

Status: active. The November 2026 review pinned public `main` at
`f9efb9be7`, sampled the three September nightlies and the live web deployment,
and compared specific sources and assets with the pinned Java 1.17.1 reference.
The table records evidence and priorities for current work. It does not change
the historical release records.

## Project decision

Preserve the public Git history and make changes on top of it. Keep building
Mclone as an original voxel game. Keep the legacy Vanilla 1.17 Overworld
available for local reference work and disable it in distributed applications.
The public source repository still holds the Rust implementation. Moving it
behind a separate generator provider is an option after its shared dependencies
are understood.

## Evidence and priorities

| Priority | Where the evidence was found | Action |
| --- | --- | --- |
| 1 · Current source | Five instrumented Java classes under `oracle/java/net/minecraft/` matched their decompiled counterparts almost in full. They entered in `4f4fafcb`, `abc0d482`, `29abbd22`, and `d368b54b`, and appeared in GitHub's source archive for `nightly-20260914-13`. The sampled game packages did not contain them. | Removed the five shadows and the recorder that depended on them. Keep the recorded fixture outputs and the ordinary oracle harnesses that call the local game JAR. |
| 2 · Historical asset distribution | The [September release investigation](../tactical/335-public-development-release.md#investigation-baseline) records an HTTP 200 and a 7,196-entry manifest for the old public extraction ZIP. The local comparison ZIP contains byte-identical Mojang assets. The reviewed URL, sidecar, and sampled extracted texture returned HTTP 404 in November. The sampled current packages and served packs had no exact Minecraft media matches. | Retain the release record and first-party asset checks. Confirm any retained CDN or R2 copies before changing those hosts. Historical source also includes fourteen shader descriptors equal to Minecraft's as parsed JSON and ten retired screenshots. Review the screenshots for visible assets. |
| 3 · Legacy generator in player builds | `mclone-worldgen` retains the early Java-shaped noise, biome graph, carvers, and ore rules. Source and sampled artifacts exposed the legacy profile through the game and Terrain Lab. | Compile out the internal provider in distributed builds. Preserve storage labels and tags so old saves can be identified and opened from a development build. |
| 4 · Lighting on the default path | `mclone-render/src/light_texture.rs` and its WGSL counterparts used the Java-shaped light transfer introduced in `343fde28`. | Replaced the transfer with [Mclone's shared lightmap](lighting.md#current-baseline) for single-view and multiview. The fixed day/night curve and distant terrain tint use the new response. Review earlier fog, sky, and authoritative propagation work separately. |
| 5 · Shared worldgen and older generator families | V1 ground cover used shared feature placement and Java-shaped random seeding. Small Island still uses the shared feature tables. Alpha and Beta have their own historical reference work, outside the 1.17.1 review sample. | [V1 shore and ground-cover decoration](mclone-overworld-generation.md) now use Mclone coordinate hashing and placement rules. Trace Small Island's use of the shared feature tables. Review Alpha and Beta separately. |
| 6 · Art and other borrowed inputs | The release has authored and provisional packs, a Kenney ledger, and a bitmap font embedded in Rust. The audit did not fully verify the provisional crop art, diffusion input chain, font authorship, or the provenance of Android shell code adapted from Playbox. | Record or replace unresolved assets and document the origin of reused shell code. Keep dependency notices current. |

The internal `vanilla_reference` provider exposes the legacy biome source,
exact chunk generation, and LOD sampling. The server still owns scheduling,
publication, and persistence through its existing [generation contracts](../../native/crates/mclone-server/src/world_generation_profile.rs).
Block IDs, biome metadata, generation descriptors, and helpers used by other
profiles stay in the shared engine. The lobby's Mclone fallback has a separate
save identity so the original private fallback save can still open locally.

## Distribution boundary

The nightly package workflow, the web bundle/deploy script, and release APK
scripts set `MCLONE_PUBLIC_DISTRIBUTION=1` before compiling. The shared build
script omits the reference provider's biome layer graph, noise generator,
surface builder, carvers, feature tables, and LOD samplers from Rust builds,
including browser workers. Desktop packaging invokes both packaged binaries
and requires the expected rejection of a legacy profile request. The public
Terrain Lab bundle removes the old profile from its selector and recovers to
the original default for old query strings. The shared runtime rejects
explicit legacy requests and preserves existing saved profile identities.

For local reference work, use a development build without
`MCLONE_PUBLIC_DISTRIBUTION`. The gate controls availability of the Java
1.17.1 profile. Shared algorithms and the two earlier historical profiles
remain in scope for the provenance work above. Already published artifacts
retain the behavior of their original revisions.

## Verification

### Public distribution check on 2026-11-28

The latest published nightly was `nightly-20260914-13` at `f9efb9be`.
All seven ZIP and APK downloads matched their published SHA-256 sidecars.
The audit compared bundled media, including entries inside asset packs, with
2,152 distinct reference media hashes from the `assets/minecraft` namespace
of the local 1.17.1 extraction. It found zero exact matches and zero reference
paths in the downloads. The published macOS executable accepted the legacy
`overworld` profile and generated a frame.

The live web build identified itself as `c9bbeffd`. Terrain Lab still offered
and selected the legacy profile. Its manifest listed 622
paths. All 299 listed media and pack downloads matched their manifest hashes,
and all 1,193 inspected media entries returned zero exact reference matches.
The old ZIP, manifest, checksum URL, and sampled stone texture returned HTTP
404 from the public hostname.

An authenticated R2 inventory found 6,983 objects under the original 1.17.1
reference prefix in `mclone`, including the old extraction ZIP, its JSON
manifest, and the sampled stone texture. Cloudflare reported that the bucket's
managed public domain was disabled and that it had zero custom domains. The
bucket inventory was read only.

### Local release validation

Candidate `5a3229e8` produced macOS, Web, Android, and Quest packages. All
four checksums matched, and the reference-media comparison found zero exact
matches and zero reference paths. Both packaged macOS executables rejected
the legacy profile. Their exported symbols lacked the legacy generation,
biome, and LOD entry points present in the older executable. The packaged
server completed its protocol and SQLite smoke. The browser game rendered
Mclone Overworld, Terrain Lab recovered from the legacy URL to Mclone, and
both Terrain Lab WASM compilers rejected direct legacy requests.

The development and public worldgen and terrain-view suites passed. The
public worker rejected an encoded legacy job. The native lobby fallback
activated, returned, and reopened its Mclone world with the same saved actor
identity. The desktop smoke checks saved identity on reopen and accounts for
actors culled outside the generated preview. The candidate packages were
built locally. The published revisions are recorded above.

The reference oracle rebuilt without shadow classes and generated a PRNG
sample. Both distribution and development modes passed the profile admission
test. The distribution build passed the catalog creation and saved-profile
checks. The desktop client with XR and dedicated server compiled. The desktop
client rejected the explicit legacy profile and rendered the original world
in an offscreen smoke. The flat Android and Quest release APKs built and both
contained the shared rejection path in their ARM64 libraries.

The local public web bundle passed the asset inventory check. In a separate
test Chromium build, Terrain Lab recovered from `?profile=overworld` to
Mclone Overworld and rendered its terrain. Direct construction of both
legacy WASM compilers returned the distribution error.

The lightmap replacement passed the renderer and terrain-view suites, including
validation of single-view and multiview shader variants. Native captures covered
daylight, midnight, the distant terrain transition, and torch light with and
without skylight. The browser game passed its WebGPU smoke from a local public
bundle. Android and Quest release APKs built. Stereo GPU fixtures ran per eye
on macOS, where the adapter does not expose hardware multiview.
