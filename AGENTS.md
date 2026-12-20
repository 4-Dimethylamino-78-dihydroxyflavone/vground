# Instructions for coding agents

You are wiring `vground` into a photogrammetry or splat pipeline. It answers one
question — *which way is up in this model?* — and hands the rotation to gsbox.

Read [USAGE.md](USAGE.md) for the human-facing CLI reference. This file is about
judgement: when **not** to reach for it, which numbers decide whether it worked,
and what may not be claimed.

---

## 1. The problem this solves, and the one it doesn't

A reconstruction's world frame is arbitrary. Whatever fixed it — a COLMAP
solve, a feed-forward model, someone's export — the result opens on its side
unless something explicitly decided which way gravity pointed.

The pipeline that produced most of these scenes already decides this, from
**camera poses** (`dvlt_postprocess.py::detect_ground_rotation`). vground exists
for everything downstream of that: a splat trained by another program, a `.spz`
someone sent you, a model whose poses are long gone.

Two failure modes hide inside "orientation", and conflating them is the most
common integration mistake:

| | what it is | how it fails |
|---|---|---|
| **Axis** | the line gravity lies along | Estimated well from geometry on open and stepped scenes: 0.026° on synthetic ground truth, within 1.1° on a real quarry. **Ambiguous inside a box-shaped room**: floor/ceiling and each wall family polarise equally well, and on a 360° laundry-room walkthrough geometry alone picked a wall, 88.5° from the floor. Camera orientation (a walkthrough's poses) or `--up-hint` resolves it. |
| **Sign** | which end of that line is up | **Unreliable without cameras.** On a real nadir survey it was right by a net vote of +0.012 out of ±1 — and re-running the same file at five different `--sample` sizes flipped it: **wrong at four of the five**, correct only at the default. With poses: camera height decides on a survey, camera orientation on a walkthrough. |

The second is the dangerous one, because a wrong sign produces a *confident,
plausible-looking, upside-down* model. Keep the distinction sharp in anything
you report.

---

## 2. Decision rule

```
Do you have the capture's camera poses?
├── Yes, and you are inside the reconstruction pipeline
│     → use the pipeline's own pose-based estimator. It has four branches
│       (nadir-grid, camera-right null space, two sign checks) and vground
│       has one of them. Do not replace it with vground.
├── Yes, but you only have a finished model file
│     → vground <file>            poses beside it are found on their own:
│                                 transforms.json, sparse/0, or a Spirula
│                                 run's config.json, up to four folders up
│       vground <file> --cameras <transforms.json | sparse dir | dataset dir>
│       Then read the JSON; passing --cameras settles nothing by itself:
│         cameras.frame_ok false → the poses do not describe this splat and
│                                  were ignored; sign.source stays "cues"
│         cameras.aerial true    → a survey: camera height decides the sign
│                                  (sign.method "centres"); orientation is
│                                  ignored. This is the v0.1 behaviour.
│         prior.source "cameras" → a walkthrough: the camera-up mode is the
│                                  prior, refined within 30° by the floor;
│                                  sign.method "orientation"
│         prior null, not aerial → orientation cluster too weak or the
│                                  refinement hit its cone edge; cues only
└── No poses at all
      → vground <file>, geometry only.
        Outdoors / stepped: the axis is trustworthy; TREAT THE SIGN AS
        UNVERIFIED and say so.
        Indoors ("manhattan": true): the AXIS may be a wall. Look at the
        model once, pass --up-hint <axis>, and sign.source becomes "hint".
```

Two shortcuts sit beside that tree, and neither is an estimate:

- **`--assume-up <axis|x,y,z>`** — the caller *states* the input's up. Use it
  when the producer's convention is known and fixed (Spirula writes Z-up,
  INRIA/COLMAP trainers write Y-down). It gives an exact remap and is only as
  right as the claim. It also takes a vector, for reusing a passing estimate
  on another model **in the same verified frame**.
- **`vground-drop`** — the interactive front-end for people. It applies the §4
  gate per file and labels each one `AUTO` / `REUSE` / `FIXED` / `SKIP`. It is
  not for pipelines: call `vground` directly there and apply the gate yourself.
