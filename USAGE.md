# vground on Windows — the no-assumptions guide

Someone hands you a 3D splat. It opens on its side, or upside down, because the
program that made it had no idea which way gravity pointed. `vground` works out
which way is up and writes a corrected copy next to the original.

It does not convert formats, retopologise, rescale, or touch your original file.
It rotates. That's all it does.

Everything below is copy-pasteable into PowerShell.

---

## 1. One-time setup

### 1.1 Build the program

You need Rust. If `cargo --version` prints nothing, install from
<https://rustup.rs> first, then reopen PowerShell.

```powershell
cd C:\path\to\vground
cargo build --release
```

Takes a few seconds — there are no dependencies to download. The program lands at
`C:\path\to\vground\target\release\vground.exe`.

### 1.2 Get gsbox

`vground` decides the rotation; **gsbox applies it**. Without gsbox, vground will
not run at all — it locates gsbox before it even looks at your input, so even
`--dry-run` fails with `gsbox not found`.

Download a release from <https://github.com/gotoeasy/gsbox> and unzip it
anywhere. Then tell vground where it is — pick whichever suits you:

```powershell
$env:VGROUND_GSBOX = "C:\path\to\gsbox\gsbox.exe"
```

To make that permanent, add the same line to your profile
(`notepad $PROFILE`). Alternatives, tried in this order:

1. `--gsbox "C:\path\to\gsbox.exe"` on the command line
2. the `VGROUND_GSBOX` environment variable
3. `gsbox.exe` sitting **next to** `vground.exe`
4. `gsbox` on your `PATH`

### 1.3 Confirm the pairing works

```powershell
vground --selftest
```

```
[vground] gsbox   C:\path\to\gsbox\gsbox.exe
[vground] ok      R = Rz·Ry·Rx confirmed (position error 0.0000000); quaternions rotate
                  (minor axis within 0.95°); SH deg1-3 rotate (135/135 moved);
                  f_dc/scale invariant; decomposition round-trip 7.11e-15
```

It rotates three splats — anisotropic, distinctly oriented, carrying SH out to
degree 3 — through gsbox and checks that the result matches the rotation
convention vground assumes. **Re-run it after upgrading gsbox**: if a new release
changed that convention or stopped rotating spherical harmonics, every output
would be silently, plausibly wrong, and this is what catches it.

### 1.4 Make it easy to type

```powershell
Set-Alias vground "C:\path\to\vground\target\release\vground.exe"
```

Lasts until you close the window; put it in `$PROFILE` to keep it. The rest of
this guide assumes the alias exists.

---

## 2. Your first run

**Always look before you write.** A 1.24 GB splat takes ~48 s to rewrite but
only ~1 s to estimate, so check the answer first:

```powershell
vground "D:\Splats\quarry.ply" --dry-run
```

Happy with it? Drop the flag:

```powershell
vground "D:\Splats\quarry.ply"
```

That writes `D:\Splats\quarry_upright_vground.ply`. Your original is untouched.

**Quote any path containing spaces.** `D:\My Splats\site.ply` without quotes is
read as two arguments and fails.

### Which "up" do you want?

There are two conventions and they are both correct:

```powershell
vground quarry.ply                  # Y-up — glTF, three.js, most web viewers (default)
vground quarry.ply --up-axis z      # Z-up — CloudCompare, QGIS, ArcGIS, Blender
```

Pick the one your *next* program expects. Getting this wrong looks exactly like
the bug you were trying to fix.

---

## 3. Reading the output

Everything starting with `[vground]` goes to **stderr** — progress and
diagnostics. Only `--emit-matrix` writes the *answer* to **stdout** (`--help`
also prints its usage text there). They are separated so you can capture the
answer without the chatter.

A healthy run:

```
[vground] input   quarry.ply  (4,992,606 splats, sampled 416,051, 43% usable normals)
[vground] axis    ±[-0.019, -0.001, +1.000]  score 0.1456  runner-up 0.1221 (margin 16%)  horizontal 45%
[vground] sign    as-estimated  confidence 0.03   (edge -0.35  area +0.51  horiz +0.18  colour +0.03  mass -0.28)
[vground] cameras 1680 poses (transforms.json): centres at +0.093, scene at -131.228 along the axis
                  — cameras above the scene, so sign is as-estimated (confirming the geometric vote)
[vground] rotate  up = [-0.019, -0.001, +1.000]   90.06° to y-up   ->  -rx -90.034944 -ry -1.076849 -rz -1.076192
[vground] note    gsbox re-encodes via its 8-bit splat model: ...
[vground] wrote   quarry_upright_vground.ply  (gsbox p2p)
```

Read those two vector lines carefully, because they are different things:

