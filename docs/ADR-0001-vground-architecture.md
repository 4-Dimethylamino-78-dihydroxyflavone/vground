# ADR-0001: vground — standalone gravity-alignment for 3D models and splats

**Status:** Accepted — Option C, Y-up default, splats-first (2026-08-02); amended 2026-09-13 for v0.2.0 — camera orientations, walkthroughs, and the SuperSplat target (see the final section)
**Date:** 2026-08-02
**Deciders:** maintainer
**Repo:** `C:\path\to\vground` (empty; greenfield, own git, no remote — same posture as vfold)

---

## Context

The dvlt pipeline produces upright output because `dvlt_postprocess.py` knows the
**camera poses**. Everything downstream of that — a splat trained by another
program, a mesh from RealityCapture, a `.spz` someone sent us — arrives with an
arbitrary world frame and no poses attached. Today the only fix is opening it in
CloudCompare and rotating by hand.

`gsbox` already solved conversion (7 splat formats, all-pairs). It does **not**
solve orientation: it can *apply* a rotation you give it, but it cannot *decide*
what that rotation should be. That gap is vground.

### Measured facts (probed against gsbox v4.8.4 and the 1.24 GB quarry splat)

These were verified, not assumed, because three of the four options below hinge
on them.

**1. gsbox's transform is genuinely Gaussian-aware.** Slicing 2000 splats off
`splat.ply` (4,992,606 splats, SH degree 3) and running `p2p` with and without
`-rx 90`:

| field group | changed / total | max delta | correct? |
|---|---|---|---|
| position | 4000/6000 | 628.58 | yes — x fixed, y/z move under Rx |
| quaternion | 7948/8000 | 1.84 | yes — splat frames rotate |
| SH deg 1–3 (`f_rest`) | 79102/90000 | 0.64 | **yes — SH is genuinely rotated** |
| SH deg 0 (`f_dc`) | 0/6000 | 0 | yes — degree 0 is rotation-invariant |
| scale | 0/6000 | 0 | yes — rotation preserves ellipsoid extents |
| opacity | 0/2000 | 0 | yes |

This was the load-bearing risk. Most splat tooling silently skips SH rotation,
which leaves view-dependent shading baked to the *old* frame — invisible on
diffuse rock, badly wrong on wet surfaces and vehicle glass. gsbox does it
correctly, so delegating the apply step is not a correctness compromise.

**2. gsbox composes `R = Rz · Ry · Rx`** (apply X, then Y, then Z; right-handed,
CCW). Recovered to `0.000000` max error against all six orderings × both
handednesses. An arbitrary rotation matrix therefore decomposes exactly:

```
beta  = asin(-R[2][0])
alpha = atan2(R[2][1], R[2][2])     # -rx
gamma = atan2(R[1][0], R[0][0])     # -rz
```
with the usual gimbal-lock branch at `|R[2][0]| -> 1`. Delegation is exact, not
approximate.

**3. gsbox is splat-only.** `glb2ply` and friends move *splats* through GLB;
there is no triangle-mesh path. Meshes are vground's own problem.

**4. 3DGS PLY carries a free unsigned normal field.** The `nx/ny/nz` properties
are zeros (INRIA placeholder — confirmed on the quarry file), but every splat
has a quaternion and three scales, so its **smallest-scale axis approximates the
surface normal**. A splat file hands us a weighted normal field for nothing —
a signal a bare point cloud does not have.

**5. The existing estimator does not port.** `detect_ground_rotation()` has four
branches; the nadir-grid branch, the cam-right null-space branch, and both sign
checks all consume `poses`. Only the RANSAC ground-plane fallback is
geometry-only, and even it resolves sign from camera height. **vground must
estimate up from geometry alone**, which is strictly harder.