- **`--convert`** — format change only (`vground <file> --convert --to spz
  --out-version 3`). Nothing is estimated and nothing is rotated, so none of
  §4 applies and none of it may be claimed: a converted file is exactly as
  upright as its input was. Its output is not named `_vground`. gsbox's
  default spz is **v4**; pass `--out-version 3` when the consumer is not known
  to read v4. vground validates the version because gsbox does not — `-ov 5`
  silently writes v4.

**vground is still less capable than the pose-based path on a survey.** It now
has one of that estimator's four ideas — photographer-up, taken as a mode and
gated on a frame check — and none of the nadir-grid or camera-right machinery.
Never present it as an upgrade to `dvlt_postprocess.py`.

---

## 3. Running it

```powershell
$vground = "C:\path\to\vground\target\release\vground.exe"
$env:VGROUND_GSBOX = "C:\path\to\gsbox\gsbox.exe"

& $vground "D:\Splats\scene.ply" --cameras "D:\Splats\transforms.json" --emit-matrix
if ($LASTEXITCODE -ne 0) { throw "vground failed" }
```

**stdout is the answer; stderr is diagnostics.** Only `--emit-matrix` writes to
stdout, and it writes exactly one JSON object. Never parse stderr for the
result. Exit `0` = success, `1` = error.

Estimate first, write second. `--dry-run` costs ~1 s on a 1.24 GB file where the
full run costs ~48 s, so there is no reason to skip it in an automated flow:

```powershell
# Probe WITH the poses attached (named here, or discoverable beside $f).
$d = (& $vground $f --cameras $poses --dry-run --emit-matrix 2>$null) | ConvertFrom-Json
$ok = ($d.sign.source -eq 'cameras') -and $d.cameras.frame_ok -and
      (($null -ne $d.prior) -or ($d.margin -gt 0.15))   # walkthrough: a prior; survey: margin
if ($ok) { & $vground $f --cameras $poses --up-axis -y }  # -y if SuperSplat is the consumer
else { Write-Warning "$f needs a human look" }
```

Run `--selftest` after **any** gsbox upgrade. See §6 for what it does and does
not prove.

**When no gsbox is found, vground builds one** (gsbox ships no binaries): Go
from go.dev and gsbox's source at a pinned commit, both SHA-256-pinned, then
`go build`, then `--selftest`. That takes minutes and needs the network. In a
pipeline, decide up front: run `vground --ensure-gsbox` once as a setup step,
or set `V_NO_FETCH=1` so a missing gsbox is an immediate error rather
than a surprise download. `--dry-run` never builds one: a ply is estimated
without it, also with `V_NO_FETCH=1`; any other format is an error until there
is one. `vground --fetch` also copies gsbox beside the program, which makes that
folder complete for a machine with no network. Moving the pin
means rebuilding and re-running the self-test and the `--out-version` probes
against the new gsbox.

---

## 4. Verify before you believe it

Parse `--emit-matrix`. Schema:

```jsonc
{
  "input": "...", "output": "...",
  "up": [x, y, z],                     // sign already resolved — safe to use directly
  "up_axis": "y"|"-y"|"z"|…, "angle_deg": 90.06,
  "rotation": [[…],[…],[…]],           // 3x3 row-major
  "euler_deg": { "rx":…, "ry":…, "rz":…, "order": "R = Rz*Ry*Rx" },
  "score":…, "runner_up":…, "margin":…, "horiz_frac":…,
  "candidates": [[x,y,z,score], …],    // distinct sweep maxima, best first (up to 3)
  "manhattan": bool,                   // runner-up near-orthogonal and within 30% of the winner
  "prior": null | { "source": "cameras"|"hint", "dir": [x,y,z], "refined_deg":…, "contrast":… },
  "cameras": null | { "path": "...", "poses": n, "frame_ok": bool, "near":…, "baseline":…,
                      "inside":…, "outside":…, "aerial": bool,
                      "mode": null | { "dir": [x,y,z], "contrast":…, "mean_len":… } },
  "sign": { "source": "cues"|"cameras"|"hint", "method": "cues"|"orientation"|"centres"|"hint",
            "vote":…, "confidence":…, "edge":…, "area":…, "horiz":…, "colour":…, "mass":… }
}
```

