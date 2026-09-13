//! Optional camera sidecar — an orientation prior for the axis, and the sign.
//!
//! v0.1 read camera **centres** only. "Are the cameras above the scene?" is
//! convention-free and settles the sign of an aerial survey outright, but it
//! says nothing about a handheld walkthrough, where the cameras sit *inside*
//! the scene. The Insta360 validation (ADR-0001, 2026-09-13) showed a second,
//! worse problem there: in a box-shaped interior the up **axis** itself is
//! ambiguous. Floor/ceiling and the two wall families are three equally
//! polarised sets of normals, and the sweep picked a wall — 90° wrong — on a
//! laundry-room capture.
//!
//! So v0.2 also reads camera **orientations**. The *mode* of the per-frame
//! camera-up vectors — the way the camera was held most often — is a signed
//! prior for the axis. The mode, not the mean: the trainer that produced those
//! splats orients its world by the mean camera-up, and on a capture that spent
//! most of its frames pointing into washing-machine drums the mean landed 45°
//! from gravity while the mode stayed within 2.4° of it.
//!
//! Orientation is convention-bound, so each reader states its convention
//! rather than guessing:
//!
//! * COLMAP `images.bin` / `images.txt`: OpenCV. The camera's +y is the
//!   image's *bottom*, so camera-up in world coordinates is −(row 1 of R),
//!   R being the stored world→camera rotation.
//! * `transforms.json` (nerfstudio, instant-ngp, Blender): OpenGL. The
//!   camera's +y is the image's *top*, so camera-up is column 1 of the c2w
//!   matrix. A transforms.json written in OpenCV convention (some exporters
//!   do) reads inverted; `--flip` is the recovery, and the cue vote printed
//!   beside the answer is the tell.
//!
//! Centres still matter twice: for the **frame check** (do these poses even
//! describe this splat?) and for the **aerial** case, where orientation is
//! meaningless and camera height is decisive.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::estimate::{dot, norm};

pub struct Cameras {
    pub centres: Vec<[f64; 3]>,
    /// Unit camera-up per pose, in world coordinates (see the module doc for
    /// the convention each format implies).
    pub ups: Vec<[f64; 3]>,
    /// COLMAP `camera_id` per pose (0 for transforms.json). A multi-lens rig —
    /// the Insta360's cam0/cam1 — shows up as two ids.
    pub rig: Vec<u32>,
    /// COLMAP `points3D`, when found beside the poses: the reconstruction's
    /// own point cloud, in the same frame as the poses. It is what the splat
    /// was initialised from, which makes it the ideal witness for whether the
    /// poses and the splat share a frame.
    pub points: Vec<[f64; 3]>,
    pub source: &'static str,
    pub path: PathBuf,
}

/// Where a COLMAP model's `images.*` can sit relative to a directory the user
/// names: the model itself, a `0` submodel, or a whole dataset.
const COLMAP_NAMES: [&[&str]; 8] = [
    &["images.bin"],
    &["images.txt"],
    &["0", "images.bin"],
    &["0", "images.txt"],
    &["sparse", "0", "images.bin"],
    &["sparse", "0", "images.txt"],
    &["sparse", "images.bin"],
    &["sparse", "images.txt"],
];

fn join_all(base: &Path, parts: &[&str]) -> PathBuf {
    parts.iter().fold(base.to_path_buf(), |p, s| p.join(s))
}

