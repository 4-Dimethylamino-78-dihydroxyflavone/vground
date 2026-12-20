# vground on Windows — the no-assumptions guide

Someone hands you a 3D splat. It opens on its side, or upside down, because the
program that made it had no idea which way gravity pointed. `vground` works out
which way is up and writes a corrected copy next to the original.

It does not convert formats, retopologise, rescale, or touch your original file.
It rotates. That's all it does.

Everything below is copy-pasteable into PowerShell.

---

## 0. Just want it upright in SuperSplat? Drag and drop

`vground-drop.exe` is built beside `vground.exe`, also works copied alone to
another machine (it carries the same code), and does the whole job without
typing flags. After the one-time setup in §1 (build, and point it at gsbox):

1. **Drag** one or more splats, or whole folders, onto `vground-drop.exe`.
   Or double-click it and drag them into the window. Folders are searched
   four levels deep.
2. **Pick what should happen:** `1` SuperSplat, `2` Y-up (glTF / three.js),
   `3` Z-up (Blender / CloudCompare) put the files upright for that viewer;
   `4` **Convert only** changes the format and rotates nothing. Enter repeats
   your last choice.
3. **Read the plan, press Enter.** Each file gets one line saying what will
   happen to it, and why:

```
  1   REUSE  ..._dataset_2_20261130-165125.ply   829 MB  #2's floor → -y-up, turn 83.2°
        fixed: same camera poses as #2, which passed — reusing its floor; the 2 passing siblings agree within 5.8°
        auto not trusted here (it would turn 41.5°):
          - no floor lies within 30° of the camera-up direction (under-trained or tilted capture)
          - only 8% of splats are flat enough to show a surface direction
  2   AUTO   ..._dataset_2_20261130-170005.ply   1.74 GB  turn 83.2°
        auto: floor found near the camera-up direction; up/down from how the camera was held
        levels a 6.9° tilt that a plain z-up remap would leave in
```

| tag | what it does |
|---|---|
| `AUTO` | vground's own estimate. Used only when it passes every check in AGENTS.md §4: camera poses matched the splat and decided up/down, the floor search found a floor, enough splats were usable. Levels a tilted scene, which a plain axis swap can't. One exception: when the only complaint is that the floor sits 20-30° from how the camera was held, it is still `AUTO`, with a yellow "worth a look" line — check that file after it is written. `--yes` skips those. |
| `REUSE` | The estimate failed on this file, but another file in the batch was trained from the **same COLMAP poses**, both passed the points3D frame check against them, and that one's estimate passed. Same world frame, so its floor applies here. Typical for an under-trained run next to a finished one, or a SuperSplat crop next to its source. If you flip or skip the donor, the borrower follows. |
| `FIXED` | An exact 90°/180° axis remap, e.g. "assuming Z-up". Used when the estimate failed and nothing could be reused. The rotation is exact; the *assumption* comes from how the camera was mostly held, else from Spirula's Z axis, which is the mean camera-up and not gravity. Offered only when the poses matched the splat and it isn't a drone survey. It leaves in whatever tilt the file already had. |
| `CONV` | Format change only, no rotation: every row of a convert-only batch, or a row you set to `c` by hand. Named without `_vground`, because that mark means "already rotated". |
| `SKIP` | Already facing the right way, or no safe fallback. Type its number to choose by hand. |
| `ERROR` | vground could not read the file. Type its number to see why and to try reading it again (`p`) once the cause is fixed. |

Type a file's **number** to override it: auto, auto flipped, "the file is
Z-up / Y-up / Y-down", reuse a sibling, `c` to convert it without rotating
(when the estimate is not trusted and you only want a smaller file), or skip.
Nothing is written until you press Enter on the plan. Output lands beside each input as
`<name>_supersplat_vground.ply` (or `_yup_` / `_zup_`); originals are never
touched.

**One window for the whole sitting.** The window does not close after a batch.
From the plan, and again once a batch is written, you can go somewhere else
instead of starting over:

| key | where | what it does |
|---|---|---|
| `r` | after writing | Retry only the files that failed. Each failure prints its reason and, where there is one, what to do first (close the file in the viewer, free disk space, …). |
| `b` | plan, after writing, format menu | Same files, ask the viewer / format again. Files this sitting already wrote are not picked up as new inputs. |
| `m` | everywhere | Start over with new files. |
| `o` | after writing | Open the output folder. |
| `q` | everywhere | Quit. |

After a clean batch, Enter means "new files". After a batch with a failure,
Enter does nothing: you have to pick a letter, so a failure cannot scroll past
unread.

**A dropped path that says "not found":** the Windows console cuts a
drag-dropped path at 259 characters. vground-drop notices a path that long,
looks in its folder for what starts with the surviving part, and completes it
(asking which, if several do). If the cut fell inside a folder name it cannot,
and says to paste the full path instead (Shift+right-click → Copy as path).

**Formats:** after the first question it asks for an output format.

| # | format | notes |
|---|---|---|
| `1` | keep | Each file stays in its own format. Upright batches only. |
| `2` | SOG v2 | PlayCanvas / SuperSplat compressed, lossy. Asked for as v2 explicitly: gsbox v4.10 writes v3 by default. |
| `3` | SPZ v3 | Niantic, lossy. The gzip container; the version most viewers read. |
| `4` | SPZ v4 | gsbox's newest SPZ container (its default), slightly smaller. Check your viewer reads it before relying on it. |
| `5` | GLB | glTF with `KHR_gaussian_splatting`. About the size of the ply. |
| `6` | PLY | Standard 3DGS ply. |
| `7` | SPX | Reall3dViewer, lossy. |
| `8` | splat | antimatter15 `.splat`, lossy, no view-dependent colour. |
| `9` | SOG v3 | The newer SOG. Needs gsbox v4.10+, and a viewer that reads v3. |

The compressed ones are far smaller: the 1.30 GB car splat became a 61 MB
`.sog`, written and rotated in one gsbox pass (251 s). Scripted:
`--format same|ply|sog|sog3|spz|spz3|spz2|spx|splat|glb` (bare `spz` is v4,
bare `sog` is v2).

**Convert only** (`4`, or `--convert --format <f>`): no estimate, no rotation,
just `vground --convert` per file. Output is `<name>.<ext>` beside the input —
`<name>_v3.spz` when a version was asked for, `<name>_converted.<ext>` when
nothing else would tell it from the input. A convert-only batch also accepts
`_vground` files (to turn an upright ply into an spz, say), which an upright
batch skips. The plan warns before replacing an existing file; `--yes` never
replaces one. Names are kept to 100 characters, as for SuperSplat.

**SuperSplat's 100-character file-name limit:** for the SuperSplat target only,
the output name is trimmed from the front to fit 100 characters, so the tail
that tells runs apart (`…_20261130-170005_edited_supersplat_vground.sog`)
survives. The plan shows the final name and its length. Y-up and Z-up outputs
keep their full names.

**Put it in Send To**, so you can right-click any splat → Send to → vground:

```powershell
$s = (New-Object -ComObject WScript.Shell).CreateShortcut("$env:APPDATA\Microsoft\Windows\SendTo\vground (upright).lnk")
$s.TargetPath = "C:\path\to\vground\target\release\vground-drop.exe"
$s.Save()
```

**Scripted, no questions:** `--yes` (which needs `--target`) writes the `AUTO`
and `REUSE` rows and skips everything else, including a `FIXED` axis the tool
only guessed. `--dry-run` prints the plan only. Each file is written under a
temporary name and renamed when gsbox finishes, so an interrupted run never
leaves a half-written file under the real name.

```powershell
vground-drop "D:\Splats" --target supersplat --dry-run
vground-drop "D:\Splats" --target supersplat --yes
vground-drop "D:\Splats" --convert --format spz3 --yes
```

**No gsbox? It builds one.** The first time vground-drop runs on a machine
without gsbox, it builds gsbox from source and keeps it (§1.2). That takes a few
minutes, once, and the window shows each step (`--dry-run` never builds it).
`vground-drop --fetch` does only that, and also copies gsbox next to
`vground-drop.exe`: that folder then works on a machine with no network. If you already have a gsbox, set
`VGROUND_GSBOX` permanently (§1.2) or drop `gsbox.exe` next to `vground-drop.exe`. A
double-clicked program does not see a variable you set only in one PowerShell
window.