With `--assume-up` nothing is estimated, and the JSON says so by leaving the
estimate out rather than faking it:

```jsonc
{ "input": "...", "output": "...", "assumed": true,
  "up": [x, y, z], "up_axis": "-y", "angle_deg": 90.0, "rotation": [[…],[…],[…]],
  "euler_deg": { … }, "sign": { "source": "assumed", "method": "assumed", "flip": bool } }
```

No `score`, `margin`, `manhattan`, `prior` or `cameras`. A consumer that gates
on `sign.source == "cameras"` correctly refuses these; check `assumed` first.

### Gate checks

| check | threshold | meaning if it fails |
|---|---|---|
| `sign.source` | `== "cues"` | The sign rests on five weak geometric cues. **This is the check that matters.** Find the poses, give a hint, or flag for human review. |
| `cameras.frame_ok` | `false` | Poses were found and **ignored**: they do not describe this splat. Everything camera-derived is absent. Find the matching model. |
| `manhattan` with `prior == null` | `true` | The axis itself may be a wall. Do not ship; get poses or a hint. With a prior, the flag is informational. |
| `prior.refined_deg` | > 20 | The floor was far from the prior — legal, but the camera was carried well off level or the hint was rough. Worth a look. |
| `margin` | < 0.15 | A genuinely different axis explains the scene nearly as well. Outdoors the axis is in doubt; indoors this is the normal wall/floor competition and `prior` is what matters. |
| `horiz_frac` | < 0.05 or > 0.95 | Degenerate scene — all-flat or all-vertical. The polarization objective has little to work with. |
| stderr `usable normals` | < 15% | Too few splats are flat enough to carry a normal. Weakly supported. |
| `sign.confidence` | < 0.35 | Cues disagreed (source `cues`), or a weak orientation cluster (method `orientation`, where it is the contrast). |

`sign.confidence` is **not a probability**. For cues it is `min(2.5·|vote|, 1)`,
so it saturates at 1.00 for any |vote| ≥ 0.4; for `centres` and `hint` it is
hard-set to 1.0; for `orientation` it is the camera-up cluster contrast. Use it
as a traffic light, and use `sign.source` plus `cameras.frame_ok` as the real
gate.

`sign.vote` changes units with `sign.method`: a dimensionless cue score for
`cues`, a camera/scene separation fraction for `centres`, the cluster contrast
for `orientation`, `1` for `hint`. Only its sign is comparable across them.

### The round-trip check, and what it cannot tell you

Re-running vground on its own output (copy it to a new name to sidestep the
guard) re-estimates to **≈0° residual** — measured 0.36°, which is gsbox's 8-bit
quaternion requantisation, not estimator error.

**That check validates the axis and the write. It cannot validate the sign, and
it is worse than useless if you read it that way.** Every cue is a function of
`dot(pos, u)` and `dot(normal, u)` alone, so all five are invariant under the
rigid rotation vground just applied and odd under `u → −u`. A geometry-only run
therefore *reproduces its own sign decision* on its own output: the residual
comes out ≈0° whether the sign was right or wrong. Demonstrated on a synthetic
pit with known `up = +Z` — a run that resolved `−Z` (upside down) re-estimated
to 0.001°, while the correctly-signed output re-estimated to 179.999°.

So a residual near 180° does **not** mean the sign was wrong. It means the
written sign came from `--cameras` or `--flip` and the geometric cues disagree
with it — the expected result on exactly the captures where the cues are known
to be weak.

The only real checks on the sign are `--cameras` with poses that are decisive,
or a human looking at the model.

---

## 5. Failure modes and responses