pub fn load(path: &Path) -> Result<Cameras, String> {
    let p = if path.is_dir() {
        COLMAP_NAMES
            .iter()
            .map(|n| join_all(path, n))
            .find(|c| c.is_file())
            .or_else(|| Some(path.join("transforms.json")).filter(|c| c.is_file()))
            .ok_or_else(|| {
                format!("{}: no images.bin/images.txt/transforms.json inside", path.display())
            })?
    } else {
        path.to_path_buf()
    };

    let name = p.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (centres, ups, rig, source) = if name.ends_with(".json") {
        let (c, u) = from_transforms_json(&p)?;
        let n = c.len();
        (c, u, vec![0u32; n], "transforms.json")
    } else if name.ends_with(".bin") {
        let (c, u, r) = from_colmap_bin(&p)?;
        (c, u, r, "colmap")
    } else if name.ends_with(".txt") {
        let (c, u, r) = from_colmap_txt(&p)?;
        (c, u, r, "colmap")
    } else {
        return Err(format!(
            "{}: expected transforms.json, COLMAP images.bin/images.txt, or a sparse dir",
            p.display()
        ));
    };
    if centres.is_empty() {
        return Err(format!("{}: no camera poses found", p.display()));
    }

    // points3D lives beside images.* in every COLMAP model. Optional: its
    // absence only costs the frame check its strongest witness.
    let mut points = Vec::new();
    if source == "colmap" {
        if let Some(dir) = p.parent() {
            let bin = dir.join("points3D.bin");
            let txt = dir.join("points3D.txt");
            if bin.is_file() {
                points = points3d_bin(&bin)?;
            } else if txt.is_file() {
                points = points3d_txt(&txt)?;
            }
        }
    }
    Ok(Cameras { centres, ups, rig, points, source, path: p })
}

/// Look for poses beside a splat, without being told where.
///
/// Walks up to four directory levels from the input. At each level it tries,
/// in order: a Spirula run's `config.json` (whose `"data"` names the dataset
/// that holds `sparse/0`), a `transforms.json`, and a COLMAP `sparse` or
/// `colmap/sparse` tree. First hit wins. Returns the path to hand to `load`
/// and a note on how it was found, for the log.
pub fn discover(input: &Path) -> Option<(PathBuf, String)> {
    let parent = match input.parent() {
        Some(q) if !q.as_os_str().is_empty() => q.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let start = std::fs::canonicalize(&parent).unwrap_or(parent);
    let mut level = Some(start);
    for _ in 0..4 {
        let dir = level.clone()?;
        let cfg = dir.join("config.json");
        if cfg.is_file() {
            if let Some(data) = spirula_data_dir(&cfg) {
                if let Some(p) = find_colmap(&data.join("sparse")) {
                    return Some((p, format!("via Spirula {}", tidy(&cfg))));
                }
            }
        }
        let tj = dir.join("transforms.json");
        if tj.is_file() {
            return Some((tj, "beside the input".into()));
        }
        for sparse in [dir.join("sparse"), dir.join("colmap").join("sparse")] {
            if let Some(p) = find_colmap(&sparse) {
                return Some((p, "beside the input".into()));
            }
        }
        level = dir.parent().map(Path::to_path_buf);
    }
    None
}

fn find_colmap(sparse: &Path) -> Option<PathBuf> {
    if !sparse.is_dir() {
        return None;
    }
    let names: [&[&str]; 4] =
        [&["0", "images.bin"], &["0", "images.txt"], &["images.bin"], &["images.txt"]];
    names.iter().map(|n| join_all(sparse, n)).find(|c| c.is_file())
}

/// The `"data"` string of a Spirula run's `config.json` — the dataset directory.
///
/// A targeted scan rather than a JSON parser, like `from_transforms_json`:
/// find the key, expect a string, decode its escapes. Anything else returns
/// None and discovery moves on.
fn spirula_data_dir(cfg: &Path) -> Option<PathBuf> {
    let s = std::fs::read_to_string(cfg).ok()?;
    let key = "\"data\"";
    let at = s.find(key)? + key.len();
    let rest = s[at..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                _ => return None, // control or unicode escapes: not a path we trust
            },
            c => out.push(c),
        }
    }
    let p = PathBuf::from(out);
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

/// Strip the verbatim prefix that `canonicalize` prepends on Windows, for the log.
pub fn tidy(p: &Path) -> String {
    let s = p.to_string_lossy();
    match s.strip_prefix("\\\\?\\") {
        Some(t) => t.to_string(),
        None => s.into_owned(),
    }
}