**6. The prior workflow already recorded where this fails.** From
`dvlt_postprocess.py:176-180`: the scene-mass prior ("most points sit below the
cameras") *voted inverted* on a sky-heavy terrestrial capture — 68% of the
reconstructed points were sky. The lesson transfers: **axis estimation is the
easy half; sign disambiguation is where this breaks.**

---

## Decision

Build **vground** as a small Rust binary that **estimates** gravity from geometry
and **composes with gsbox** to apply it, writing
`[input]_upright_vground.{same extension}`.

The product is the estimator. The applier already exists and is correct;
reimplementing SPZ/SOG/SPX/KSPLAT codecs to avoid a subprocess call would be the
single largest, least-novel, most bug-prone part of the project.

Scope boundary: vground fixes **orientation** (2 DOF: the up axis). Yaw is left
as-is; metric scale is explicitly out of scope (that is GPS/GCP territory, and
vfold already owns the GPS side).

---

## Options Considered

### Option A: Self-contained — vground owns all I/O

Native readers *and* writers for ply, splat, spx, spz, sog, ksplat, glb.

| Dimension | Assessment |
|---|---|
| Complexity | **High** — SPZ is quantized+gzipped; SOG is k-means clustered; SPX is blocked with two compressors |
| Cost | Weeks, dominated by codec work with zero novel content |
| Correctness risk | High — we would reimplement SH rotation and re-quantization, both easy to get subtly wrong |
| Deps | Heavy (gzip, xz, image codecs for SOG) |
| Standalone | Perfect — one binary, no external tool |

**Pros:** no runtime dependency; works if gsbox vanishes; full control over precision.
**Cons:** ~80% of the effort goes into re-solving a solved problem, against a
reference implementation we just measured as correct. Every codec is a new
surface for silent corruption of a 1.2 GB irreplaceable dataset.

### Option B: Estimator-only — emit a matrix, never write a model

vground prints the rotation (and a ready-to-paste gsbox command); the user runs gsbox.

| Dimension | Assessment |
|---|---|
| Complexity | **Low** — one PLY reader, no writers at all |
| Cost | Days |
| Correctness risk | Minimal — vground cannot corrupt anything, it only prints numbers |
| Standalone | Yes, but incomplete as a tool |

**Pros:** smallest possible surface; trivially auditable; composes with anything.
**Cons:** breaks the stated contract — the user asked for
`[input]_upright_vground.{ext}`, not homework. Two-step manual dance on every file.

### Option C: Hybrid — native estimate, native apply where cheap, delegate where expensive (**recommended**)

- **Estimate** natively, always, from a strided sample of positions + splat frames.
- **Apply** via one gsbox subprocess for *every* splat format, PLY included —
  a *single* pass that converts and transforms simultaneously
  (`gsbox z2z -i in.spz -o out_upright_vground.spz -rx .. -ry .. -rz ..`),
  so there is no intermediate file and no extra re-quantization generation.
- `--emit-matrix` (Option B's behaviour) always available for scripting.

**Refinement adopted during implementation: vground writes no model files at
all.** The original sketch kept a native PLY writer, but applying a rotation to a
PLY correctly requires rotating degree-1–3 SH — Wigner-D blocks, ~200 lines of
subtly-wrong-able code, and precisely the thing Fact 1 shows gsbox already does
right (`p2p` was the probe). Delegating PLY too removes the last risky module and
collapses B and C into a single design: **vground is an estimator plus one gsbox
invocation.** The cost is that gsbox becomes required for every operation, not
just compressed formats — acceptable given it is bundled anyway.

| Dimension | Assessment |
|---|---|
| Complexity | **Low-Medium** — one PLY reader, one Euler decomposition, one subprocess |
| Cost | ~1 week to a useful v1 |
| Correctness risk | Low — the risky half is delegated to measured-correct code |
| Deps | Near-zero (see below) |
| Standalone | Qualified — needs gsbox for **every** format (see refinement below); ships beside it |

**Pros:** full stated contract; no codec reimplementation; one re-quantization
generation, not two; the interesting code is 100% of the code.
**Cons:** runtime dependency on an external binary for non-PLY formats; bound to
gsbox's Euler interface (measured exact, but a gsbox release could change the
composition order — pin the version and assert it, see Action Items).

### Option D: Contribute an `upright` subcommand to gsbox upstream

**Pros:** one tool, no dependency question, benefits others.
**Cons:** Go rather than Rust; upstream review latency on our critical path; ties
our iteration speed to a maintainer we do not control; and the estimator wants to
grow (GPS priors, mesh support) in directions gsbox has no interest in. Worth
revisiting *after* the estimator is proven — offering a working, tested algorithm
upstream is a far better contribution than a design proposal.

---

## Trade-off Analysis

**The decisive trade is "which half is the product".** Option A treats vground as
a format tool that happens to estimate gravity; C treats it as an estimator that
happens to write files. Fact 1 settles it: the format half is already correct in
gsbox, and correctness on a 1.24 GB irreplaceable capture matters more than
architectural purity about subprocesses.

**Standalone-ness is the real cost of C.** vfold set the precedent of a
zero-install bundle, and C dilutes that: the vground bundle must ship `gsbox.exe`
beside `vground.exe`. That is a packaging fact, not a design flaw — the same
`package.ps1` pattern covers it, and it is a 20 MB Go binary next to a 2 MB Rust
one. ~~The PLY path stays dependency-free, so the *most common* case (3DGS
training output) never invokes it.~~ — see the correction below.

**B is not a rival so much as a subset**, and it is retained as a flag. Any
scripted or CI use gets B's behaviour for free.

*Superseded during implementation:* the paragraph above originally argued that
"the ply path stays dependency-free, so the most common case never invokes
gsbox". The refinement that removed the native ply writer made that false —
gsbox is located before anything else and is required for **every** run, ply
included, `--dry-run` included.

### Why Rust, not Go

vfold is Rust; same author, same packaging story, same `AGENTS.md` conventions,
toolchain already installed. Go's only real pull was code-sharing with gsbox, and
Option C means we share a *CLI*, not a codebase. The math here is small enough to
need almost nothing: a 3×3 symmetric eigensolver is ~40 lines of Jacobi rotation,
and binary-little-endian PLY is a header parse plus a strided read. **Target
dependency count for v1: zero, or `rayon` alone** — matching vfold's five
each-justified deps rather than pulling `nalgebra` for one eigendecomposition.

---

## The estimator (the part that is actually novel)

### Axis: normal polarization

RANSAC-on-points is the obvious choice and the wrong one here. A quarry is a
*stepped* pit — RANSAC locks onto whichever bench happens to be largest, and an
underground drive has no ground plane worth the name. But both are full of
**vertical highwalls**, and Fact 4 says a splat file hands us normals for free.

Gravity is the axis under which surface normals are **maximally polarized** into
horizontal-or-vertical. For a correct `u`, the distribution of `|n·u|` is
strongly *bimodal* — near 1 for benches, floors and roofs, near 0 for highwalls,
building facades and tree trunks. For a wrong `u` it is diffuse.

```
score(u) = sum_i w_i * f(|n_i . u|),   f U-shaped, e.g. f(t) = (2t - 1)^2
w_i      = splat area (product of the two largest scales) * opacity
```

Swept over a Fibonacci grid on the hemisphere (~5k directions), then refined.
Properties worth having:

- **Deterministic** — no RNG at all, unlike the seeded RANSAC it replaces.
- **Degrades gracefully** — with only a ground plane and no walls it reduces to
  the dominant-plane answer.
- **Cheap** — one pass to build normals, then a 5k × N-sample sweep that is
  embarrassingly parallel and runs on a strided sample, not all 5M splats.
- **Point-cloud fallback** — meshes and plain point clouds have no splat frames,
  so estimate normals by local PCA over a k-d tree, or fall back to RANSAC.

### Sign: a weighted vote, deliberately conservative

The axis is only determined up to sign, and Fact 6 is the warning: the obvious
prior (*"most mass sits below"*) demonstrably voted **inverted** on a sky-heavy
scene. Candidate cues, strongest first:

1. **Histogram edge sharpness.** Project onto `u` and histogram. The ground end
   is a *cliff* — occupancy goes 0 → max within a couple of bins, because nothing
   is reconstructed below the ground. The sky end *tapers*. This is a structural
   property of reconstruction, not of scene content, which is exactly why it
   should outrank content-dependent priors.
2. **Splat-area asymmetry.** Ground splats are large and flat; sky and foliage
   splats are small and noisy. Compare mean splat area of the bottom vs top decile.
3. **Horizontal-cluster position.** The big `|n·u| ≈ 1` cluster sits low
   (outdoors, there is a floor and rarely a ceiling). Weak indoors — down-weight
   when a *second* horizontal cluster appears at the top.
4. **Colour prior.** Upper extreme skews bright/blue with low colour variance.
   Fires only when decisive.
5. **Scene mass.** Retained with *low* weight, precisely because of Fact 6.

Because sign is one bit and a wrong answer is obvious at a glance, the design
target is not perfection but **cheap recovery**: always print the vote breakdown
and a confidence, make `--flip` a one-flag re-run, and make `--dry-run` print the
matrix without touching a 1.24 GB file.

### Yaw

Reorienting fixes 2 DOF; rotation about `u` is unconstrained. v1 uses the
**minimal (geodesic) rotation** taking `u → up` — same `_rodrigues` construction
as the existing pipeline — which preserves existing yaw and is least-surprise.
`--yaw manhattan` (snap facades to axes) is a later option.

---

## Interface

As shipped in v0.2.0 (`--recenter` was in the original sketch and is **not**
implemented — it is deferred, see below):

```
vground <input> [-o <output>] [--to <ext>] [--up-axis x|y|z|-x|-y|-z]
                [--cameras <path>] [--no-cameras] [--up-hint <axis|x,y,z>]
                [--flip] [--dry-run] [--emit-matrix] [--sample <n>]
                [--gsbox <path>] [--selftest]
```

- **`--up-axis -y`** (v0.2.0) is the SuperSplat target: that viewer reads ply
  as Y-down. The default stays `y`; see the 2026-09-13 amendment.
- **Poses are auto-discovered** beside the input unless `--no-cameras`;
  `--up-hint` supplies a rough up when there are none.

- **Default output:** `[input_stem]_upright_vground.[same ext]`, per the contract.
- **`-o` selects the format** when its extension names one and `--to` is absent;
  `--to` wins over it, with a warning when the two disagree.
- **Default `--up-axis y`**, matching glTF, three.js and the existing pipeline's
  `_rodrigues(up, [0,1,0])`. `--up-axis z` for CloudCompare / QGIS / Blender —
  which the pipeline's own exporters already target, so this is not hypothetical.
- **Same-stem refusal:** an input already ending `_upright_vground` is refused
  rather than double-rotated, mirroring vfold's same-stem guard.
- **gsbox discovery:** `--gsbox`, then `VGROUND_GSBOX`, then alongside the
  executable, then `PATH`. An explicit `--gsbox` that cannot run is an error
  rather than a fall-through, so a typo can never silently select a *different*
  gsbox. Absent → a clear error, never a silent wrong-format write.

---

## Consequences

**Easier**
- Any splat or model from any program becomes upright with one command.
- The estimator is reusable: the same code can replace dvlt's RANSAC fallback
  branch, and can sanity-check the pose-based estimate against geometry.
- Deterministic output — same input, same matrix, always.

**Harder**
- The bundle is now two binaries. `package.ps1` must vendor gsbox, and its
  version must be pinned.
- We inherit gsbox's Euler interface. Facts 1 and 2 hold for **v4.8.4** and are
  not guaranteed across releases.
- No poses means no nadir-grid branch and no photographer-up: vground will be
  *less* reliable than `dvlt_postprocess.py` on the same scene. It should say so,
  and dvlt should keep using its own pose-based path rather than calling vground.

**To revisit**
- If sign voting proves unreliable in the field, the answer is probably an
  optional `--gps` sidecar (vfold already parses EXIF GPS) or a `--cameras`
  sidecar re-enabling the pose-based branches — not more geometric cleverness.
- Option D (upstreaming to gsbox) after the estimator is proven.

---

## Action Items

1. [x] `git init` vground; `Cargo.toml` with **zero** dependencies.
2. [x] Binary-LE PLY reader with strided sampling. (Implemented via a large
       `BufReader` + `seek_relative`, which keeps the buffer for small strides
       and discards it for large ones — one code path covering both regimes.
       Measured 1.24 GB → 416k samples in 1.1 s.)
3. [x] Splat frame → unsigned normal (quaternion × smallest-scale axis), weighted
       by footprint × opacity, p95-clamped, with roundness and alpha rejection.
4. [x] Polarization sweep. No eigensolver needed in the end — the objective is a
       quartic form, so 6 + 15 moment accumulators make every direction O(1).
5. [ ] **Sign vote weighting** — still open, see below. Cues are computed and
       reported; only the combination is placeholder.
6. [x] `Rz·Ry·Rx` Euler decomposition with `--selftest` guarding the convention.
7. [x] gsbox delegation for every format; ksplat correctly refused as output.
8. [x] Validated on a real quarry splat and on synthetic ground truth.
9. [x] `--cameras` sidecar: `transforms.json`, COLMAP `images.bin`/`images.txt`,
       or a sparse dir. Cross-validated — the two parsers return identical
       centres for all 1680 quarry poses.
10. [ ] `package.ps1` bundling both binaries.
11. [x] `README.md`, `USAGE.md` and `AGENTS.md` in vfold's voice.
12. [x] Hardened the self-test. The original fixture was three identity-rotation,
        isotropic, SH-free points — it could only ever check *positions*, so a
        gsbox build that stopped rotating quaternions or SH would have passed it
        cleanly, which is the exact failure it was written to catch. The fixture
        now carries anisotropic scales, distinct non-identity orientations and
        non-zero SH to degree 3, and the test asserts Fact 1 as well as Fact 2.
13. [x] v0.2.0 (2026-09-13): camera orientations as a mode prior with cone
        refinement, the aerial gate, the frame check, pose auto-discovery,
        `--up-hint`, signed `--up-axis`, Manhattan detection, and eleven unit
        tests. See the amendment below.

**Deferred to v1.1+:** triangle-mesh GLB (set the root node transform — lossless
and instant on multi-GB files, versus baking every vertex), OBJ/LAZ, `--yaw manhattan`,
`--recenter`, and improving the geometric cues so third-party splats without
poses are handled as well as our own captures.

---

## Validation (2026-08-02, v0.1.0)

**Self-test.** `vground --selftest` reproduces Facts 1–2 against the installed
gsbox: composition `R = Rz·Ry·Rx` confirmed to `0.0000000` max error,
`euler_zyx` round-trip `7.11e-15`.

**Synthetic, known gravity.** A 63,000-splat scene (ground plane + four
highwalls + thinning bright scatter) built about a deliberately non-axis-aligned
gravity vector. Recovered axis error **0.026°**. Rebuilt with gravity negated:
the estimator returned the same axis line (correct — the objective is even in
`u`) and the sign vote correctly reported INVERTED, all five cues flipping.

**Real capture — a quarry**, 4,992,606 splats, 1.24 GB:

```
sampled 416,051 (43% usable normals) in 1.1 s
axis  [-0.019, -0.001, +1.000]   score 0.1456  runner-up 0.1221 (margin 16%)
sign  as-estimated  confidence 0.03
      (edge -0.35  area +0.51  horiz +0.18  colour +0.03  mass -0.28)
```

Two independent ground truths agree the answer is right: `georeference.json`
puts the scene in **EPSG:32756** (UTM 56S, so Z *is* height), and the 1680
camera centres sit at median z = +0.22 while the scene sits at median
z = −131.5 — cameras above terrain, therefore +Z up.

**But the axis was easy and the sign was luck.** The axis landed within 1.1° of
+Z. The sign survived on a net vote of **+0.012** out of ±1 (the `confidence
0.03` on the run line is `2.5 × |vote|`, not the vote), with two of five cues voting
*wrong*:

| cue | value | verdict |
|---|---|---|
| `edge` | −0.35 | **wrong** |
| `mass` | −0.28 | **wrong** |
| `area` | +0.51 | right |
| `horiz` | +0.18 | right |
| `colour` | +0.03 | no signal |

The diagnosis matters more than the numbers. `edge` and `mass` were designed for
**terrestrial** capture, where sky junk tapers upward and the ground is a hard
floor. A **nadir aerial** survey of a pit is a 2.5-D height field with no sky at
all: the rim plateau is one huge flat surface at a consistent height — the sharp
edge is at the *top* — and the pit tapers *downward* as it narrows. Both cues
inverted. This is not a weighting problem; the cue set has no way to tell the two
capture geometries apart.

Note also that this is precisely the case `detect_ground_rotation()` has a
dedicated branch for: mean optical axis `[-0.003, +0.002, +1.000]` at magnitude
0.853 with camera-up cancelling to 0.018 is a textbook nadir grid. The pose-based
estimator would answer this instantly and exactly. vground threw that information
away by design, and paid for it.

### Delegation is lossier than Fact 1 suggested

Fact 1 established that gsbox rotates splats *correctly*. It did not ask whether
gsbox rotates them *losslessly*. It does not. Comparing an input ply against a
gsbox **identity** `p2p` pass — no rotation at all — on both the synthetic scene
and a 2000-splat slice of the real SH-degree-3 quarry file:

| field | changed | max delta | verdict |
|---|---|---|---|
| position | 0 / 6000 | 0 | exact |
| scale | 0 / 6000 | 0 | exact |
| quaternion | 8000 / 8000 | 0.0078 ≈ 1/128 | **8-bit** |
| SH deg 0 (`f_dc`) | 6000 / 6000 | 0.0139 | **8-bit** |
| SH deg 1–3 (`f_rest`) | 89999 / 90000 | 0.0039 = 1/256 | **8-bit** |
| opacity | 2000 / 2000 | 0.648 (logit) | **8-bit** on alpha |

Per-splat orientation change: **median 0.87°, p95 1.27°, max 1.67°**.

The pattern is exactly the `.splat` 32-byte record — float32 position and scale,
8-bit quaternion, 8-bit RGBA — plus an 8-bit SH extension. gsbox normalises
everything through that internal model, so *every* pass costs it, including
ply → ply.

This does not change the decision for **spz / sog / splat / spx**, where
quantisation is inherent to the container and gsbox's is no worse than the
format's own. It does change what ply → ply means: a float32 3DGS master comes
back with 8-bit rotation, colour, opacity and SH. v0.1.0 therefore prints an
explicit note on ply output rather than degrading a master silently.

Whether to build a native ply writer to avoid it is now a real question rather
than the settled one above — it needs Wigner-D rotation of SH bands 1–3 to be
worth anything, which is the ~200 lines the refinement above was written to
avoid. The honest framing: **~0.9° of splat orientation and 8-bit colour are
almost certainly below the perceptual floor for these scenes, and every
downstream format quantises harder** — so this is a fidelity-of-the-master
question, not a visual-quality one.

**Consequence — implemented in v0.1.0.** `--cameras` accepts `transforms.json`,
COLMAP `images.bin`/`images.txt`, or a sparse directory, and settles the sign
with one unambiguous test where five geometric cues were not. On the quarry:

```
[vground] cameras 1680 poses (transforms.json): centres at +0.093, scene at
          -131.228 along the axis — cameras above the scene, so sign is
          as-estimated (confirming the geometric vote)
```

The two parsers were cross-validated against each other: `transforms.json` and
COLMAP `images.bin` return identical centres for all 1680 poses.

It uses camera **centres only**, never orientations. Orientation is
convention-dependent — COLMAP/OpenCV look down +Z, nerfstudio/OpenGL down −Z,
and reading it backwards inverts the answer — whereas a centre is just a world
coordinate. This matters: while validating, the mean optical axis read
`[-0.003, +0.002, +1.000]` and could not be interpreted as up or down without
knowing which tool wrote the file. Camera height needs no such knowledge.

It degrades honestly rather than guessing: in a walkthrough or mid-tunnel
capture the cameras sit *inside* the scene, separation collapses below 5% of
extent, and vground reports indecisive and keeps the geometric vote — the same
failure mode `dvlt_postprocess.py` documents for tunnels.

*Superseded 2026-09-13 (v0.2.0):* both paragraphs above. Orientations are now
read, with the convention stated per format, and are the deciding input for a
walkthrough; centres keep the survey case. And the 5% separation test turned
out to "decide" on a walkthrough where it had no information — see the
amendment at the end of this document.

Geometry-only remains the default, because a splat handed to you by someone else
rarely arrives with its poses.

### How fragile the cue-only sign really is (2026-08-03)

The "+0.012 net vote" above understated the problem. Re-running the same file at
five `--sample` sizes perturbs the cues enough to flip the answer, while the axis
is essentially invariant. Ground truth is `+Z`:

| `--sample` | axis | cue-only sign | with `--cameras` |
|---|---|---|---|
| 10,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| 100,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| **400,000** (default) | ±Z | `+Z` ✓ | `+Z` ✓ |
| 1,000,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| 4,992,606 (all) | ±Z | `-Z` **wrong** | `+Z` ✓ |

Every axis lands within 0.03 of ±Z and the reported angle spans only
88.48°–90.06°, so the axis estimator is doing its job across a 500× range of
sample sizes. **Only the sign moves**, and the default sample size is the one
that happens to be right — the kind of coincidence that hides a defect rather
than revealing one.

This retires the earlier framing that vground "agreed with two independent
ground truths" on the quarry. It did, at the default sample size. The method did
not; `--cameras` did, at every sample size tested. Two conclusions:

- The camera sidecar is not a convenience, it is the load-bearing component for
  sign. Its priority in §Action Items was correct and if anything understated.
- The open question below is not about *weights*. Reweighting five cues cannot
  fix a set where the two most structural members invert with capture geometry
  and the rest are near-zero on aerial data.

---

## Documentation review (2026-08-03)

Writing README/USAGE/AGENTS meant stating the behaviour precisely, and an
adversarial pass over those claims against the source found defects the
happy-path testing had not. Fixed in code:

1. **The overwrite guard did not work.** `output == input` is an exact `PathBuf`
   comparison; Rust compares components byte-wise and case-sensitively while
   NTFS is case-insensitive. `vground x.ply -o X.ply` therefore handed gsbox the
   same file as `-i` and `-o` and **destroyed the input in place** — reproduced,
   with the hash and size changing and one file left on disk. A relative `-o`
   against an absolute input slipped through the same way. Now compares
   canonicalised parents plus case-folded file names.

2. **`--selftest` asserted almost nothing.** Covered above; the fixture could not
   detect the failure it existed to catch.

3. **An explicit `--gsbox` that could not run fell through** to `VGROUND_GSBOX` /
   exe-dir / `PATH`, silently running a *different* gsbox than the one named. Now
   an error.

4. **`-o out.spz` on a ply input wrote ply bytes into a `.spz` file.** The format
   came only from `--to` or the input extension. `-o`'s extension now selects the
   format; `--to` still wins, with a warning when they disagree.

5. Flag-as-value (`-o --dry-run` silently set the output filename to
   `"--dry-run"`), no `ply` magic check, silent truncated-payload estimates, and
   unchecked offset arithmetic in `images.bin` — all closed.

6. Reporting: `margin` compared a *refined* best against an *unrefined*
   runner-up, biasing it upward; the `rotate` line printed Euler angles at 4
   decimals while invoking gsbox with 6; the `axis` line showed the pre-sign
   estimate with no indication it was unsigned; `sign.vote` silently changed
   units when cameras decided. Fixed, and `sign.source` added to the JSON.

And one claim retracted rather than fixed: an earlier draft of AGENTS.md offered
"re-run vground on its own output; ≈0° means correct, ~180° means the sign was
wrong" as a cheap verification. **It is backwards.** Every cue depends only on
`dot(pos, u)` and `dot(normal, u)`, so all five are invariant under the rotation
just applied and odd under `u → −u`; a geometry-only run reproduces its own sign
decision on its own output and re-estimates to ≈0° whether that decision was
right or wrong. Demonstrated on a synthetic pit with known `up = +Z`: the run
that resolved `−Z` re-estimated to 0.001°, the correctly-signed one to 179.999°.
The round trip validates the axis and the write. Nothing geometric validates the
sign — which is the same conclusion the `--sample` sweep reached from the other
direction.

---

## Open question for implementation

The **sign vote weighting** (Action Item 5) is the one place where field
knowledge beats anything derivable from the code. Cue 1 (histogram edge
sharpness) is structural and should dominate; cue 5 (scene mass) is known-bad on
sky-heavy scenes. But the relative weight of cues 2–4 depends on what these
scenes actually look like — a quarry highwall, a desert flat, an underground
drive with no sky at all — and that is the user's call, not a defensible default.

---

## Amendment (2026-09-13, v0.2.0): 360° walkthroughs, and which way is up in a viewer

**Status:** Accepted. Extends Option C. Nothing above is reversed except the
"centres only" rule, which now applies to surveys alone.

### Context

Two handheld Insta360 X4 captures of a laundry room — two fisheye
lenses, THIN_PRISM_FISHEYE, operator masked with SAM 3 — reconstructed and
trained end-to-end by Spirula Studio, would not open upright in SuperSplat,
and every share or annotation session started by wrestling the model round
with a trackpad. Both were run through v0.1.0 with `--cameras sparse/0`:

| capture | frames | v0.1 axis vs truth | v0.1 sign |
|---|---|---|---|
| `VID_20260912_210801_00_002` (walk, camera level) | 293 | 4.3° off | right, on a cue vote of 0.04 and a camera-height "confirmation" that carried no information (fact 4) |
| `VID_20260912_235315_00_012` (scan, camera pointed into machine drums) | 1,453 | **44.8° off — a wall family** | moot |

### What was measured

1. **The splat is in the sparse model's frame.** Spirula normalises
   nerfstudio-style (`orientation_method: up`, `center_method: poses`,
   `auto_scale_poses`) and writes `sparse/0` back in that frame: the mean
   camera-up is +Z to four decimals, the mean centre is the origin, the
   largest |coordinate| is 1. 86% and 90% of `points3D` land within 1/400 of
   the scene extent of a sampled splat, against 19% and 11% for uniform random
   points (quarry: 98% vs 33%). Identity was the only candidate transform
   that matched; re-deriving the nerfstudio or gsplat normalisations from the
   poses scored at or below random.

2. **The file's +Z is the *mean* camera-up, and on the scan that is 45° from
   gravity.** Camera-up angle from +Z: median 9.6° on the walk, **59.6° on the
   scan**, with 24% of frames beyond 90°. The *mode* of the same vectors — the
   best-populated 15° cap on a 4096-direction sphere — sat 3.7° and 2.4° from
   the floor normal. Frames that look level by eye (first and last of the
   scan) agree with the mode to 15° and with +Z to 42–50°. The trainer's
   orientation is a statistic of how the camera was waved, not of gravity.

3. **Geometry alone cannot tell floor from wall in a box room.** The sweep's
   three distinct maxima on the scan were `[+0.08, −0.70, +0.71]` (0.1222),
   `[+0.03, +0.73, +0.68]` (0.1135) and `[−0.99, −0.07, +0.09]` (0.1123):
   mutually orthogonal, the room's own frame, with the machine-lined wall
   winning on splat area. The objective is symmetric between families by
   construction. Every interior tiebreak tried came out marginal or backwards
   on the scan:

   | cue | floor family | wall family | decisive? |
   |---|---|---|---|
   | robust extent along the axis (rooms are wider than tall) | 0.669 | 0.690 | 3% — no |
   | tail-lightness (openings leak content sideways, never up or down) | 1.18 | 1.15 | backwards |
   | mass below the midpoint (objects rest on the floor) | 0.41 | 0.09 and 0.53 (the two walls) | contradictory |
   | brightness top vs bottom (ceilings are bright) | bottom brighter | — | backwards (night window) |
   | flat-splat weight in the extreme layers | 0.51 | 0.55 | no |

   None is in the code. The honest product is a detector: when the runner-up
   is near-orthogonal and within 30% of the winner, say so.

4. **Camera height is not a walkthrough sign cue.** v0.1 called the walk's sign
   "decisive" because the camera median sat 33% of the scene span above the
   scene median. A floor carries more splats than a ceiling, so the scene
   median sits below eye level in every room, whichever way is up. The test
   agreed with the truth by accident.

5. **SuperSplat reads a ply as Y-down.** `@playcanvas/splat-transform` labels
   ply, splat, ksplat, spz and sog data `Transform.PLY = fromEulers(0, 0, 180)`,
   and SuperSplat's serialiser undoes `(0, 0, −180)` on export. Confirmed in
   the live editor (v3.1.2) with a synthetic ply whose red tip pointed to −Y:
   it rendered tip-up. v0.1's `y` default — correct for glTF and dvlt — is
   therefore upside down there, and Spirula's native Z-up is on its side.

### Decision

- **Read camera orientations, per format, with the convention stated.**
  COLMAP `images.*` → OpenCV, camera-up = −(row 1 of R). `transforms.json` →
  OpenGL, camera-up = column 1 of c2w. The v0.1 objection — conventions can
  invert the answer — is met by naming them, not by refusing; `--flip` and the
  cue vote printed beside every decision cover an exporter that lies.
- **The prior is the spherical mode of the camera-ups**, never the mean:
  4096-direction Fibonacci sphere, 15° cap, three mean-shift steps. It is
  accepted only when one-sided (contrast `(with − against)/(with + against)`
  ≥ 0.3 over 30° caps, and at least 5% of frames in the cluster). A two-lens
  rig with one lens mounted upside down gives contrast ≈ 0 and is refused
  with a warning; the Insta360's two lenses agreed to 1.1° and 3.8°.
- **The prior is refined, never trusted.** The polarization sweep is re-run in
  a 30° cone (2048 directions, then five refinement rounds), starting from the
  prior so the result is never worse than it. A maximum on the cone's edge
  (beyond 27°) means no horizontal family lies near the prior; vground falls
  back to the unconstrained axis with a warning.
- **Aerial gate.** More than 80% of camera centres outside the scene's 2nd–98th
  height percentiles along the geometric axis means a survey: orientation is
  ignored and camera height decides the sign, as in v0.1. Inside that range,
  height is printed and never decides.
- **Frame check before anything camera-derived is used.** With `points3D`: at
  least 40% of points within extent/400 of a splat and at least 1.5× the
  random baseline. Without them (a bare `transforms.json`): 80% of centres
  inside the splat's robust box widened by five extents each way — weak, and
  documented as such.
- **Auto-discovery.** Poses are looked for up to four directories above the
  input: a Spirula `config.json` (its `"data"` → `sparse/0`), a
  `transforms.json`, a `sparse/` or `colmap/sparse/` tree. `--no-cameras`
  disables it; `--cameras` also accepts a whole dataset directory.
- **`--up-hint`** feeds the same cone refinement from a human-supplied
  direction and outranks the camera prior.
- **`--up-axis` accepts signed axes**; `-y` is the SuperSplat target. The
  default stays `y` because dvlt depends on it.
- **Manhattan detection** is reported (`note` line, `"manhattan": true`),
  never acted on.

### Rejected

- *Any interior tiebreak* — within 3% on the one capture that needed it (the
  table above); shipping one would ship a coin flip behind a confident log line.
- *Signed normals from the SH degree-1 dipole* (the side a surface was seen
  from). Symmetric for a closed room — walls face inward exactly as the floor
  faces up and the ceiling down — so it cannot pick the floor either. It would
  give an *outdoor* sign cue stronger than any of the five in `resolve_sign`;
  noted for a later version.
- *Trajectory-plane normal* (smallest PCA axis of the centres). 6.3° from the
  floor on the walk, 25° off on the scan because a corridor trajectory is a
  line, not a plane. Redundant with the mode where it works.
- *Re-deriving the trainer's normalisation to carry foreign-frame poses into
  the splat's frame.* Brittle across trainers and versions; the frame check
  plus a clear refusal is the honest alternative.

### Validation (v0.2.0)

| run | result |
|---|---|
| `VID_..._002`, `vground splat.ply --up-axis -y`, poses auto-found | mode contrast 1.00; refined 2.8°; unconstrained best 0.0° away; written in 8 s; the floor family in the output lies 0.46° from −Y; a geometry-only re-run of the output with `--up-hint -y` lands 0.3° from it |
| `VID_..._012`, same | mode contrast 0.61 (23% of frames within 30°, 5% opposed); mean-of-ups 50.5° from the mode; refined 4.6°; unconstrained best 88.5° away and flagged as a different family; written in 28 s; floor family in the output 0.46° from −Y; density side-views show the machines standing on the floor under the ceiling |
| quarry via Spirula `config.json` → `sparse/0` | frame 98% vs 33%; 100% of centres outside the height range → aerial; mode refused (contrast 0.10; the two flight strips' ups 179.9° apart); height decides; axis, sign and Euler angles identical to v0.1 to the last printed digit |
| quarry via `--cameras transforms.json` | same answer, through the loose box check |
| quarry `--no-cameras` | v0.1 geometry-only behaviour, unchanged |
| SuperSplat editor, synthetic arrow ply with its tip at −Y | tip-up |
| `cargo test` | 11 unit tests: COLMAP pose convention, mode vs mean, inverted-lens contrast, frame check accept/reject, aerial gate, cone refinement keeping the prior's family when walls outweigh the floor, cone-edge detection, signed result, axis/hint parsing |

The sidecar's cost on the 2.96M-splat scan — `images.bin`, 508k `points3D`,
hashing the sample, testing 50k points, the mode search over 1,453 poses — is
under a second, inside the disk-cache noise of a 735 MB read.

### Consequences

- vground now holds one of the four pose-based ideas it used to lack
  (photographer-up, as a gated mode). It remains less capable than
  `dvlt_postprocess.py` on a nadir survey and must still not replace it inside
  the pipeline.
- The convention assumption for `transforms.json` is the one soft spot: an
  OpenCV-convention file reads inverted with `sign.source == "cameras"`. The
  cue vote is the only tell. Cross-checking orientation against the height
  test when both are decisive is the candidate fix for v0.3.
- Plain point clouds remain out of scope, but the mode prior would orient one
  with no normals at all, which makes a native point-cloud path (rotate `xyz`
  and `nx/ny/nz`, no SH) cheap now. Deferred until someone needs it.
- SPZ handling in SuperSplat is contested upstream (playcanvas/supersplat#914);
  `-y` is verified for ply and should be re-checked before relying on it for
  `--to spz`.
