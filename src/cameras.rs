//! Optional camera sidecar — the tiebreaker for sign.
//!
//! The geometric cues estimate the up *axis* well and the *sign* poorly: on the
//! quarry nadir survey the axis landed within 1.1° while the sign survived on a
//! net vote of 0.03, two of five cues voting wrong (ADR-0001 Validation). When
//! the capture's poses are available they settle it outright.
//!
//! Deliberately uses camera **centres** only. Orientation is convention-
//! dependent — COLMAP/OpenCV look down +Z, nerfstudio/OpenGL down −Z, and
//! reading that backwards inverts the answer — whereas a camera centre is just
//! a world coordinate. "Are the cameras above the scene?" needs no convention
//! knowledge, which is exactly what makes it a trustworthy arbiter.

use std::path::Path;

pub struct Cameras {
    pub centres: Vec<[f64; 3]>,
    pub source: &'static str,
}

pub fn load(path: &Path) -> Result<Cameras, String> {
    let p = if path.is_dir() {
        // A COLMAP sparse dir, possibly with the model in a `0` subdirectory.
        ["images.bin", "images.txt", "0/images.bin", "0/images.txt"]
            .iter()
            .map(|n| path.join(n))
            .find(|c| c.is_file())
            .ok_or_else(|| {
                format!("{}: no images.bin/images.txt inside", path.display())
            })?
    } else {
        path.to_path_buf()
    };

    let name = p.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let centres = if name.ends_with(".json") {
        from_transforms_json(&p)?
    } else if name.ends_with(".bin") {
        from_colmap_bin(&p)?
    } else if name.ends_with(".txt") {
        from_colmap_txt(&p)?
    } else {
        return Err(format!(
            "{}: expected transforms.json, COLMAP images.bin/images.txt, or a sparse dir",
            p.display()
        ));
    };
    if centres.is_empty() {
        return Err(format!("{}: no camera poses found", p.display()));
    }
    Ok(Cameras {
        centres,
        source: if name.ends_with(".json") { "transforms.json" } else { "colmap" },
    })
}

/// nerfstudio-style `transforms.json`.
///
/// Rather than a general JSON parser, this scans for each `"transform_matrix"`
/// key and reads the 16 numbers that follow — the value is always a 4×4. The
/// bottom row is then checked against [0,0,0,1]; a mis-parse cannot survive
/// that, which is what makes the targeted scan safe rather than merely short.
fn from_transforms_json(path: &Path) -> Result<Vec<[f64; 3]>, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key = "\"transform_matrix\"";
    let mut out = Vec::new();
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
        out.push([m[3], m[7], m[11]]); // translation column = camera centre
        at = i;
    }
    Ok(out)
}

/// COLMAP `images.txt`: two lines per image, the first being
/// `ID QW QX QY QZ TX TY TZ CAMERA_ID NAME`.
fn from_colmap_txt(path: &Path) -> Result<Vec<[f64; 3]>, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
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
                out.push(centre([v[0], v[1], v[2], v[3]], [v[4], v[5], v[6]]));
            }
        }
        expect_pose = !expect_pose; // the other line is the 2-D observations
    }
    Ok(out)
}

/// COLMAP `images.bin`.
fn from_colmap_bin(path: &Path) -> Result<Vec<[f64; 3]>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = || format!("{}: truncated images.bin", path.display());
    let rd_u64 = |b: &[u8], i: usize| -> Result<u64, String> {
        b.get(i..i + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };
    let rd_f64 = |b: &[u8], i: usize| -> Result<f64, String> {
        b.get(i..i + 8).map(|s| f64::from_le_bytes(s.try_into().unwrap())).ok_or_else(bad)
    };

    let n = rd_u64(&b, 0)? as usize;
    if n > 10_000_000 {
        return Err(format!("{}: implausible image count {n}", path.display()));
    }
    let mut i = 8usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        i += 4; // image_id
        let mut v = [0.0f64; 7];
        for slot in v.iter_mut() {
            *slot = rd_f64(&b, i)?;
            i += 8;
        }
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
        out.push(centre([v[0], v[1], v[2], v[3]], [v[4], v[5], v[6]]));
    }
    Ok(out)
}

/// COLMAP stores world-to-camera, so the centre is `-Rᵀ t`.
fn centre(q: [f64; 4], t: [f64; 3]) -> [f64; 3] {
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
    c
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
/// Degrades honestly: in a walkthrough or a mid-tunnel capture the cameras sit
/// *inside* the scene, the separation collapses, and this reports indecisive
/// rather than guessing — the same failure mode the pose-based estimator in
/// `dvlt_postprocess.py` documents for tunnels.
pub fn verdict(cams: &[[f64; 3]], pos: &[[f64; 3]], u: [f64; 3]) -> Verdict {
    let med = |v: &mut Vec<f64>| -> f64 {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v[v.len() / 2]
    };
    let mut ch: Vec<f64> = cams.iter().map(|c| crate::estimate::dot(*c, u)).collect();
    let mut sh: Vec<f64> = pos.iter().map(|p| crate::estimate::dot(*p, u)).collect();
    let cam_med = med(&mut ch);
    let scene_med = med(&mut sh);
    let span = (sh[sh.len() * 99 / 100] - sh[sh.len() / 100]).abs().max(1e-9);
    let sep = (cam_med - scene_med) / span;
    Verdict { sep, decisive: sep.abs() > 0.05, cam_med, scene_med }
}