/// nerfstudio-style `transforms.json`.
///
/// Rather than a general JSON parser, this scans for each `"transform_matrix"`
/// key and reads the 16 numbers that follow — the value is always a 4×4. The
/// bottom row is then checked against [0,0,0,1]; a mis-parse cannot survive
/// that, which is what makes the targeted scan safe rather than merely short.
///
/// Returns (centre, camera-up) per matrix. OpenGL convention: column 1 is up.
fn from_transforms_json(path: &Path) -> Result<(Vec<[f64; 3]>, Vec<[f64; 3]>), String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key = "\"transform_matrix\"";
    let mut centres = Vec::new();
    let mut ups = Vec::new();
    let bytes = s.as_bytes();
    let mut at = 0usize;
    while let Some(rel) = s[at..].find(key) {
        let mut i = at + rel + key.len();
        let mut m = [0.0f64; 16];
        for slot in m.iter_mut() {
            // Skip separators; a letter here means the value was not numeric.
            while i < bytes.len()
                && !(bytes[i].is_ascii_digit() || bytes[i] == b'-' || bytes[i] == b'+')
            {
                if !matches!(bytes[i], b'[' | b']' | b',' | b':' | b' ' | b'\t' | b'\r' | b'\n') {
                    return Err(format!(
                        "{}: unexpected `{}` inside transform_matrix",
                        path.display(),
                        bytes[i] as char
                    ));
                }
                i += 1;
            }
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'-' | b'+' | b'.' | b'e' | b'E'))
            {
                i += 1;
            }
            if start == i {
                return Err(format!("{}: truncated transform_matrix", path.display()));
            }
            *slot = s[start..i]
                .parse()
                .map_err(|_| format!("{}: bad number `{}`", path.display(), &s[start..i]))?;
        }
        let bottom_ok = m[12].abs() < 1e-6
            && m[13].abs() < 1e-6
            && m[14].abs() < 1e-6
            && (m[15] - 1.0).abs() < 1e-6;
        if !bottom_ok {
            return Err(format!(
                "{}: transform_matrix bottom row is [{:.3}, {:.3}, {:.3}, {:.3}], not [0,0,0,1] \
                 — the matrix is not being read as row-major 4x4",
                path.display(),
                m[12], m[13], m[14], m[15]
            ));
        }
        centres.push([m[3], m[7], m[11]]); // translation column = camera centre
        ups.push(norm([m[1], m[5], m[9]])); // column 1 = the camera's +y = up (OpenGL)
        at = i;
    }
    Ok((centres, ups))
}

/// COLMAP `images.txt`: two lines per image, the first being
/// `ID QW QX QY QZ TX TY TZ CAMERA_ID NAME`.
fn from_colmap_txt(path: &Path) -> Result<(Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<u32>), String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut centres = Vec::new();
    let mut ups = Vec::new();
    let mut rig = Vec::new();
    let mut expect_pose = true;
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if expect_pose {
            let f: Vec<&str> = t.split_whitespace().collect();
            if f.len() >= 8 {
                let mut v = [0.0f64; 7];
                for (k, slot) in v.iter_mut().enumerate() {
                    *slot = f[k + 1].parse().map_err(|_| {
                        format!("{}: bad pose field `{}`", path.display(), f[k + 1])
                    })?;
                }
                let (c, u) = pose([v[0], v[1], v[2], v[3]], [v[4], v[5], v[6]]);
                centres.push(c);
                ups.push(u);
                rig.push(f.get(8).and_then(|x| x.parse().ok()).unwrap_or(0));
            }
        }
        expect_pose = !expect_pose; // the other line is the 2-D observations
    }
    Ok((centres, ups, rig))
}