- **`axis ±[...]`** is the *unsigned* axis — the line gravity lies along. The
  sweep searches the `+Z` hemisphere, so it is normally reported in the `+Z` half
  of the input's frame, which means it can point at the ground while the run is
  perfectly correct. (Refinement isn't clamped back to that hemisphere, so a file
  that is already Y-up — gravity sitting on the frame's equator — can report a
  tiny negative `z`. That is not a fault.) The `±` is there to remind you not to
  read a direction out of this line at all.
- **`rotate up = [...]`** is the *resolved* direction after the sign vote, any
  camera verdict, and `--flip`. **This is the one that says which way is up.**

The Euler angles on the `rotate` line are exactly what gets handed to gsbox, so
you can reproduce the write by hand if you want to.

### The three numbers actually worth checking

**`usable normals`** — the share of sampled splats flat enough for their minor
axis to mean "surface normal". Round or near-transparent Gaussians are skipped.
40–90% is normal. Below 15% you get a warning and the axis is weakly supported.

**`margin`** — how much better the winning axis is than the best *genuinely
different* one (at least 20° away). High margin means the scene decisively
picked an axis. Below 15% you get a warning: a competing axis explains the scene
nearly as well, so verify before trusting it.

**`confidence`** on the sign line — this is the one that bites. It is the
combined strength of five geometric votes about which end of the axis is up.
Near 1.0 is decisive; below 0.35 you get a warning. **The axis is usually right
and the sign is the risk.** See §6 if the result comes out upside down.

The `cameras` line overrides all of that **only when it is decisive** — the
camera centres have to sit more than 5% of the scene's extent away from the
scene median along the axis. When they do, the line says whether it *confirmed*
or *OVERRODE* the geometric vote. When they don't — a walkthrough, a mid-tunnel
capture, anything where the cameras are *inside* the scene — it prints
`indecisive, keeping the geometric vote` and the five weak cues still decide.
Passing `--cameras` is not the same as the cameras having answered; check the
line, or check `sign.source` in `--emit-matrix` output.

---

## 4. Copy-paste recipes

### Use the camera poses when you have them

This is the single biggest quality improvement available. If the capture came
from your own pipeline, the poses are probably sitting right next to the splat:

```powershell
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\transforms.json"
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\sparse"        # COLMAP dir
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\sparse\0\images.bin"
```

Accepted: nerfstudio `transforms.json`, COLMAP `images.bin` or `images.txt`, or
a directory containing them (it looks for `images.bin`, `images.txt`,
`0/images.bin`, `0/images.txt` in that order).

### Upright and change format in one pass

Both happen in a single gsbox call, so the file is only re-encoded once:

```powershell
vground "D:\Splats\quarry.ply" --to spz
```

Writes `quarry_upright_vground.spz`. Valid targets: `ply`, `splat`, `spx`,
`spz`, `sog`, `glb`. **`ksplat` cannot be written** — gsbox reads it but never
writes it, and vground says so rather than failing obscurely.

### Put it somewhere specific

```powershell
vground "D:\Splats\quarry.ply" -o "D:\Deliverables\quarry_site_upright.spz"
```

The extension on your `-o` path **chooses the format** — that writes a real
`.spz`.

If you pass `--to` as well, **`--to` wins**, and vground will write `--to` data
under your `-o` name — producing a file whose extension lies. It warns when the
two disagree, but the warning is all that stops you. Pass one or the other
unless you specifically mean that.

### Batch a whole folder

```powershell
Get-ChildItem "D:\Splats" -Filter *.ply |
  Where-Object { $_.BaseName -notlike "*_upright_vground" } |
  ForEach-Object {
    Write-Host "--- $($_.Name) ---"
    vground $_.FullName --dry-run
  }
```

Drop `--dry-run` once you're happy. The `Where-Object` filter is belt-and-braces
— vground already refuses to rotate its own output twice.

### Survey a folder without writing anything

```powershell
Get-ChildItem "D:\Splats" -Filter *.ply | ForEach-Object {
  $j = & vground $_.FullName --dry-run --emit-matrix 2>$null
  $d = $j | ConvertFrom-Json
  [PSCustomObject]@{
    file       = $_.Name
    angle_deg  = [math]::Round($d.angle_deg, 2)
    margin     = [math]::Round($d.margin, 3)
    sign_conf  = [math]::Round($d.sign.confidence, 2)
  }
} | Format-Table
```

Anything with a low `margin` or low `sign_conf` is worth eyeballing before you
trust it.

### Get the matrix and apply it yourself

`--emit-matrix` prints JSON on stdout, including the exact gsbox flags:

```powershell
vground "D:\Splats\quarry.ply" --dry-run --emit-matrix 2>$null |
  Set-Content matrix.json -Encoding utf8
```