| observation | do this |
|---|---|
| `sign.source == "cues"` on a nadir aerial capture | **The known weak case.** The `edge` and `mass` cues assume terrestrial capture and invert on a 2.5-D height field with no sky. Find the poses. |
| `"manhattan": true` and `"prior": null` | **The known interior case.** Geometry alone picked one of three orthogonal families and may have picked a wall — it did, by 88.5°, on a real 360° walkthrough. Get the poses beside the file, or look once and pass `--up-hint`. |
| `cameras.frame_ok == false` | The sparse model is not in the splat's frame (re-run reconstruction, or a trainer that normalised without writing back). Nothing camera-derived was used. Do not "fix" it by passing the poses again. |
| `the camera-up vectors do not agree on a direction` | A multi-camera rig with one lens mounted upside down, or a genuinely tumbling capture. No prior. `--up-hint`. |
| `ran into the edge of its 30° cone` | No horizontal family near the prior; the camera was carried > ~30° off level or the hint was wrong. vground fell back to geometry alone — treat the output as unverified. |
| Opens on its side or upside down in SuperSplat, but `up` looks right | Target axis, not estimate. SuperSplat reads ply as Y-down; use `--up-axis -y`. Do not "fix" it by rotating in the viewer — the file is what gets shared. |
| Output is upside down | `--cameras` if poses exist; `--flip` if not. Do not "fix" it by rotating downstream — the file is wrong, not the viewer. |
| `margin` < 0.15 | Scene lacks the horizontal/vertical contrast the objective reads. Common in vegetation, rubble, or object-centric scans. Verify against a second capture of the same site. |
| `only N% of sampled splats are flat enough` | Under-trained or noisy splats. Rounder Gaussians carry no orientation. Treat the axis as a suggestion. |
| `no per-splat rotation/scale fields` | Point cloud or mesh. Out of scope in v1 — do not work around it by faking splat fields. |
| `gsbox cannot write .ksplat` | Expected. gsbox reads ksplat and never writes it. Pass `--to`. |
| `the ply payload ends before its header's vertex count` | Truncated file. The estimate proceeds on partial data. Re-copy the source before trusting the answer. |
| The sign changes when you change `--sample` | **Measured: it does, on a real capture — 4 of 5 sample sizes gave the wrong sign while the axis stayed within 0.03 of ±Z.** This is the tool telling you the sign is unresolved. Do not shop for a sample size that gives the answer you expected. Get poses and use `--cameras`, which returned the correct sign at every sample size tested. |
| Tempted to raise `--sample` to "improve" the axis | The axis is already stable — it moved under 0.5° across a 500× range of sample sizes. Raising it costs I/O and changes nothing you need. |
| Tempted to hand-tune `resolve_sign()` weights | Read §6 first. The weights are a known placeholder, and the failure is structural, not a weighting problem. |

---

## 6. Honesty guardrails

These constrain what you may write in reports, commit messages and PR
descriptions.

- **Never claim the sign is verified when `sign.source` is `"cues"`.** State that
  the axis was estimated geometrically and the up/down direction is unconfirmed.
  On the one real capture this was validated against, the cue-only sign was
  **wrong at four of five sample sizes**, correct only at the default, and even
  there on a net vote of +0.012 out of ±1 — so the headline "vground agreed with
  ground truth" is a property of the default setting, not of the method. That is
  luck, and it must be reported as such.

- **`--selftest` proves less than it looks like.** It asserts that gsbox's Euler
  composition is still `R = Rz·Ry·Rx` (from positions), that each splat's
  **minor axis** lands within 5° of where the rotation puts it, and that SH bands
  1–3 **move** while `f_dc` and `scale` stay put. Three limits worth naming:
  the minor-axis test is one column of the splat frame compared as an *unsigned*
  direction, so a gsbox that rolled every splat about its own normal, or flipped
  that normal, would pass unchanged; the SH test proves the coefficients *moved*,
  not that they moved *correctly* (that needs an independent Wigner-D
  implementation, the very thing delegation exists to avoid); and it exercises
  ply only. It catches a gsbox that stopped rotating SH. It would not catch one
  that rotated it wrongly.

- **Output is not lossless.** Every gsbox pass, including an identity one,
  requantises quaternions, colour, opacity and SH to 8 bits — median 0.87°
  per-splat orientation change. Positions and scales are exact. Do not describe a
  vground run as "just a rotation" of a float32 master.

- **`resolve_sign()` uses placeholder weights.** This is marked in the source and
  in ADR-0001. Do not present the cue combination as tuned or validated.