/// COLMAP `images.bin`.
fn from_colmap_bin(path: &Path) -> Result<(Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<u32>), String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = || format!("{}: truncated images.bin", path.display());
    let rd_u64 = |b: &[u8], i: usize| -> Result<u64, String> {
        b.get(i..i + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };
    let rd_u32 = |b: &[u8], i: usize| -> Result<u32, String> {
        b.get(i..i + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };
    let rd_f64 = |b: &[u8], i: usize| -> Result<f64, String> {
        b.get(i..i + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };

    let n = rd_u64(&b, 0)? as usize;
    if n > 10_000_000 {
        return Err(format!("{}: implausible image count {n}", path.display()));
    }
    let mut i = 8usize;
    let mut centres = Vec::with_capacity(n);
    let mut ups = Vec::with_capacity(n);
    let mut rig = Vec::with_capacity(n);
    for _ in 0..n {
        i += 4; // image_id
        let mut v = [0.0f64; 7];
        for slot in v.iter_mut() {
            *slot = rd_f64(&b, i)?;
            i += 8;
        }
        let cam = rd_u32(&b, i)?;
        i += 4; // camera_id
        while *b.get(i).ok_or_else(bad)? != 0 {
            i += 1; // NUL-terminated name
        }
        i += 1;
        // Checked: the observation count comes from the file, so a corrupt
        // value must surface as "truncated", not overflow the cursor.
        let np = rd_u64(&b, i)? as usize;
        i = np
            .checked_mul(24)
            .and_then(|n| n.checked_add(8))
            .and_then(|n| i.checked_add(n))
            .ok_or_else(bad)?;
        let (c, u) = pose([v[0], v[1], v[2], v[3]], [v[4], v[5], v[6]]);
        centres.push(c);
        ups.push(u);
        rig.push(cam);
    }
    Ok((centres, ups, rig))
}

/// COLMAP stores world-to-camera, so the centre is `-Rᵀ t`, and the camera's
/// axes in world coordinates are the *rows* of R. OpenCV puts +y at the
/// bottom of the image, so camera-up is −(row 1).
fn pose(q: [f64; 4], t: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt().max(1e-12);
    let (w, x, y, z) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    // Rows of R, which are the columns of Rᵀ.
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let mut c = [0.0; 3];
    for j in 0..3 {
        c[j] = -(r[0][j] * t[0] + r[1][j] * t[1] + r[2][j] * t[2]);
    }
    (c, norm([-r[1][0], -r[1][1], -r[1][2]]))
}

/// COLMAP `points3D.bin`: xyz only.
fn points3d_bin(path: &Path) -> Result<Vec<[f64; 3]>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = || format!("{}: truncated points3D.bin", path.display());
    let rd_u64 = |i: usize| -> Result<u64, String> {
        b.get(i..i + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };
    let rd_f64 = |i: usize| -> Result<f64, String> {
        b.get(i..i + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };
    let n = rd_u64(0)? as usize;
    if n > 200_000_000 {
        return Err(format!("{}: implausible point count {n}", path.display()));
    }
    let mut i = 8usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        i += 8; // point id
        let p = [rd_f64(i)?, rd_f64(i + 8)?, rd_f64(i + 16)?];
        i += 24 + 3 + 8; // xyz, rgb, error
        let tl = rd_u64(i)? as usize;
        i = tl
            .checked_mul(8)
            .and_then(|n| n.checked_add(8))
            .and_then(|n| i.checked_add(n))
            .ok_or_else(bad)?;
        if p.iter().all(|v| v.is_finite()) {
            out.push(p);
        }
    }
    Ok(out)
}

/// COLMAP `points3D.txt`: `ID X Y Z R G B ERROR TRACK...` per line.
fn points3d_txt(path: &Path) -> Result<Vec<[f64; 3]>, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = t.split_whitespace().collect();
        if f.len() >= 4 {
            let p: Option<Vec<f64>> = f[1..4].iter().map(|x| x.parse().ok()).collect();
            if let Some(p) = p {
                out.push([p[0], p[1], p[2]]);
            }
        }
    }
    Ok(out)
}

// ─── orientation prior ───────────────────────────────────────────────────────

pub struct UpMode {
    /// The direction the camera's up pointed most often (unit, signed).
    pub dir: [f64; 3],
    /// Poses within 30° of `dir`, and within 30° of `−dir`.
    pub with: usize,
    pub against: usize,
    /// `(with − against) / (with + against)`: how one-sided the cluster is.
    /// Near 1 for a camera held one way up; near 0 for a rig whose second lens
    /// is mounted upside down, which is the failure this exists to catch.
    pub contrast: f64,
    /// The plain mean of the ups, and its length. This is what a nerfstudio-
    /// style trainer orients the world by; printed so a scene whose file
    /// frame came from a skewed mean is visible as such.
    pub mean: [f64; 3],
    pub mean_len: f64,
}