```jsonc
{
  "input": "...", "output": "...",
  "up": [-0.019, -0.001, 0.999],       // estimated up, in the input's frame
  "up_axis": "y", "angle_deg": 90.06,
  "rotation": [[...],[...],[...]],     // 3x3, row-major
  "euler_deg": { "rx": -90.03, "ry": -1.08, "rz": -1.08, "order": "R = Rz*Ry*Rx" },
  "score": 0.1456, "runner_up": 0.1221, "margin": 0.16, "horiz_frac": 0.45,
  "sign": { "source": "cues", "vote": 0.012028, "confidence": 0.030071, "edge": -0.350000, ... }
}
```

`up` already has the sign resolved, so it is safe to use directly. Two fields
need care:

- **`sign.source`** is `"cues"` or `"cameras"`, and it changes what `vote`
  *means*: with `cues` it is the weighted geometric vote (roughly −1…+1); with
  `cameras` it is the camera/scene separation as a fraction of scene extent.
  Only the sign is comparable between them.
- **`sign.confidence`** is `1.0` whenever `source` is `cameras` — asserted, not
  measured. It saturates for cue votes too (anything at or past |0.4| prints
  1.00), so treat it as a traffic light, not a probability.

> **Do not use `>` to save it.** Windows PowerShell 5.1 redirects as **UTF-16LE**
> (first bytes `FF FE`), which most JSON parsers reject outright — measured on a
> clean `-NoProfile` session. `Set-Content -Encoding utf8` as above writes UTF-8
> *with* a BOM (`EF BB BF`), so read it with `utf-8-sig` in Python. Piping inside
> PowerShell (`$j | ConvertFrom-Json`) passes a string in memory, has no encoding
> step at all, and needs none of this.

### Check after upgrading gsbox

```powershell
vground --selftest
```

Do this every time. It is the only thing standing between a changed gsbox
convention and a folder of confidently wrong outputs.

---

## 5. Every option, and whether you should touch it

### The ones you'll actually use

| flag | default | what it does |
|---|---|---|
| *(first argument)* | — | **The splat to straighten.** `ply`, `splat`, `spx`, `spz`, `sog`, `ksplat`, `glb`. |
| `--cameras <path>` | — | **Poses to settle the up/down sign.** Use whenever they exist. |
| `--dry-run` | off | Estimate and report; write nothing. Use before every real run. |
| `--up-axis <y\|z>` | `y` | `y` for web viewers/glTF, `z` for CloudCompare/QGIS/Blender. |
| `-o`, `--output <file>` | beside the input | Where to write. |
| `--to <ext>` | same as input | Convert while uprighting. `ksplat` is not a valid target. |
| `--flip` | off | Invert the chosen direction. The fix when output is upside down. |

### Occasionally useful

| flag | default | when to change |
|---|---|---|
| `--emit-matrix` | off | Scripting, auditing, or applying the rotation with your own tooling. |
| `--sample <n>` | 400000 | Splats sampled for estimation. Minimum 1000. Raising it is nearly free (the sweep is O(1) per direction); lowering it only helps on very slow storage. |
| `--gsbox <path>` | auto-discovered | If gsbox isn't where vground looks. |
| `--selftest` | — | After upgrading gsbox. |

### Notes and sharp edges

- **Write flags as `--to spz`, not `--to=spz`.** The `=` form is not supported
  and reports `unknown option`.
- **`--sample` is a target, not a cap**, and its minimum is 1000. The stride is
  `total / sample` rounded down, so any file with fewer than twice the budget is
  read in full — with the default, a 700k-splat file reports `sampled 700,000`.
- **`--sample` barely moves the axis, but it can flip the sign.** Measured on a
  real capture across a 500× range (10k → 5M): the axis stayed within 0.03 of the
  same direction every time, while the up/down sign came out *wrong at four of
  the five settings* without `--cameras`. Leave `--sample` alone. If the result
  changes when you change it, that means the sign is unresolved — not that one
  setting is better. Fix it with poses, not by resampling.
- **`--flip` is applied *after* everything else**, including a decisive
  `--cameras` verdict. If you pass both and they disagree, `--flip` wins — it is
  a manual override, so use it only when you have looked at the result.
- **`--dry-run` is not free.** gsbox must still be findable, and a non-ply input
  is still decoded to a temporary ply before the estimate. It is cheap for ply
  inputs and merely *cheaper* for everything else.
- **A `.ksplat` input needs an explicit `--to`.** vground reads ksplat but the
  output format defaults to the input format, and gsbox cannot write ksplat.
- **Compressed output uses gsbox's default quality.** `spz`/`sog`/`spx` writes go
  out at gsbox quality 5; vground exposes no flag for it. If you need another
  setting, use `--emit-matrix` and run gsbox yourself with `-q`.