- **Orientation only.** vground does not change scale, position, or yaw. It is
  not georeferencing. A model that is upright is not thereby in any particular
  horizontal orientation or datum.

- **Do not claim mesh support.** v1 estimates from splat normals. A `.glb` input
  is accepted because gsbox reads *splat* glb; a triangle-mesh glb is rejected
  after conversion.

- **Never claim geometry alone resolved an interior.** In a box-shaped room the
  polarization objective cannot tell floor from wall; every tiebreak measured
  on the laundry-room scan was within a few percent of a coin flip and none is
  in the code. When `prior` is null and `manhattan` is true, the axis is a
  guess with a 1-in-3 prior, and reports must say so.

- **Camera orientation rests on a stated convention, not a detected one.**
  COLMAP `images.*` is read as OpenCV, `transforms.json` as OpenGL. An
  exporter that writes OpenCV poses into a `transforms.json` produces an
  inverted answer with `sign.source == "cameras"`. The cue vote printed beside
  the decision is the only tell in the log; a report that leans on
  orientation from a `transforms.json` must name that assumption.

- **The frame check is strong only with `points3D`.** A COLMAP model beside
  the splat is verified by its own sparse points (86–98% land on a splat vs
  11–33% random, measured). A bare `transforms.json` is verified only by a
  loose box around the scene, which catches a scale or translation mismatch
  and nothing subtler.

- **`--up-axis -y` is a viewer fact, not a gravity fact.** It makes a ply load
  floor-down in SuperSplat because that viewer reads ply as Y-down. Do not
  describe such output as "Y-up", and do not assume other viewers agree — the
  README lists which do.

- **An `--assume-up` output was not estimated.** Report it as "remapped from
  the stated Z-up" (or similar), never as "levelled" or "detected". An axis
  remap keeps whatever tilt the file already had: on the car capture the
  estimated floor sat 7–12° from Spirula's Z axis.

- **A `REUSE` borrows a floor, it does not find one.** vground-drop reuses a
  sibling's `up` only when both models share a camera path and both pass the
  **points3D-backed** frame check against it (a bare `transforms.json` is never
  enough). Even then, two passing siblings of one scene
  disagreed by **5.8°** (a full run and a SuperSplat crop of it). That spread is
  the honest uncertainty of the estimate on that scene, and the plan prints it.

- **Determinism is real and worth claiming.** There is no RNG anywhere in the
  estimator, the mode search or the frame check (its random baseline is a
  fixed-seed LCG). Same input, same matrix, every time.

- **Do not report the axis vector from stderr as "up".** The `axis ±[...]` line
  is unsigned. The sweep searches the `+Z` hemisphere, so it is *normally*
  reported in the input frame's `+Z` half — but refinement is not clamped back to
  it, so a model whose gravity already lies in or near that frame's XY plane (an
  already-Y-up splat, say) can come back with a small negative `z`. Read nothing
  into that sign. The resolved direction is the `rotate up = [...]` line and the
  JSON `up` key.

---

## 7. Cost model

Measured on the quarry capture: 4,992,606 splats, 1.24 GB ply.

| stage | cost | notes |
|---|---|---|
| header + strided sample | ~1.1 s | 416,051 splats; dominated by I/O |
| moment build + sweep | negligible | 21 accumulators, then O(1) per direction |
| pose sidecar | +0.1–0.4 s | `images.bin` + `points3D`, one hash of the sample, 50k point tests, the mode search; measured on 1,680 and 1,453 poses |
| gsbox write | ~47 s | the whole cost of a real run |
| **full run** | **48.5 s** | |
| `--dry-run` | **1.1 s** | |

Consequences:

- **`--dry-run` is ~2% of a run.** Always estimate before writing in an
  automated flow; there is no excuse for a wrong 48-second write.
- **A non-ply input costs an extra gsbox decode**, and that decode still happens
  under `--dry-run`. Budget two conversions for spz/sog/spx/ksplat/glb inputs.
- **Sample size is not an accuracy lever for the axis.** The sweep does not scale
  with it, and the axis moved under 0.5° across a 500× range. It *is* enough to
  flip the cue-only **sign** — see §5. Treat that as instability to report, never
  as a knob to turn.