/// Spherical mode of the camera-up vectors: the best-populated 15° cap on a
/// 4096-direction Fibonacci sphere, then three mean-shift steps.
pub fn up_mode(ups: &[[f64; 3]]) -> UpMode {
    let mut sum = [0.0; 3];
    for u in ups {
        for k in 0..3 {
            sum[k] += u[k];
        }
    }
    let n = ups.len().max(1) as f64;
    let mean = [sum[0] / n, sum[1] / n, sum[2] / n];
    let mean_len = dot(mean, mean).sqrt();

    let cos15 = (15f64).to_radians().cos();
    let grid = crate::estimate::fib_cap([0.0, 0.0, 1.0], std::f64::consts::PI, 4096);
    let mut best = grid[0];
    let mut best_n = 0usize;
    for g in &grid {
        let c = ups.iter().filter(|u| dot(**u, *g) > cos15).count();
        if c > best_n {
            best_n = c;
            best = *g;
        }
    }
    let mut dir = best;
    for _ in 0..3 {
        let mut acc = [0.0; 3];
        for u in ups.iter().filter(|u| dot(**u, dir) > cos15) {
            for k in 0..3 {
                acc[k] += u[k];
            }
        }
        if dot(acc, acc) > 0.0 {
            dir = norm(acc);
        }
    }
    let cos30 = (30f64).to_radians().cos();
    let with = ups.iter().filter(|u| dot(**u, dir) > cos30).count();
    let against = ups.iter().filter(|u| dot(**u, dir) < -cos30).count();
    let contrast = (with as f64 - against as f64) / (with + against).max(1) as f64;
    UpMode { dir, with, against, contrast, mean, mean_len }
}

/// For a multi-camera rig: the largest angle between any two lenses' mean
/// up vectors. None for a single camera id.
pub fn rig_disagreement(ups: &[[f64; 3]], rig: &[u32]) -> Option<f64> {
    let mut ids: Vec<u32> = rig.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return None;
    }
    let means: Vec<[f64; 3]> = ids
        .iter()
        .map(|id| {
            let mut acc = [0.0; 3];
            for (u, r) in ups.iter().zip(rig) {
                if r == id {
                    for k in 0..3 {
                        acc[k] += u[k];
                    }
                }
            }
            norm(acc)
        })
        .collect();
    let mut worst: f64 = 0.0;
    for a in 0..means.len() {
        for b in a + 1..means.len() {
            worst = worst.max(dot(means[a], means[b]).clamp(-1.0, 1.0).acos().to_degrees());
        }
    }
    Some(worst)
}

// ─── frame check ─────────────────────────────────────────────────────────────

pub struct FrameCheck {
    /// Fraction of COLMAP points3D with a splat within `radius`.
    pub near: f64,
    /// The same test on uniformly random points inside the splat's robust box —
    /// what "near" means when the points carry no information.
    pub baseline: f64,
    /// Fraction of camera centres inside the splat's robust (p1–p99) box.
    pub inside: f64,
    pub radius: f64,
    pub has_points: bool,
    pub ok: bool,
}

