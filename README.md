# vground

Decide which way is up in a 3D splat, and write it upright.

Detached by design: it takes one file and writes
`<stem>_upright_vground.<ext>` beside it. Nothing links against it, nothing
imports it, and deleting the binary leaves the rest of the pipeline unchanged.
**Zero dependencies** — no Python, no torch, no linear-algebra crate.

```
vground splat.ply                          # poses found beside it when they exist
vground splat.ply --up-axis -y             # for SuperSplat, which reads ply as Y-down
vground splat.ply --cameras transforms.json
```

**Just want it upright in SuperSplat?** Drag splats (or folders) onto
`vground-drop.exe`, pick the viewer, press Enter. It shows what it will do to
each file (estimate, reuse a sibling's floor, or a plain axis swap) and why,
before writing anything. The window stays open between batches (retry what
failed, redo the same files for another viewer or format, drop the next lot),
and "Convert only" changes the format (SOG, SPZ v3/v4, GLB, …) without
rotating. Either executable can be copied alone to another machine. No gsbox
installed? It builds one from gsbox's official source the
first time (a few minutes, once) and keeps it for that machine. For one with no
network, run `vground --fetch` (or `vground-drop --fetch`) first: it puts gsbox
beside the program, and that folder is then complete. [USAGE.md §0](USAGE.md#0-just-want-it-upright-in-supersplat-drag-and-drop).

```
vground splat.ply --assume-up z --up-axis -y   # no estimate: "it's Z-up", make it SuperSplat
```

- **[USAGE.md](USAGE.md)** — step-by-step Windows guide. Setup, every flag in
  plain English, copy-paste PowerShell recipes, troubleshooting table. Start
  here if you just want to run it.
- **[AGENTS.md](AGENTS.md)** — for coding agents wiring this into a
  reconstruction pipeline. When *not* to reach for it, which numbers gate a
  "did it actually work" decision, and what may not be claimed.
- **[docs/ADR-0001](docs/ADR-0001-vground-architecture.md)** — the architecture
  decision, the options rejected, and the validation record.

The rest of this file is *why* the internals are the way they are.

## What it does, and what it deliberately doesn't

```
splat.ply ──▶ strided sample ──▶ splat frames ──▶ polarization sweep ──▶ up axis
              (416k of 4.99M)    (minor axis      (quartic moments,        │
                                  = normal)        4096 + 5 refinements)   │
                                                         ▲                 │
poses beside it ──▶ camera-up mode ──▶ 30° cone around it┘                 ▼
(auto-found, --cameras,      (walkthroughs; surveys use                sign
 or --up-hint)                camera height instead)          (prior, or camera
                                                               height, or 5 cues)
                                                                           │
  _upright_vground.ply ◀── gsbox -rx -ry -rz ◀── Euler ◀───────────────────┘
                            (R = Rz·Ry·Rx)      decompose
```

**vground writes no model files.** Applying a rotation to a splat correctly
means rotating positions, per-splat quaternions *and* spherical-harmonic bands
1–3, while leaving `f_dc`, `scale` and `opacity` alone. `gsbox` was measured
doing exactly that, so the whole write path is one subprocess call. The product
is the *estimator*; the applier already existed and was already correct.

It fixes **orientation only** — the two degrees of freedom gravity constrains.
Yaw is left exactly as the author left it. Metric scale is out of scope.

## Why each piece is the way it is

- **A splat file is a normal field, for free.** The `nx/ny/nz` columns in a 3DGS
  ply are placeholder zeros (confirmed on real training output), but every
  Gaussian carries a quaternion and three scales — so its **smallest-scale axis
  approximates the surface normal**. A bare point cloud has to estimate normals
  with a k-d tree; a splat hands over millions of them, already weighted by
  footprint and opacity.

- **Gravity is the axis that polarizes those normals**, not the normal of the
  biggest plane. Under the correct up-axis `u`, the distribution of `(n·u)²` is
  strongly *bimodal* — near 1 for benches, pit floors and roofs, near 0 for
  highwalls, facades and tree trunks. Under a wrong axis it is diffuse. So
  gravity maximises `Var[(n·u)²]`.

  This matters for the scenes this was built for. A quarry is a **stepped** pit:
  RANSAC-on-points locks onto whichever bench happens to be largest, and an
  underground drive has no ground plane worth the name. Both are full of vertical
  highwalls, and the polarization objective reads walls and floors as equally
  strong evidence. Where a scene *does* have one dominant plane, the objective
  degrades gracefully to the plane answer.

- **The sweep is free, so it can be exhaustive.**
  `Var[(n·u)²] = E[(n·u)⁴] − E[(n·u)²]²`, and both moments are *polynomial* in
  `u`. Expanding gives 15 monomials of degree 4 and 6 of degree 2, so **21
  accumulators built in one O(N) pass make every candidate direction an O(1)
  evaluation**. 4096 coarse directions plus five refinement rounds therefore cost
  nothing measurable on 416k normals. Consequences worth having: no RNG, no seed,
  no eigensolver, and the same input always yields the same matrix — unlike the
  seeded RANSAC in the pipeline this grew out of.

- **Minimal rotation.** The rotation chosen is the shortest one taking the
  estimated up to the target axis. It fixes what gravity determines and changes
  nothing else, so a scene's existing yaw survives untouched.

- **Camera height for surveys, camera orientation for walkthroughs.** When the
  camera centres sit outside the scene's height range — a drone over a pit —
  "are the cameras above the scene?" settles the sign, and needs no convention
  knowledge: a centre is just a world coordinate. When they sit *inside* it —
  anyone walking through a building with a 360° camera — height says nothing,
  and the way the camera was *held* says everything: the direction its up
  pointed most often is gravity to within a few degrees, sign included. v0.1
  refused to read orientations because they are convention-bound. v0.2 reads
  them and states the convention per format instead of guessing (COLMAP is
  OpenCV, `transforms.json` is OpenGL); see below for what that costs.

- **Where the polarization is blind: a box room.** The objective is symmetric
  between surface families. It rewards whichever family separates most cleanly
  from the rest, and a room has three — floor/ceiling and two wall families —
  each as clean as the others. Whichever carries the most splat area wins, and
  in a laundry room lined with machines that was a **wall**. vground now detects
  the competition and says so; the poses, or a one-line `--up-hint`, resolve it.

## What was measured about gsbox, rather than assumed

Three facts decided the architecture, all probed against **v4.8.4**:

1. **Its transform is genuinely Gaussian-aware.** Comparing a rotated pass
   against an *identity* pass of the same 2000-splat slice of a real
   SH-degree-3 file — so the comparison isolates what the **rotation** does,
   not what a gsbox pass does — the rotation changed positions, all four
   quaternion components and 79102/90000 `f_rest` values, and left `f_dc`,
   `scale` and `opacity` alone. Correct on every count, since degree-0 SH and
   ellipsoid extents are rotation-invariant. Most splat tooling silently skips
   SH rotation, which bakes view-dependent shading to the old frame.

   (What a gsbox *pass* costs, rotation or not, is the separate table below.)

2. **It composes `R = Rz · Ry · Rx`** (apply X, then Y, then Z; right-handed),
   recovered to `0.000000` max error against all six orderings × both
   handednesses. That is what makes exact delegation of an arbitrary rotation
   possible at all.

3. **It is splat-only.** `glb2ply` and friends move *splats* through GLB; there
   is no triangle-mesh path.

Facts 1 and 2 hold for v4.8.4 and are not guaranteed across releases, so
`vground --selftest` re-derives them from the installed binary and fails loudly
if anything changed. It rotates a fixture of three anisotropic splats carrying
distinct orientations and non-zero SH out to degree 3, then asserts that
positions land where `Rz·Ry·Rx` puts them, that each minor axis followed the
rotation, and that SH bands 1–3 moved while `f_dc` and `scale` did not:

```
[vground] ok  R = Rz·Ry·Rx confirmed (position error 0.0000000); quaternions rotate
              (minor axis within 0.95°); SH deg1-3 rotate (135/135 moved);
              f_dc/scale invariant; decomposition round-trip 7.11e-15
```

Its limit is worth stating: it proves SH *moved*, not that it moved
*correctly*. Checking correctness would need an independent Wigner-D
implementation — precisely what delegating to gsbox exists to avoid. It catches
a build that stopped rotating SH; it would not catch one that rotated it wrongly.
Run it after upgrading gsbox.

### The cost of delegating

Fact 1 established that gsbox rotates splats *correctly*. It did not ask whether
it does so *losslessly*. It does not. Comparing an input against a gsbox
**identity** pass — no rotation at all:

| field | changed | max delta | verdict |
|---|---|---|---|
| position | 0 / 6000 | 0 | exact |
| scale | 0 / 6000 | 0 | exact |
| quaternion | 8000 / 8000 | 0.0078 ≈ 1/128 | **8-bit** |
| SH deg 0 (`f_dc`) | 6000 / 6000 | 0.0139 | **8-bit** |
| SH deg 1–3 (`f_rest`) | 89999 / 90000 | 0.0039 = 1/256 | **8-bit** |
| opacity | 2000 / 2000 | 0.648 (logit) | **8-bit** on alpha |

Per-splat orientation change: **median 0.87°, p95 1.27°, max 1.67°**.

That pattern is exactly the `.splat` 32-byte record — float32 position and
scale, 8-bit quaternion, 8-bit RGBA — plus an 8-bit SH extension. gsbox
normalises everything through that internal model, so *every* pass costs it,
including ply → ply.

It changes nothing for spz/sog/splat/spx, where quantisation is inherent to the
container. It does mean **a float32 3DGS master comes back with 8-bit rotation,
colour, opacity and SH**, so vground prints an explicit note on ply output
rather than degrading a master silently. Keep the original.

## The sign is the hard part, and it is not solved

Estimating the up *axis* is reliable. Deciding which end of it is up is not, and
the honest position is that the geometric cues are weak.

On a real quarry capture (4,992,606 splats) the axis landed within 1.1° of
`+Z` — but the sign survived on a net vote of **+0.012** (which prints as
`confidence 0.03`), with two of five cues voting *wrong*:

| cue | value | verdict |
|---|---|---|
| `edge` — height-histogram sharpness asymmetry | −0.35 | **wrong** |
| `mass` — scene mass below the midpoint | −0.28 | **wrong** |
| `area` — splat footprint asymmetry | +0.51 | right |
| `horiz` — where the horizontal surfaces sit | +0.18 | right |
| `colour` — brightness asymmetry (sky) | +0.03 | no signal |

The diagnosis matters more than the numbers. `edge` and `mass` were designed for
**terrestrial** capture, where sky junk tapers upward and the ground is a hard
floor with nothing below it. A **nadir aerial** survey of a pit is a 2.5-D height
field with no sky at all: the rim plateau is one huge flat surface at a
consistent height — so the sharp edge is at the *top* — and the pit tapers
*downward* as it narrows. Both cues invert. No reweighting fixes that; the cue
set cannot tell the two capture geometries apart.

### How fragile, exactly

A vote of +0.012 out of a possible ±1 is not a small margin — it is noise.
Re-running the same file at
different `--sample` sizes perturbs the cues enough to **flip the answer**, while
the axis itself barely moves. Ground truth on this scene is `+Z` (EPSG:32756
puts height on Z, and the 1680 camera centres sit above the terrain):

| `--sample` | axis | cue-only sign | with `--cameras` |
|---|---|---|---|
| 10,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| 100,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| **400,000** (default) | ±Z | `+Z` ✓ | `+Z` ✓ |
| 1,000,000 | ±Z | `-Z` **wrong** | `+Z` ✓ |
| 4,992,606 (all) | ±Z | `-Z` **wrong** | `+Z` ✓ |

Every axis above lands within 0.03 of ±Z. **Only the sign moves** — and the
default sample size happens to be the one that gets it right, which is precisely
the kind of coincidence that hides a defect. Stated plainly: on this capture the
geometric sign vote is wrong more often than it is right, and the headline result
"vground agreed with ground truth" holds only at the default.

Three consequences, all live:

- **`--cameras` exists because of this, and it works.** One unambiguous test
  replaces five ambiguous ones, and it returned the correct sign at every sample
  size above. Use it whenever the poses exist. Camera *height* only decides
  when the cameras are clearly outside the scene, though — v0.2 requires more
  than 80% of the centres to sit beyond the scene's 2nd–98th height percentiles
  before it calls a capture aerial. v0.1's looser test (a 5% separation of
  medians) "decisively confirmed" the sign on an indoor walkthrough where it
  had no information at all: a floor carries more splats than a ceiling, so
  the scene median sits below eye level in every room, whichever way is up.
  Inside the scene, camera *orientation* takes over; see the walkthrough
  section below.
- **`resolve_sign()` combines the cues with placeholder weights.** A known gap,
  marked in the source — but the table above says the problem is the cue *set*,
  not the weights.
- **Do not tune `--sample` to change the answer.** If the sign moves when you
  resample, that is the tool telling you the sign is unresolved, not that one
  setting is better.

Because the sign is one bit and a wrong answer is obvious at a glance, the design
target is cheap recovery rather than perfection: the vote breakdown is always
printed, `--dry-run` reports without writing, and `--flip` is a one-flag re-run.

## Walkthroughs and interiors: indoors, the axis is the hard part

Two Insta360 X4 captures of the same laundry room — two fisheye lenses,
operator masked out, trained end-to-end by Spirula Studio — showed where the
geometry-only estimator breaks, and it is not the sign:

| capture | geometry alone | true up | verdict |
|---|---|---|---|
| 293 frames, camera held level | 4.8° from the floor normal, margin 7% | floor | right, by 7% |
| 1,453 frames, camera pointed into machine drums | a wall normal, margin 7% | 88.5° away | **wrong by 90°** |

Every interior cue tried as a tiebreak — the room being wider than tall, mass
resting on the floor, floors darker than ceilings, openings letting content
leak sideways but never up or down — came out within a few percent of a coin
flip on the second capture, so none of them is in the code. A box room is
genuinely ambiguous from its geometry. vground now says so instead of guessing:
when the runner-up axis is near-orthogonal and within 30% of the winner, it
prints the competing family and warns that the winner may be a wall.

What breaks the tie is how the camera was held. A walkthrough's poses carry an
up vector per frame, and the direction it pointed most often is gravity:

- **The mode, not the mean.** The trainer orients its world by the *mean*
  camera-up. On the drum-scanning capture the mean sat **45° from gravity** —
  most frames were pitched into a machine — while the mode of the same vectors
  stayed within 2.4° of it. That 45° is why the file opened tilted in every
  viewer, and why swapping Y and Z never fixed it.
- **A prior, refined — never the answer.** A selfie stick is rarely vertical.
  vground re-runs the polarization sweep inside a 30° cone around the mode,
  where the local maximum is the family the prior meant, and takes the floor's
  precision: 2.8° and 4.6° of correction on the two captures. A maximum sitting
  on the cone's edge means there is no floor near the prior, and vground falls
  back to the unconstrained axis with a warning rather than trusting either.
- **Found without being asked.** Poses are looked for beside the input — a
  `transforms.json`, a COLMAP `sparse/0`, or a Spirula run's `config.json` —
  up to four directories up, so the command stays `vground splat.ply`.
  `--no-cameras` turns it off; `--cameras` names them, and now accepts a whole
  dataset directory.
- **Checked before believed.** A trainer that normalises its world without
  writing the model back leaves `sparse/0` in a foreign frame, and every
  camera-derived answer would then be silently wrong. The reconstruction's own
  `points3D` are the witness: in a shared frame 86–98% of them land within
  1/400 of the scene's extent of a splat, against 11–33% for random points.
  Poses that fail the check are reported and ignored.
- **`--up-hint` for a splat that arrived alone.** An eyeballed axis (`z`, `-y`,
  or `0.03,0.73,0.68`) gets the same 30° refinement. One look in a viewer is
  enough, and it beats the camera prior when both exist.

The convention cost, stated plainly: COLMAP `images.*` is OpenCV, so camera-up
is −(row 1) of the stored world→camera rotation; `transforms.json` is OpenGL,
so camera-up is column 1 of the camera-to-world matrix. A `transforms.json`
written in OpenCV convention (some exporters do that) reads inverted. The cue
vote printed beside the answer is the tell, and `--flip` is the recovery.

None of this touches the aerial case. When the camera centres sit outside the
scene's height range — 100% of them on the quarry survey — the capture is not
a walkthrough, the way the camera was held says nothing about gravity, and
camera *height* decides the sign as in v0.1. The quarry reproduces the v0.1 answer
to the last printed digit, through `sparse/0` and through `transforms.json`.

## Which way is up, in the viewer you are about to open

`--up-axis y`, the default, is right for glTF, three.js and the dvlt pipeline.
It is **upside down in SuperSplat**, and that is not a SuperSplat bug. Its
loader (`@playcanvas/splat-transform`) labels ply, splat, ksplat, spz and sog
data with a 180° rotation about Z, because the 3DGS ply convention inherited
from COLMAP training is *Y-down*: gravity along −Y. A file whose up is −Y
loads floor-down; one whose up is +Y loads on its head; a Z-up file — Spirula's
native output — loads on its side. Verified in the source and in the live
editor, where a synthetic ply with a red tip at −Y rendered tip-up.

```
vground splat.ply --up-axis -y     # SuperSplat, PlayCanvas, most 3DGS ply viewers
vground splat.ply                  # glTF, three.js, dvlt (+Y up)
vground splat.ply --up-axis z      # CloudCompare, QGIS, Blender
```

The default stays `y` because the pipeline depends on it. Pick the axis for
the program you are about to open, not the one that sounds conventional.

## Key flags

| flag | default | meaning |
|---|---|---|
| `--cameras` | found beside the input | `transforms.json`, COLMAP `images.bin`/`.txt`, a sparse dir, or a dataset dir. Orientations give the axis a prior and the sign on a walkthrough; height gives the sign on a survey. |
| `--no-cameras` | off | do not look for poses beside the input |
| `--up-hint` | — | rough up direction in the input's frame (`z`, `-y`, or `x,y,z`), refined within 30°. Beats the camera prior. |
| `--up-axis` | `y` | `y` glTF/three.js/dvlt; `-y` SuperSplat and most 3DGS ply viewers; `z` CloudCompare/QGIS/Blender; `x`, `-x`, `-z` accepted |
| `-o`, `--output` | beside the input | output path; **its extension picks the format** |
| `--to` | extension of `-o` if it names a format, else same as input | `ply`\|`splat`\|`spx`\|`spz`\|`sog`\|`glb`; overrides `-o`'s extension |
| `--dry-run` | off | estimate and report, write nothing, build no gsbox |
| `--flip` | off | invert the chosen up direction |
| `--emit-matrix` | off | print the rotation as JSON on stdout |
| `--sample` | 400000 | splats sampled for estimation |
| `--selftest` | — | re-derive gsbox's rotation convention, then exit |

## Cost

Measured on the quarry capture (4,992,606 splats, 1.24 GB):

| stage | time |
|---|---|
| sample + estimate | **1.1 s** (416,051 splats) |
| gsbox write | ~47 s |
| **full run** | **48.5 s** |

vground's own work is ~2% of a run; the rest is gsbox rewriting the file. Use
`--dry-run` to check the answer before paying for the write.

## Where it fits

It is the missing half of `gsbox`: gsbox converts and transforms but cannot
*decide* a transform; vground decides but does not write. Neither duplicates the
other.

It does **not** replace `dvlt_postprocess.py`. That estimator has camera poses
throughout and uses them across four branches — a nadir-grid detector, a
camera-right null space, and two sign checks. vground reads poses only as a
sidecar, keeps one of those ideas (photographer-up, as a mode rather than a
mean) and gates it on a frame check. On a nadir survey it will still be *less*
reliable. Inside the pipeline, prefer the pose-based path; outside it, let
vground find the poses.

What it claims: the up **axis** is estimated well from geometry alone on open
and stepped scenes, deterministically; on a walkthrough with its poses beside
it, axis and sign both come from how the camera was held, refined by the floor.
What it does not claim: that the axis is reliable from geometry alone inside a
box-shaped room, that the **sign** is reliable without cameras, or that a gsbox
pass is lossless.
