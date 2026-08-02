//! Everything about talking to gsbox — including turning an up-vector into the
//! Euler flags it accepts.
//!
//! vground writes no model files. Applying a rotation to a splat correctly
//! means rotating positions, per-splat quaternions *and* spherical harmonic
//! bands 1-3 while leaving `f_dc`, `scale` and `opacity` alone. gsbox v4.8.4
//! was measured doing exactly that (see ADR-0001 Fact 1), so reimplementing it
//! would buy nothing but a second chance to get Wigner-D blocks wrong.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const FORMATS: [&str; 7] = ["ply", "splat", "spx", "spz", "sog", "ksplat", "glb"];

/// gsbox has no `*2ksplat` conversion at all — ksplat is read-only to it.
pub fn is_writable(fmt: &str) -> bool {
    FORMATS.contains(&fmt) && fmt != "ksplat"
}

fn code(f: &str) -> Option<char> {
    Some(match f {
        "ply" => 'p',
        "splat" => 's',
        "spx" => 'x',
        "spz" => 'z',
        "sog" => 'g',
        "ksplat" => 'k',
        _ => return None,
    })
}

/// The gsbox subcommand for a conversion. Mirrors its help text exactly: short
/// two-letter codes in general, spelled-out names wherever glb is involved.
pub fn subcommand(from: &str, to: &str) -> Result<String, String> {
    if !FORMATS.contains(&from) {
        return Err(format!("unsupported input format `.{from}`"));
    }
    if !is_writable(to) {
        return Err(if to == "ksplat" {
            "gsbox cannot write .ksplat (it is read-only to gsbox); \
             pass --to ply|splat|spx|spz|sog|glb"
                .into()
        } else {
            format!("unsupported output format `.{to}`")
        });
    }
    Ok(if from == "glb" {
        format!("glb2{to}")
    } else if to == "glb" {
        format!("{from}2glb")
    } else {
        format!("{}2{}", code(from).unwrap(), code(to).unwrap())
    })
}

pub fn run(gsbox: &str, args: &[String]) -> Result<String, String> {
    let out = Command::new(gsbox)
        .args(args)
        .output()
        .map_err(|e| format!("could not run `{gsbox}`: {e}"))?;
    let so = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        return Err(format!(
            "gsbox {} failed ({}): {}{}",
            args.first().map(String::as_str).unwrap_or(""),
            out.status,
            so,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(so)
}

/// Locate gsbox: explicit flag, then env, then beside our own exe, then PATH.
pub fn find(explicit: Option<&str>) -> Result<String, String> {
    let mut tried: Vec<String> = Vec::new();
    let mut candidates: Vec<String> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_string());
    }
    if let Ok(p) = std::env::var("VGROUND_GSBOX") {
        candidates.push(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("gsbox.exe").to_string_lossy().into_owned());
            candidates.push(dir.join("gsbox").to_string_lossy().into_owned());
        }
    }
    candidates.push("gsbox".into());

    for c in candidates {
        if Command::new(&c).arg("--version").output().is_ok() {
            return Ok(c);
        }
        tried.push(c);
    }
    Err(format!(
        "gsbox not found (tried: {}). vground delegates all model writing to \
         gsbox — install it, pass --gsbox <path>, or set VGROUND_GSBOX.",
        tried.join(", ")
    ))
}

// ─── rotation ────────────────────────────────────────────────────────────────

/// Rotation taking unit vector `src` to unit vector `tgt` by the shortest path.
/// Minimal rotation is deliberate: it fixes the two degrees of freedom that
/// gravity constrains and leaves yaw exactly as the author left it.
pub fn rodrigues(src: [f64; 3], tgt: [f64; 3]) -> [[f64; 3]; 3] {
    let v = crate::estimate::cross(src, tgt);
    let c = crate::estimate::dot(src, tgt);
    let s = crate::estimate::dot(v, v).sqrt();
    if s < 1e-9 {
        return if c > 0.0 {
            [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
        } else {
            // Antiparallel: any 180° rotation about an axis orthogonal to src.
            let (e1, _) = {
                let t = if src[0].abs() < 0.9 { [1., 0., 0.] } else { [0., 1., 0.] };
                let e1 = crate::estimate::norm(crate::estimate::cross(src, t));
                (e1, ())
            };
            let mut r = [[0.0; 3]; 3];
            for i in 0..3 {
                for j in 0..3 {
                    r[i][j] = 2.0 * e1[i] * e1[j] - if i == j { 1.0 } else { 0.0 };
                }
            }
            r
        };
    }
    let vx = [[0.0, -v[2], v[1]], [v[2], 0.0, -v[0]], [-v[1], v[0], 0.0]];
    let k = (1.0 - c) / (s * s);
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let vx2: f64 = (0..3).map(|m| vx[i][m] * vx[m][j]).sum();
            r[i][j] = if i == j { 1.0 } else { 0.0 } + vx[i][j] + vx2 * k;
        }
    }
    r
}

/// Decompose into the Euler angles gsbox consumes.
///
/// gsbox composes **R = Rz · Ry · Rx** (apply X, then Y, then Z; right-handed),
/// recovered to 0.000000 max error against all six orderings — ADR-0001 Fact 2.
/// Returns degrees, in gsbox's `-rx -ry -rz` order.
pub fn euler_zyx(r: [[f64; 3]; 3]) -> (f64, f64, f64) {
    let sy = -r[2][0];
    let (rx, ry, rz);
    if sy.abs() < 1.0 - 1e-9 {
        ry = sy.clamp(-1.0, 1.0).asin();
        rx = r[2][1].atan2(r[2][2]);
        rz = r[1][0].atan2(r[0][0]);
    } else {
        // Gimbal lock: only (rx ∓ rz) is determined. Pin rz and fold the rest
        // into rx — any split is as correct as any other.
        ry = (std::f64::consts::FRAC_PI_2).copysign(sy);
        rz = 0.0;
        rx = if sy > 0.0 {
            r[0][1].atan2(r[0][2])
        } else {
            (-r[0][1]).atan2(-r[0][2])
        };
    }
    (rx.to_degrees(), ry.to_degrees(), rz.to_degrees())
}