/// Do these poses live in this splat's frame?
///
/// A trainer that normalises its world (nerfstudio-style orient/centre/scale)
/// and *does not* write the transformed model back leaves `sparse/0` in a
/// different frame from the splat, and every camera-derived answer would then
/// be silently wrong. The reconstruction's own points3D are the witness: the
/// splat was initialised from them, so in a shared frame most of them still
/// sit on a splat, and in a foreign frame they scatter like random points.
pub fn frame_check(cams: &Cameras, pos: &[[f64; 3]]) -> FrameCheck {
    let (lo, hi) = robust_box(pos);
    let d = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let extent = dot(d, d).sqrt().max(1e-9);
    let radius = extent / 400.0;
    let frac_inside = |margin: f64| -> f64 {
        cams.centres
            .iter()
            .filter(|c| {
                (0..3).all(|k| c[k] >= lo[k] - margin * d[k] && c[k] <= hi[k] + margin * d[k])
            })
            .count() as f64
            / cams.centres.len().max(1) as f64
    };
    // Strict box: informational. Aerial cameras legitimately sit outside it.
    let inside = frac_inside(0.0);

    if cams.points.is_empty() {
        // No witness points. A foreign frame usually differs by orders of
        // magnitude (metres against a unit-normalised world, or a translation
        // of thousands of units), so a box five extents wide on every side
        // still catches it while a drone flying high over its site passes.
        return FrameCheck {
            near: 0.0,
            baseline: 0.0,
            inside,
            radius,
            has_points: false,
            ok: frac_inside(5.0) >= 0.8,
        };
    }

    let cell = |p: &[f64; 3]| -> (i32, i32, i32) {
        (
            (p[0] / radius).floor() as i32,
            (p[1] / radius).floor() as i32,
            (p[2] / radius).floor() as i32,
        )
    };
    let occupied: HashSet<(i32, i32, i32)> = pos.iter().map(cell).collect();
    let hit = |p: &[f64; 3]| -> bool {
        let (x, y, z) = cell(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if occupied.contains(&(x + dx, y + dy, z + dz)) {
                        return true;
                    }
                }
            }
        }
        false
    };

    let stride = (cams.points.len() / 50_000).max(1);
    let tested: Vec<&[f64; 3]> = cams.points.iter().step_by(stride).collect();
    let near = tested.iter().filter(|p| hit(p)).count() as f64 / tested.len().max(1) as f64;

    // Deterministic LCG, so the baseline is the same on every run.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut unif = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut hits = 0usize;
    const NR: usize = 20_000;
    for _ in 0..NR {
        let p = [
            lo[0] + (hi[0] - lo[0]) * unif(),
            lo[1] + (hi[1] - lo[1]) * unif(),
            lo[2] + (hi[2] - lo[2]) * unif(),
        ];
        if hit(&p) {
            hits += 1;
        }
    }
    let baseline = hits as f64 / NR as f64;
    let ok = near >= 0.4 && near >= 1.5 * baseline;
    FrameCheck { near, baseline, inside, radius, has_points: true, ok }
}

/// Per-axis 1st and 99th percentiles of a point set.
fn robust_box(pos: &[[f64; 3]]) -> ([f64; 3], [f64; 3]) {
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for k in 0..3 {
        let mut v: Vec<f64> = pos.iter().map(|p| p[k]).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        lo[k] = v[v.len() / 100];
        hi[k] = v[v.len() * 99 / 100];
    }
    (lo, hi)
}

/// Fraction of camera centres that sit outside the scene's height range
/// (below its 2nd or above its 98th percentile) along `axis`. Near 1 for an
/// aerial survey, near 0 for anything captured from inside the scene.
pub fn outside_fraction(cams: &[[f64; 3]], pos: &[[f64; 3]], axis: [f64; 3]) -> f64 {
    let mut h: Vec<f64> = pos.iter().map(|p| dot(*p, axis)).collect();
    h.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let (lo, hi) = (h[h.len() * 2 / 100], h[h.len() * 98 / 100]);
    cams.iter()
        .filter(|c| {
            let v = dot(**c, axis);
            v < lo || v > hi
        })
        .count() as f64
        / cams.len().max(1) as f64
}

pub struct Verdict {
    /// Positive means `+u` is up. Magnitude is the camera/scene separation as a
    /// fraction of scene extent.
    pub sep: f64,
    pub decisive: bool,
    pub cam_med: f64,
    pub scene_med: f64,
}