- **`--selftest` ignores everything else** except `--gsbox`, which chooses the
  binary to test. Invalid options are still rejected before it runs.

---

## 6. Troubleshooting

| symptom | cause and fix |
|---|---|
| `gsbox not found (tried: ...)` | vground delegates all writing to gsbox. Do §1.2, or pass `--gsbox`. Note gsbox is located *before* anything else, so this appears even for `--dry-run` and even with no input file. |
| `--gsbox <path>: cannot run this binary` | The path you gave is wrong. vground refuses to quietly fall back to another gsbox when you named one explicitly. |
| ``unknown option `--to=ply` (try --help)`` | Use a space: `--to ply`. The `=` form isn't supported. |
| ``--output needs a value, but got the flag `--dry-run` `` | You left a value off. vground refuses to treat the next flag as your filename. |
| `the ply payload ends before its header's vertex count` | The file is truncated — probably an interrupted write or copy. The estimate still runs on what was readable; treat the result as provisional and re-copy the file. |
| **The result is upside down** | The sign vote lost. First try `--cameras` with the capture's poses — that settles it properly. If you have no poses, `--flip`. |
| `sign is a close call` warning | The five geometric cues disagreed. The answer may still be right, but check it. Aerial nadir surveys are the known weak case. |
| The result flips when you change `--sample` | Measured, and expected when the sign is marginal. It means the sign is genuinely unresolved. Use `--cameras`; do not hunt for the sample size that "looks right". |
| `a competing axis scores nearly as well` | Low margin. Common in scenes with little vertical structure, or mostly-round Gaussians. Verify against a second capture of the same site if you can. |
| `only N% of sampled splats are flat enough` | Under-trained or very noisy splats. The axis estimate is weakly supported; treat the result as a suggestion. |
| `no per-splat rotation/scale fields` | You pointed it at a plain point cloud or a mesh. v1 estimates from splat normals only; mesh support is deferred. |
| `is already a vground output; refusing to rotate it twice` | Working as designed. Rotate the original, not the result. |
| `gsbox cannot write .ksplat` | gsbox reads ksplat but cannot write it. Pick another `--to`. |
| ``ply format is `ascii` `` | vground reads binary little-endian ply. Convert first: `gsbox p2p -i in.ply -o out.ply`. |
| `output would overwrite the input (... are the same file)` | Your `-o` resolves to the input — possibly via different casing or a relative path. Give it a distinct name. |
| Output slightly differs even where you didn't rotate | Expected. Every gsbox pass re-encodes through an 8-bit splat model — see the note it prints, and the README table. |
| JSON parser rejects your saved `--emit-matrix` file | PowerShell `>` writes UTF-16LE on 5.1. Save with `\| Set-Content f.json -Encoding utf8` and read with `utf-8-sig`, or skip the file and pipe to `ConvertFrom-Json`. |
| Paths with spaces fail | Quote them. |
| Want to script it | Exit code `0` = success, `1` = error. `--help` exits `0`. |

---

## 7. How long it takes

Measured on a 4,992,606-splat, 1.24 GB capture:

| stage | time |
|---|---|
| sample + estimate (`--dry-run` stops here) | **1.1 s** |
| gsbox write | ~47 s |
| **full run** | **48.5 s** |

Roughly 98% of a real run is gsbox rewriting the file, which is why `--dry-run`
is cheap enough to use every time.

---

## 8. What it does not do

- It does **not** modify your input file. It writes a new one, and it refuses to
  run if the output resolves to the same file — including a differently-cased or
  relative `-o` naming it, which on Windows is the same file.
- It does **not** translate or rescale the scene. The only transform applied is a
  rotation; georeferencing and metric scale are somebody else's job. Note that
  the *container* can still cost precision: `ply` output keeps positions and
  scales bit-exact, but `spz`/`sog`/`spx` quantise positions onto a fixed-point
  grid (~1/4096 of scene units) and requantise the log-scales by up to ~3%. Keep
  a `ply` master if exact geometry matters.
- It does **not** choose a yaw. It applies the *shortest* rotation that puts the
  scene upright, so whatever heading the scene had, it keeps.
- It does **not** handle meshes or plain point clouds yet — it needs per-splat
  rotations and scales to read normals from.
- It does **not** write model files itself; gsbox does. That is why a gsbox pass
  costs you 8-bit requantisation of rotation, colour, opacity and SH — and, for
  the compressed targets, position and scale quantisation on top. vground only
  prints the requantisation note for `ply` output; the compressed formats lose
  strictly more, silently.
- It does **not** guarantee the sign — not even with `--cameras`. Poses settle it
  only when the camera centres sit clearly outside the scene; otherwise vground
  reports `indecisive` and falls back to the five geometric cues. Read §3, and
  check `sign.source`.