pub fn apply_mat(r: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    let mut o = [0.0; 3];
    for i in 0..3 {
        o[i] = r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2];
    }
    o
}

// ─── self-test ───────────────────────────────────────────────────────────────

/// Round-trip a known rotation through gsbox and assert the composition order
/// still holds.
///
/// This exists because Facts 1 and 2 were measured against **v4.8.4**. If a
/// gsbox upgrade changed the Euler order, every vground output would be
/// silently, plausibly wrong — a rotated scene looks fine until you notice it
/// is rotated the wrong way. Failing loudly here is much cheaper.
pub fn selftest(gsbox: &str) -> Result<String, String> {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("vground_selftest_{}.ply", std::process::id()));
    let dst = dir.join(format!("vground_selftest_{}_out.ply", std::process::id()));
    write_basis_ply(&src)?;

    let (ax, ay, az) = (30.0f64, 40.0f64, 50.0f64);
    let r = run(
        gsbox,
        &[
            "p2p".into(),
            "-i".into(),
            src.to_string_lossy().into_owned(),
            "-o".into(),
            dst.to_string_lossy().into_owned(),
            "-rx".into(),
            ax.to_string(),
            "-ry".into(),
            ay.to_string(),
            "-rz".into(),
            az.to_string(),
        ],
    );
    let _ = std::fs::remove_file(&src);
    r?;

    let hdr = crate::ply::read_header(&dst)?;
    let got = crate::ply::sample(&dst, &hdr, usize::MAX)?;
    let _ = std::fs::remove_file(&dst);
    if got.pos.len() != 3 {
        return Err(format!("self-test expected 3 points back, got {}", got.pos.len()));
    }

    let expect = mul(rot_axis(2, az), mul(rot_axis(1, ay), rot_axis(0, ax)));
    let basis = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let mut worst: f64 = 0.0;
    for (k, b) in basis.iter().enumerate() {
        let e = apply_mat(expect, *b);
        for j in 0..3 {
            worst = worst.max((e[j] - got.pos[k][j]).abs());
        }
    }
    if worst > 1e-4 {
        return Err(format!(
            "gsbox Euler convention CHANGED: expected R = Rz·Ry·Rx, max error {worst:.6}. \
             ADR-0001 Fact 2 no longer holds for this gsbox build — do not trust output."
        ));
    }
    // And that our decomposition inverts it.
    let (dx, dy, dz) = euler_zyx(expect);
    let derr = (dx - ax).abs().max((dy - ay).abs()).max((dz - az).abs());
    if derr > 1e-6 {
        return Err(format!("euler_zyx round-trip error {derr:.9}"));
    }
    Ok(format!(
        "gsbox composition R = Rz·Ry·Rx confirmed (max error {worst:.7}); \
         decomposition round-trip {derr:.2e}"
    ))
}

fn rot_axis(axis: usize, deg: f64) -> [[f64; 3]; 3] {
    let (c, s) = (deg.to_radians().cos(), deg.to_radians().sin());
    match axis {
        0 => [[1., 0., 0.], [0., c, -s], [0., s, c]],
        1 => [[c, 0., s], [0., 1., 0.], [-s, 0., c]],
        _ => [[c, -s, 0.], [s, c, 0.], [0., 0., 1.]],
    }
}

fn mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut o = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

fn write_basis_ply(path: &Path) -> Result<(), String> {
    let mut props: Vec<String> = ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    props.push("opacity".into());
    for i in 0..3 {
        props.push(format!("scale_{i}"));
    }
    for i in 0..4 {
        props.push(format!("rot_{i}"));
    }

    let mut out = String::from("ply\nformat binary_little_endian 1.0\nelement vertex 3\n");
    for p in &props {
        out.push_str(&format!("property float {p}\n"));
    }
    out.push_str("end_header\n");
    let mut bytes = out.into_bytes();

    let idx = |n: &str| props.iter().position(|p| p == n).unwrap();
    for p in [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
        let mut v = vec![0.0f32; props.len()];
        v[0] = p[0];
        v[1] = p[1];
        v[2] = p[2];
        v[idx("opacity")] = 5.0;
        for i in 0..3 {
            v[idx(&format!("scale_{i}"))] = -3.0;
        }
        v[idx("rot_0")] = 1.0;
        for f in v {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Decode a non-ply input to a temporary ply so the estimator can read it.
/// `-sh 0` drops SH bands 1-3, which are irrelevant to geometry and are ~73% of
/// the record — a 62-float splat becomes 17 floats.
pub fn decode_for_estimate(gsbox: &str, input: &Path, from: &str) -> Result<PathBuf, String> {
    let tmp = std::env::temp_dir().join(format!(
        "vground_{}_{}.ply",
        input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    ));
    let sub = subcommand(from, "ply")?;
    run(
        gsbox,
        &[
            sub,
            "-i".into(),
            input.to_string_lossy().into_owned(),
            "-o".into(),
            tmp.to_string_lossy().into_owned(),
            "-sh".into(),
            "0".into(),
        ],
    )?;
    Ok(tmp)
}