/// Cameras above the scene along `u` means `+u` is up.
///
/// Only meaningful for an aerial capture — see `outside_fraction`. Inside a
/// scene the median height of the splats says nothing about the cameras: a
/// floor carries more splats than a ceiling, so the scene median sits below
/// eye level in every room, whichever way is up. v0.1 let a 5% separation
/// decide; on the Insta360 laundry room that "decisively confirmed" a sign it
/// had no information about.
pub fn verdict(cams: &[[f64; 3]], pos: &[[f64; 3]], u: [f64; 3]) -> Verdict {
    let med = |v: &mut Vec<f64>| -> f64 {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v[v.len() / 2]
    };
    let mut ch: Vec<f64> = cams.iter().map(|c| dot(*c, u)).collect();
    let mut sh: Vec<f64> = pos.iter().map(|p| dot(*p, u)).collect();
    let cam_med = med(&mut ch);
    let scene_med = med(&mut sh);
    let span = (sh[sh.len() * 99 / 100] - sh[sh.len() / 100]).abs().max(1e-9);
    let sep = (cam_med - scene_med) / span;
    Verdict { sep, decisive: sep.abs() > 0.05, cam_med, scene_med }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colmap_pose_up_is_minus_row1_and_centre_is_minus_rt_t() {
        // Identity rotation: the camera looks down +z (OpenCV), its +y is the
        // image bottom, so up = -y in world; centre = -t.
        let (c, u) = pose([1.0, 0.0, 0.0, 0.0], [1.0, 2.0, 3.0]);
        assert_eq!(c, [-1.0, -2.0, -3.0]);
        assert_eq!(u, [0.0, -1.0, 0.0]);
        // 90° about x: camera-up lands on ±z and must stay unit length.
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let (_, u) = pose([s, s, 0.0, 0.0], [0.0, 0.0, 0.0]);
        assert!((dot(u, u) - 1.0).abs() < 1e-12);
        assert!(u[2].abs() > 1.0 - 1e-9, "{u:?}");
    }

    #[test]
    fn mode_prefers_the_cluster_over_the_mean() {
        // 60 poses level (+z), 40 pitched 80° forward: the mean tilts ~30°,
        // the mode stays on +z.
        let mut ups = Vec::new();
        for _ in 0..60 {
            ups.push([0.0, 0.0, 1.0]);
        }
        let a = (80f64).to_radians();
        for _ in 0..40 {
            ups.push([0.0, a.sin(), a.cos()]);
        }
        let m = up_mode(&ups);
        assert!(m.dir[2] > 0.99, "mode {:?}", m.dir);
        assert!(m.mean[1] > 0.2);
        assert_eq!(m.with, 60);
        assert_eq!(m.against, 0);
        assert!((m.contrast - 1.0).abs() < 1e-12);
    }

    #[test]
    fn mode_contrast_collapses_for_an_inverted_lens() {
        let mut ups = Vec::new();
        for _ in 0..50 {
            ups.push([0.0, 0.0, 1.0]);
        }
        for _ in 0..50 {
            ups.push([0.0, 0.0, -1.0]);
        }
        let m = up_mode(&ups);
        assert!(m.contrast.abs() < 1e-12);
        assert!(m.mean_len < 1e-12);
        let rig: Vec<u32> = (0..100).map(|i| if i < 50 { 1 } else { 2 }).collect();
        assert!(rig_disagreement(&ups, &rig).unwrap() > 179.0);
        assert!(rig_disagreement(&ups, &vec![1u32; 100]).is_none());
    }

    #[test]
    fn frame_check_accepts_matching_points_and_rejects_foreign_ones() {
        // A 20×20×20 lattice of "splats" and points3D sitting on it.
        let mut pos = Vec::new();
        for x in 0..20 {
            for y in 0..20 {
                for z in 0..20 {
                    pos.push([x as f64 * 0.05, y as f64 * 0.05, z as f64 * 0.05]);
                }
            }
        }
        let points: Vec<[f64; 3]> =
            pos.iter().step_by(7).map(|p| [p[0] + 0.0004, p[1], p[2]]).collect();
        let cams = Cameras {
            centres: vec![[0.5, 0.5, 0.5]; 10],
            ups: vec![[0.0, 0.0, 1.0]; 10],
            rig: vec![0; 10],
            points: points.clone(),
            source: "colmap",
            path: PathBuf::new(),
        };
        let fc = frame_check(&cams, &pos);
        assert!(fc.ok, "near {} baseline {}", fc.near, fc.baseline);
        // The same points shifted far away are not this frame.
        let foreign = Cameras {
            points: points.iter().map(|p| [p[0] + 50.0, p[1], p[2]]).collect(),
            centres: vec![[50.5, 0.5, 0.5]; 10],
            ..cams
        };
        let fc = frame_check(&foreign, &pos);
        assert!(!fc.ok);
    }

    #[test]
    fn outside_fraction_separates_aerial_from_walkthrough() {
        let pos: Vec<[f64; 3]> = (0..1000).map(|i| [0.0, 0.0, (i as f64) / 1000.0]).collect();
        let aerial = vec![[0.0, 0.0, 5.0]; 20];
        let walk = vec![[0.0, 0.0, 0.5]; 20];
        assert!(outside_fraction(&aerial, &pos, [0.0, 0.0, 1.0]) > 0.99);
        assert!(outside_fraction(&walk, &pos, [0.0, 0.0, 1.0]) < 0.01);
    }
}