The rest of this guide is the command-line tool underneath.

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

`vground` decides the rotation; **gsbox applies it**. vground locates gsbox
before it even looks at your input. A `--dry-run` never builds it: without one
it still estimates a `.ply`, and stops at any other format.

**The easy way: do nothing.** gsbox publishes no ready-made binaries (its GitHub
releases have no downloads), so when vground cannot find one it builds one, once:

1. downloads the official Go 1.27.4 toolchain from go.dev (~80 MB);
2. downloads gsbox's source at a pinned commit (`3d6eee3`, which reports
   itself as v4.10.0);
3. checks both downloads against SHA-256 hashes written into vground, and
   stops if either differs;
4. builds gsbox (Go checks gsbox's own dependencies against its `go.sum`);
5. runs `--selftest` on the result, and keeps it only if that passes.

It needs `curl` and `tar`, which ship with Windows 10 (1803+) and 11. It
takes a few minutes and about 400 MB of temporary space, which is deleted
afterwards. The result stays in `%USERPROFILE%\.cache\v-tools\gsbox\3d6eee3cc96c\`,
with a `SOURCE.txt` saying where it came from (gsbox is GPL-3.0). To do it up
front rather than on your first file:

```powershell
vground --ensure-gsbox
```

**For a machine with no network**, run this where there is one, then copy the
whole folder:

```powershell
vground --fetch
```

It does the same and also puts a copy of that gsbox beside `vground.exe`, even
if this machine already has one elsewhere. A first run does not do that: it
keeps gsbox for this machine only. If the folder cannot be written to, vground
says so and leaves gsbox where it is.

To forbid it (CI, an offline machine), pass `--no-fetch` or set
`V_NO_FETCH=1` (all the v-tools) or `VGROUND_NO_FETCH=1` (this one): vground then fails with `gsbox not found` instead. A `--dry-run`
still estimates a `.ply`.

**If you already have a gsbox**, tell vground where it is — pick whichever
suits you:

```powershell
$env:VGROUND_GSBOX = "C:\path\to\gsbox\gsbox.exe"
```

To make that permanent, add the same line to your profile
(`notepad $PROFILE`). Alternatives, tried in this order:

1. `--gsbox "C:\path\to\gsbox.exe"` on the command line
2. the `VGROUND_GSBOX` environment variable
3. `gsbox.exe` sitting **next to** `vground.exe`
4. `gsbox` on your `PATH`
5. the copy vground built earlier, in `%USERPROFILE%\.cache\v-tools\gsbox\`, or
   where 0.4.0 kept it, in `%LOCALAPPDATA%\vground\gsbox\`
6. otherwise vground builds one, as above

The rotation facts in ADR-0001 were measured on gsbox v4.8.4; the built
v4.10.0 passes the same `--selftest`. v4.10.0 also writes SPX v4 and SOG v3,
which v4.8.4 cannot, and `--out-version` accepts those only when the gsbox in
use can write them.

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

Three conventions, all correct, and the wrong one looks exactly like the bug
you were trying to fix:

```powershell
vground scene.ply --up-axis -y      # SuperSplat, PlayCanvas, most 3DGS ply viewers
vground scene.ply                   # Y-up — glTF, three.js, dvlt (default)
vground scene.ply --up-axis z       # Z-up — CloudCompare, QGIS, ArcGIS, Blender
```

**SuperSplat wants `-y`.** It treats a ply (and splat, ksplat, spz, sog) as
Y-*down* data — the COLMAP convention every INRIA-style trainer inherits — and
rotates it 180° about Z on load. A `+y`-up file opens upside down there; a
Z-up file, which is what Spirula Studio writes, opens on its side. Pick the
axis for the program you are about to open *next*.

---

## 3. Reading the output

Everything starting with `[vground]` goes to **stderr** — progress and
diagnostics. Only `--emit-matrix` writes the *answer* to **stdout** (`--help`
also prints its usage text there). They are separated so you can capture the
answer without the chatter.

A healthy run on a drone survey:

```
[vground] input   splat.ply  (4,992,606 splats, sampled 416,051, 43% usable normals)
[vground] axis    ±[-0.019, -0.001, +1.000]  score 0.1456  runner-up 0.1221 (margin 16%)  horizontal 45%
[vground] cameras 1,680 poses (transforms.json) (--cameras): D:\...\quarry_splat\transforms.json
[vground] frame   no points3D beside the poses; 0% of camera centres inside the splat's extent — plausibly the splat's frame
[vground] held    camera-up mode [+0.468, -0.653, +0.595]: 11% of frames within 30°, 9% opposed (contrast 0.10); the mean of the ups |0.02| points 46.7° away
[vground] aerial  100% of camera centres sit outside the scene's height range along the axis: not a walkthrough. Camera orientation says nothing about gravity here; camera height does.
[vground] sign    as-estimated  confidence 0.03   (edge -0.35  area +0.51  horiz +0.18  colour +0.03  mass -0.28)
[vground] cameras centres at +0.093, scene at -131.228 along the axis — cameras above the scene, so sign is as-estimated (confirming the geometric vote)
[vground] rotate  up = [-0.019, -0.001, +1.000]   90.06° to y-up   ->  -rx -90.034944 -ry -1.076849 -rz -1.076192
[vground] note    gsbox re-encodes via its 8-bit splat model: ...
[vground] wrote   splat_upright_vground.ply  (gsbox p2p)
```

And on a handheld 360° walkthrough of a laundry room, straight from a Spirula
run, with nothing but the file named:

```
[vground] input   splat.ply  (2,963,224 splats, sampled 423,318, 38% usable normals)
[vground] axis    ±[+0.092, -0.705, +0.704]  score 0.1222  runner-up 0.1135 (margin 7%)  horizontal 23%
[vground] note    a near-orthogonal axis ±[+0.030, +0.732, +0.680] scores 0.1135 (93% of the winner): floor/ceiling and a wall family are competing, as in any box-shaped interior. From geometry alone the winner can be a wall.
[vground] warn    a competing axis scores nearly as well — verify before trusting this; a walkthrough's poses (--cameras) or a rough --up-hint settle it
[vground] cameras 1,453 poses (colmap) via Spirula D:\...\outputs\..._20260913-084953\config.json: D:\...\sparse\0\images.bin
[vground] frame   90% of 508,622 sparse points land within 0.0050 of a splat (random points: 11%); 99% of camera centres inside the splat's extent — the poses share the splat's frame
[vground] held    camera-up mode [-0.017, +0.771, +0.637]: 23% of frames within 30°, 5% opposed (contrast 0.61); the mean of the ups |0.38| points 50.5° away; the camera ids' mean ups differ by 3.8°
[vground] prior   cameras: refined within 30° -> up = [+0.027, +0.727, +0.686]  (4.6° from the prior; score 0.1135, 0.1127 at the prior, horizontal 18%; the unconstrained best 0.1222 lies 88.5° away — a different surface family, the interior ambiguity above)
[vground] sign    from camera orientation (contrast 0.61); the geometric cues alone would say as-estimated (confidence 0.41)   (edge +1.00  area -0.79  horiz -0.13  colour -0.18  mass +0.45)
[vground] cameras centres sit inside the scene (0% outside its height range): a walkthrough, so camera height says nothing about the sign
[vground] rotate  up = [+0.027, +0.727, +0.686]   136.62° to -y-up   ->  -rx 136.539423 -ry 3.917968 -rz -1.562060
[vground] note    gsbox re-encodes via its 8-bit splat model: ...
[vground] wrote   splat_upright_vground.ply  (gsbox p2p)
```

That second run is worth reading line by line, because it is the case that
used to come out wrong:

- **`axis ±[...]`** is the *unsigned* axis from geometry alone — the line the
  polarization sweep likes best. The sweep searches the `+Z` hemisphere, so it
  is normally reported in the `+Z` half of the input's frame, which means it
  can point at the ground while the run is perfectly correct. (Refinement isn't
  clamped back to that hemisphere, so a file that is already Y-up can report a
  tiny negative `z`. That is not a fault.) The `±` is there to remind you not
  to read a direction out of this line at all. Here it is a **wall**.
- **`note ... competing`** says why: in a box-shaped room, floor/ceiling and
  each wall family are equally clean sets of normals, and the one with the most
  splat area wins. Geometry alone cannot tell them apart. This note is the
  signal to make sure poses were found, or to give a `--up-hint`.
- **`cameras`** says where the poses came from — named with `--cameras`, or
  found beside the input, here through the Spirula run's `config.json`.
- **`frame`** is the check that those poses describe *this* splat. The
  reconstruction's own sparse points are the witness: in a shared frame most of
  them land on a splat, in a foreign frame they scatter like the random-points
  figure. Poses that fail this are ignored, loudly.
- **`held`** is how the camera was carried. The *mode* of the per-frame up
  vectors is the prior; the *mean* — what the trainer oriented the file by —
  is printed beside it. Here the mean sits 50° from the mode, because most
  frames were pointed into washing-machine drums. That is the whole reason the
  file opened tilted.
- **`prior`** is the refinement: the sweep re-run inside a 30° cone around the
  mode, where the local maximum is the floor. It moved 4.6°, and the line says
  how far the unconstrained best sits from it and whether that is a different
  family.
- **`aerial`** appears instead when the camera centres sit outside the scene's
  height range — a drone survey. Then orientation is ignored, and the old
  camera-height test decides the sign, exactly as in v0.1.
- **`sign`** names its source: `from camera orientation`, `from the hint`, or
  the five geometric cues. The cues are always printed as a cross-check; on
  the survey above they are the decision, on the walkthrough they are just
  an opinion (and one that would have been wrong at three of five cues).
- **`rotate up = [...]`** is the *resolved* direction after all of that and
  `--flip`. **This is the one that says which way is up.** The Euler angles on
  it are exactly what gets handed to gsbox, so you can reproduce the write by
  hand.

### The numbers actually worth checking

**`usable normals`** — the share of sampled splats flat enough for their minor
axis to mean "surface normal". Round or near-transparent Gaussians are skipped.
40–90% is normal. Below 15% you get a warning and the axis is weakly supported.

**`margin`** — how much better the winning axis is than the best *genuinely
different* one (at least 20° away). High margin means the scene decisively
picked an axis. Below 15% you get a warning. Indoors, expect it low — that is
the wall-versus-floor competition, and the `note` line will say so.

**`frame`** — if it says `NOT this splat's frame`, nothing camera-derived was
used, whatever else the log says.

**`contrast`** on the `held` line — how one-sided the camera-up cluster is.
Near 1 for a camera carried one way up throughout; the prior is refused below
0.3, which is what a rig with one lens mounted upside down looks like.

**`confidence`** on the sign line — for the five geometric cues, the combined
strength of their votes; below 0.35 you get a warning. **When the cues are the
only source, the sign is the risk.** See §6 if the result comes out upside
down.

Passing `--cameras` is not the same as the cameras having answered: the poses
may fail the frame check, the orientation cluster may be too weak, the
refinement may run into the edge of its cone. Read the lines, or read
`sign.source` and `cameras.frame_ok` in the `--emit-matrix` output.

---

## 4. Copy-paste recipes

### A Spirula / Insta360 walkthrough, straight to SuperSplat

The poses are found through the run's `config.json`, the axis and sign come
from how the camera was held, and `-y` is the frame SuperSplat expects:

```powershell
vground "D:\...\VID_20260912_235315_00_012_dataset\outputs\...\step-000050000.ckpt\splat.ply" --dry-run --up-axis -y
vground "D:\...\VID_20260912_235315_00_012_dataset\outputs\...\step-000050000.ckpt\splat.ply" --up-axis -y
```

Look for `prior   cameras:` in the log. If the log says `cameras none found`,
the run directory has moved away from its dataset; name the poses yourself.

### Use the camera poses when you have them

This is the single biggest quality improvement available. vground looks for
them beside the input — `transforms.json`, a COLMAP `sparse/0`, or a Spirula
`config.json`, up to four folders up — so usually there is nothing to pass.
When they live elsewhere:

```powershell
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\transforms.json"
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\sparse"        # COLMAP dir
vground "D:\Splats\quarry.ply" --cameras "D:\Splats\sparse\0\images.bin"
vground "D:\Splats\quarry.ply" --cameras "D:\Captures\site_dataset"  # a whole dataset dir
vground "D:\Splats\quarry.ply" --no-cameras                          # geometry only
```

Accepted: nerfstudio `transforms.json`, COLMAP `images.bin` or `images.txt`, or
a directory containing them (it looks for `images.bin`, `images.txt`,
`0/images.bin`, `0/images.txt`, then the same under `sparse/`). A COLMAP
`points3D.bin`/`.txt` beside the images is read too — it is what proves the
poses and the splat share a frame.

### You already know which way is up: just swap axes

No estimate, no cameras, no checks — just the rotation from the axis you
name to the one you want:

```powershell
vground scene.ply --assume-up z  --up-axis -y   # Spirula (Z-up) → SuperSplat
vground scene.ply --assume-up -y --up-axis z    # INRIA/COLMAP (Y-down) → Blender
vground scene.ply --assume-up y  --up-axis -y   # three.js export → SuperSplat (180°)
```

It's the manual rotation you'd otherwise do in the viewer, done once in the
file. It does not level a scene that was a few degrees off to start with;
the auto estimate does that. `--assume-up` also takes a vector, which is
how `vground-drop` reuses one model's floor on another model in the same
frame: pass the `up` from that model's `--emit-matrix`.

### No poses at all: give it a hint

A splat that arrived on its own from an indoor capture will often print the
`competing` note and may pick a wall. Open it once in any viewer, decide
roughly which way is up *in the file's own axes*, and say so:

```powershell
vground "D:\Splats\room.ply" --up-hint z --up-axis -y                # "it's roughly Z-up"
vground "D:\Splats\room.ply" --up-hint -y --up-axis -y               # "roughly -Y-up"
vground "D:\Splats\room.ply" --up-hint 0.03,0.73,0.68 --up-axis -y   # a vector, e.g. from a previous run
```

The hint needs to be within 30° of the truth. vground refines it against the
floor and wall normals and reports how far it moved; if it reports running
into the edge of the cone, the hint was pointing at nothing horizontal.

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
  "up": [0.027, 0.727, 0.686],          // resolved up, in the input's frame
  "up_axis": "-y", "angle_deg": 136.62,
  "rotation": [[...],[...],[...]],      // 3x3, row-major
  "euler_deg": { "rx": 136.54, "ry": 3.92, "rz": -1.56, "order": "R = Rz*Ry*Rx" },
  "score": 0.1222, "runner_up": 0.1135, "margin": 0.07, "horiz_frac": 0.23,
  "candidates": [[0.092,-0.705,0.704,0.1222], [0.030,0.732,0.680,0.1135], ...],  // distinct sweep maxima, best first
  "manhattan": true,                    // runner-up near-orthogonal and within 30%: floor vs wall
  "prior": { "source": "cameras", "dir": [...], "refined_deg": 4.56, "contrast": 0.61 },   // or null
  "cameras": { "path": "...", "poses": 1453, "frame_ok": true, "near": 0.90, "baseline": 0.11,
               "inside": 0.99, "outside": 0.0, "aerial": false, "mode": { "dir": [...], "contrast": 0.61, "mean_len": 0.38 } },  // or null
  "sign": { "source": "cameras", "method": "orientation", "vote": 0.61, "confidence": 0.61, "edge": 1.0, ... }
}
```

`up` already has the sign resolved, so it is safe to use directly. Fields that
need care:

- **`sign.source`** is `"cues"`, `"cameras"` or `"hint"`, and **`sign.method`**
  says which camera test decided — `"orientation"` (a walkthrough) or
  `"centres"` (a survey). `vote` changes units with them: the weighted
  geometric vote (roughly −1…+1) for cues, the camera-up cluster contrast for
  orientation, the camera/scene separation as a fraction of scene extent for
  centres, and `1` for a hint. Only its sign is comparable across them.
- **`sign.confidence`** is `1.0` for centres and hints — asserted, not
  measured — and the cluster contrast for orientation. It saturates for cue
  votes too (anything at or past |0.4| prints 1.00), so treat it as a traffic
  light, not a probability.
- **`cameras.frame_ok`** false means the poses were found and *not used*.
  `prior` is `null` in that case, and `sign.source` is `"cues"`.
- **`manhattan`** true means geometry alone could have picked a wall. With a
  `prior` present that is resolved; without one, look at the model.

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
| `--up-axis <axis>` | `y` | `-y` for SuperSplat and most 3DGS ply viewers; `y` for glTF/three.js/dvlt; `z` for CloudCompare/QGIS/Blender. `x`, `-x`, `-z` also accepted. |
| `--cameras <path>` | found beside the input | **Poses.** On a walkthrough they give the axis its prior and the sign; on a survey, the sign. Pass a `transforms.json`, COLMAP `images.*`, a sparse dir or a dataset dir when they are not beside the splat. |
| `--up-hint <v>` | — | **A rough up, in the file's axes** (`z`, `-y`, or `x,y,z`), refined within 30°. For an interior with no poses. Beats the camera prior. |
| `--dry-run` | off | Estimate and report; write nothing. Use before every real run. |
| `-o`, `--output <file>` | beside the input | Where to write. |
| `--to <ext>` | same as input | Convert while uprighting. `ksplat` is not a valid target. |
| `--flip` | off | Invert the chosen direction. The fix when output is upside down. |
| `--convert` | off | Change the format only: no estimate, no rotation. Writes `<stem>.<ext>` (`<stem>_converted.<ext>` if the format is unchanged) and refuses to replace an existing file unless `-o` names it. Accepts a `_vground` file. Conflicts with `--assume-up`, `--up-hint`, `--flip`, `--cameras`. |
| `--out-version <n>` | gsbox's newest | Container version: spz `2`, `3` or `4`; spx `1`–`3` (`4` with gsbox v4.10+); sog `2` (`3` with gsbox v4.10+). Anything else is refused — gsbox itself silently writes the newest when given a version it does not know. |
| `--no-fetch` | off | If gsbox cannot be found, fail instead of building it (§1.2). Same as `V_NO_FETCH=1` or `VGROUND_NO_FETCH=1`. |
| `--ensure-gsbox` | — | Find gsbox, building it if missing; print where it is and its version; exit. |
| `--fetch` | off | The same, and copy that gsbox beside the program, so that the folder can be copied to a machine with no network (§1.2). |
| `--quality <1-9>` | 5 | gsbox compression quality for spz, sog and spx. |
| `--sh <0-3>` | all | Highest SH degree to keep. |
| `--assume-up <v>` | — | **Skip the estimate.** "This file's up *is* `z`" (or `-y`, or `x,y,z`). With an axis it's an exact 90°/180° remap: `--assume-up z --up-axis -y` takes a Spirula Z-up splat to SuperSplat. Reads no splats, no cameras. Conflicts with `--up-hint` and `--cameras`. |

### Occasionally useful

| flag | default | when to change |
|---|---|---|
| `--emit-matrix` | off | Scripting, auditing, or applying the rotation with your own tooling. |
| `--no-cameras` | off | Do not look for poses beside the input. For a deliberately geometry-only run. |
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
  `--cameras` verdict and an `--up-hint`. If you pass both and they disagree,
  `--flip` wins — it is a manual override, so use it only when you have looked
  at the result.
- **`--up-hint` beats the camera prior.** Both are still reported. Give a hint
  when the poses are wrong or missing, not as a matter of routine.
- **Camera orientation assumes a convention per format.** COLMAP `images.*`
  is read as OpenCV (camera +y is the image bottom), `transforms.json` as
  OpenGL (camera +y is the image top). A `transforms.json` written in OpenCV
  convention comes out upside down; the cue vote on the `sign` line will
  disagree with it, and `--flip` fixes it.
- **`--dry-run` is not free.** It builds no gsbox, and a non-ply input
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
| `gsbox not found (tried: ...)` | vground delegates all writing to gsbox, and the automatic build (§1.2) is off or failed. The message says which. Do §1.2, or pass `--gsbox`. Note gsbox is located *before* anything else, so this appears even with no input file. |
| `--gsbox <path>: cannot run this binary` | The path you gave is wrong. vground refuses to quietly fall back to another gsbox when you named one explicitly. |
| ``unknown option `--to=ply` (try --help)`` | Use a space: `--to ply`. The `=` form isn't supported. |
| ``--output needs a value, but got the flag `--dry-run` `` | You left a value off. vground refuses to treat the next flag as your filename. |
| `the ply payload ends before its header's vertex count` | The file is truncated — probably an interrupted write or copy. The estimate still runs on what was readable; treat the result as provisional and re-copy the file. |
| **It opens on its side or upside down in SuperSplat** | Wrong target axis, not a wrong estimate. SuperSplat reads ply as Y-down: re-run with `--up-axis -y`. A Z-up file (Spirula's native output) lands on its side there; a `+y` file lands on its head. |
| **The result is tilted, or a wall has become the floor** | An interior with no usable poses: geometry alone picked a wall family, and the log said so (`competing`). Make sure `cameras` found the poses and `frame` accepted them, or give `--up-hint`. |
| **The result is upside down** | The sign vote lost. First try `--cameras` with the capture's poses — that settles it properly. If you have no poses, `--flip`. |
| `cameras none found beside the input` | Nothing to discover. Pass `--cameras` with the poses, or `--up-hint` if they are gone. Harmless outdoors on a decisive scene. |
| `these poses do not describe this splat` | The frame check failed: the sparse points do not land on the splat (or, without points, the centres are nowhere near it). Usually a re-run reconstruction or a trainer that normalised its world without writing the model back. The poses are ignored; find the ones that match, or use `--up-hint`. |
| `the camera-up vectors do not agree on a direction` | The orientation cluster has no majority — the classic cause is a two-lens rig with one lens mounted upside down. No prior is taken. `--up-hint` if you know the answer. |
| `refining the ... prior ran into the edge of its 30° cone` | There is no horizontal-surface family near the prior: the camera was carried more than ~30° off level, or the hint was wrong. vground fell back to geometry alone. Give a better hint. |
| `sign is a close call` warning | The five geometric cues disagreed and nothing better was available. The answer may still be right, but check it. Aerial nadir surveys are the known weak case. |
| The result flips when you change `--sample` | Measured, and expected when the sign is marginal. It means the sign is genuinely unresolved. Use `--cameras`; do not hunt for the sample size that "looks right". |
| `a competing axis scores nearly as well` | Low margin. Indoors this is the floor-versus-wall competition and the note above it says so — poses or a hint resolve it. Outdoors it means little vertical structure or mostly-round Gaussians; verify against a second capture of the same site if you can. |
| `only N% of sampled splats are flat enough` | Under-trained or very noisy splats. The axis estimate is weakly supported; treat the result as a suggestion. |
| `no per-splat rotation/scale fields` | You pointed it at a plain point cloud or a mesh. v1 estimates from splat normals only; mesh support is deferred. |
| `is already a vground output; refusing to rotate it twice` | Working as designed: any file whose name ends in `_vground` (`_upright_vground`, `_supersplat_vground`, …) is refused. Rotate the original, not the result. To retarget a finished output on purpose, rename it first. |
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
| reading the poses, the frame check and the orientation prior | +0.1–0.4 s (1,680 poses; 1,453 poses with 508k sparse points) |
| gsbox write | ~47 s |
| **full run** | **48.5 s** |

On the 2.96M-splat, 735 MB Insta360 scan the whole dry-run is ~1.1 s warm and
the write 28 s. Roughly 98% of a real run is gsbox rewriting the file, which
is why `--dry-run` is cheap enough to use every time.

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
- It does **not** guarantee the sign — not even with `--cameras`. On a survey
  the poses settle it through camera height; on a walkthrough through camera
  orientation, which rests on a per-format convention (§5). When neither
  applies, the five geometric cues decide, weakly. Read §3, and check
  `sign.source`.
- It does **not** resolve a box-shaped interior from geometry alone. Floor and
  walls are equally good answers to the polarization objective; poses or a
  `--up-hint` are what pick the floor. The `competing` note is the tell.
