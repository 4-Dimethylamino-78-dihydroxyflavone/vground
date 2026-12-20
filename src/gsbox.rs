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

/// gsbox's version as `(major, minor, patch)`, from `gsbox --version`.
pub fn version(gsbox: &str) -> Option<(u32, u32, u32)> {
    let out = Command::new(gsbox).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_version(text.split_whitespace().skip_while(|w| *w != "gsbox").nth(1)?)
}

pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut n = v.trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    Some((n.next()??, n.next().flatten().unwrap_or(0), n.next().flatten().unwrap_or(0)))
}

/// Locate gsbox: explicit flag, then env, then beside our own exe, then PATH,
/// then one vground built earlier — and failing all of those, build one
/// (`fetch`), unless `fetch` is false or `V_NO_FETCH` or `VGROUND_NO_FETCH` is set.
pub fn find_or_fetch(explicit: Option<&str>, fetch: bool) -> Result<String, String> {
    match find(explicit) {
        Ok(p) => Ok(p),
        // An explicit --gsbox that does not run is the caller's mistake to
        // fix, not a reason to download anything.
        Err(e) if explicit.is_some() => Err(e),
        Err(e) if !fetch || !crate::fetch::allowed() => {
            Err(format!("{e} (Building it from source automatically is turned off by --no-fetch, V_NO_FETCH or VGROUND_NO_FETCH.)"))
        }
        Err(e) => crate::fetch::build()
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|f| format!("{e}\nTried to build gsbox from source instead, and that failed too: {f}")),
    }
}

/// Locate gsbox: explicit flag, then env, then beside our own exe, then PATH,
/// then a copy vground built earlier.
pub fn find(explicit: Option<&str>) -> Result<String, String> {
    // An explicit --gsbox is an instruction, not a hint. Falling through to
    // PATH after a typo would silently run a *different* gsbox than asked for.
    if let Some(p) = explicit {
        return if Command::new(p).arg("--version").output().is_ok() {
            Ok(p.to_string())
        } else {
            Err(format!("--gsbox {p}: cannot run this binary"))
        };
    }
    let mut tried: Vec<String> = Vec::new();
    let mut candidates: Vec<String> = Vec::new();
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
    candidates.extend(crate::fetch::installed().iter().map(|p| p.to_string_lossy().into_owned()));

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

/// What `--fetch` adds: the gsbox that was found, `gs`, copied beside this
/// program, so that the folder can be copied to a machine with no network.
/// Returns the one beside it, or `gs` where that folder cannot be written to.
pub fn keep_beside(gs: &str) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate this program: {e}"))?;
    let name = format!("gsbox{}", std::env::consts::EXE_SUFFIX);
    let dest = exe.with_file_name(&name);
    let path = |p: &Path| p.to_string_lossy().into_owned();
    if version(&path(&dest)).is_some() {
        return Ok(path(&dest));
    }
    // A bare name was found through PATH, which a copy needs spelled out.
    let on_path = || {
        let dirs = std::env::var_os("PATH")?;
        std::env::split_paths(&dirs).map(|d| d.join(&name)).find(|p| p.is_file())
    };
    let src = Some(PathBuf::from(gs))
        .filter(|p| p.is_file())
        .or_else(on_path)
        .ok_or_else(|| format!("{gs} runs, but its file was not found, so it cannot be copied beside this program"))?;
    // Under another name until it has passed, so a half copy is never found.
    let part = exe.with_file_name(format!("gsbox-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
    if let Err(e) = std::fs::copy(&src, &part) {
        let _ = std::fs::remove_file(&part);
        eprintln!(
            "[vground] warn    gsbox could not be copied beside this program ({e}). This machine has it, but \
             this folder alone does not carry it to another"
        );
        return Ok(gs.to_string());
    }
    let kept = selftest(&path(&part))
        .map_err(|e| format!("a copy of {} failed the self-test, so it was not kept: {e}", src.display()))
        .and_then(|_| std::fs::rename(&part, &dest).map_err(|e| format!("{}: {e}", dest.display())));
    if let Err(e) = kept {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    // One vground built says where its source is, which the GPL asks of a copy.
    if crate::fetch::installed().contains(&src) {
        let _ = std::fs::copy(src.with_file_name("SOURCE.txt"), exe.with_file_name("gsbox-SOURCE.txt"));
    }
    eprintln!("[vground] copied  {} beside this program", src.display());
    Ok(path(&dest))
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
    let cleanup = |a: &Path, b: &Path| {
        let _ = std::fs::remove_file(a);
        let _ = std::fs::remove_file(b);
    };
    write_fixture_ply(&src)?;

    let (ax, ay, az) = (30.0f64, 40.0f64, 50.0f64);
    let sh: Vec<String> = (0..45).map(|i| format!("f_rest_{i}")).collect();
    let props: Vec<&str> = ["f_dc_0", "f_dc_1", "f_dc_2", "scale_0", "scale_1", "scale_2"]
        .into_iter()
        .chain(sh.iter().map(String::as_str))
        .collect();

    let before = (|| {
        let h = crate::ply::read_header(&src)?;
        Ok::<_, String>((
            crate::ply::sample(&src, &h, usize::MAX)?,
            crate::ply::read_props(&src, &h, &props)?,
        ))
    })();
    let (fin, pin) = match before {
        Ok(v) => v,
        Err(e) => {
            cleanup(&src, &dst);
            return Err(e);
        }
    };

    let r = run(
        gsbox,
        &[
            "p2p".into(),
            "-i".into(),
            src.to_string_lossy().into_owned(),
            "-o".into(),
            dst.to_string_lossy().into_owned(),
            "-sh".into(),
            "3".into(),
            "-rx".into(),
            ax.to_string(),
            "-ry".into(),
            ay.to_string(),
            "-rz".into(),
            az.to_string(),
        ],
    );
    if let Err(e) = r {
        cleanup(&src, &dst);
        return Err(e);
    }

    let after = (|| {
        let h = crate::ply::read_header(&dst)?;
        Ok::<_, String>((
            crate::ply::sample(&dst, &h, usize::MAX)?,
            crate::ply::read_props(&dst, &h, &props)?,
        ))
    })();
    cleanup(&src, &dst);
    let (fout, pout) = after?;

    let n = fin.pos.len();
    if fout.pos.len() != n || pout.len() != n {
        return Err(format!(
            "self-test expected {n} splats back, got {} / {}",
            fout.pos.len(),
            pout.len()
        ));
    }
    let expect = mul(rot_axis(2, az), mul(rot_axis(1, ay), rot_axis(0, ax)));

    // ── Fact 2: the Euler composition order ──────────────────────────────────
    let mut worst: f64 = 0.0;
    for k in 0..n {
        let e = apply_mat(expect, fin.pos[k]);
        for j in 0..3 {
            worst = worst.max((e[j] - fout.pos[k][j]).abs());
        }
    }
    if worst > 1e-4 {
        return Err(format!(
            "gsbox Euler convention CHANGED: expected R = Rz·Ry·Rx, max position error \
             {worst:.6}. ADR-0001 Fact 2 no longer holds for this build — do not trust output."
        ));
    }

    // ── Fact 1a: per-splat quaternions rotate with the scene ─────────────────
    // Compared as unsigned axes: a Gaussian is centrosymmetric, so its minor
    // axis is a direction without a sign. Tolerance is 5°, well above the 1.67°
    // worst case measured for gsbox's 8-bit quaternion requantisation.
    let mut worst_n: f64 = 0.0;
    for k in 0..n {
        if fin.nw[k] <= 0.0 || fout.nw[k] <= 0.0 {
            return Err("self-test fixture lost its usable normals".into());
        }
        let e = apply_mat(expect, fin.normal[k]);
        let d = crate::estimate::dot(e, fout.normal[k]).abs().clamp(0.0, 1.0);
        worst_n = worst_n.max(d.acos().to_degrees());
    }
    if worst_n > 5.0 {
        return Err(format!(
            "gsbox is NOT rotating splat quaternions correctly: minor axes are {worst_n:.2}° \
             from where the rotation puts them. ADR-0001 Fact 1 no longer holds."
        ));
    }

    // ── Fact 1b: SH bands 1-3 rotate; band 0, scale and opacity do not ───────
    // Degree-0 SH and ellipsoid extents are rotation-invariant, so if `f_rest`
    // comes back untouched, gsbox has stopped rotating spherical harmonics and
    // view-dependent shading is now baked to the pre-rotation frame.
    let (i_dc, i_sc, i_sh) = (0..3, 3..6, 6..51);
    let mut sh_changed = 0usize;
    let mut dc_drift: f64 = 0.0;
    let mut sc_drift: f64 = 0.0;
    for k in 0..n {
        for j in i_sh.clone() {
            if (pin[k][j] - pout[k][j]).abs() > 0.01 {
                sh_changed += 1;
            }
        }
        for j in i_dc.clone() {
            dc_drift = dc_drift.max((pin[k][j] - pout[k][j]).abs());
        }
        for j in i_sc.clone() {
            sc_drift = sc_drift.max((pin[k][j] - pout[k][j]).abs());
        }
    }
    let sh_total = n * i_sh.len();
    if sh_changed * 4 < sh_total {
        return Err(format!(
            "gsbox is NOT rotating spherical harmonics: only {sh_changed}/{sh_total} of the \
             degree-1..3 coefficients moved under a {ax}/{ay}/{az}° rotation. ADR-0001 Fact 1 \
             no longer holds — view-dependent shading would stay baked to the old frame."
        ));
    }
    // 8-bit requantisation is expected (README "The cost of delegating"); a
    // wholesale change of band 0 or of the extents would not be.
    if dc_drift > 0.05 || sc_drift > 0.01 {
        return Err(format!(
            "gsbox altered rotation-invariant fields: f_dc drift {dc_drift:.4}, \
             scale drift {sc_drift:.4}"
        ));
    }

    // ── And that our decomposition inverts the composition ───────────────────
    let (dx, dy, dz) = euler_zyx(expect);
    let derr = (dx - ax).abs().max((dy - ay).abs()).max((dz - az).abs());
    if derr > 1e-6 {
        return Err(format!("euler_zyx round-trip error {derr:.9}"));
    }
    Ok(format!(
        "R = Rz·Ry·Rx confirmed (position error {worst:.7}); quaternions rotate \
         (minor axis within {worst_n:.2}°); SH deg1-3 rotate ({sh_changed}/{sh_total} moved); \
         f_dc/scale invariant; decomposition round-trip {derr:.2e}"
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

/// Three splats carrying everything the self-test needs to assert.
///
/// Deliberately NOT a bare basis of identity-rotation, isotropic, SH-free
/// points: such a fixture cannot detect a gsbox that has stopped rotating
/// quaternions or spherical harmonics, because there would be nothing to
/// rotate. So each splat is anisotropic (a well-defined minor axis), carries a
/// distinct non-identity orientation, and has non-zero SH out to degree 3.
fn write_fixture_ply(path: &Path) -> Result<(), String> {
    let mut props: Vec<String> = ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for i in 0..45 {
        props.push(format!("f_rest_{i}"));
    }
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
    let pos = [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    // Distinct, non-identity, roughly unit quaternions (w, x, y, z).
    let quat = [
        [0.5f32, 0.5, 0.5, 0.5],
        [0.7, 0.1, 0.2, 0.68],
        [0.3, -0.6, 0.5, 0.55],
    ];
    // Clearly flattened: minor/mid = 0.1, well inside the flatness cut, so the
    // minor axis is a meaningful surface normal.
    let scale = [0.01f64.ln(), 0.10f64.ln(), 0.20f64.ln()];

    for k in 0..3 {
        let mut v = vec![0.0f32; props.len()];
        v[0] = pos[k][0];
        v[1] = pos[k][1];
        v[2] = pos[k][2];
        for c in 0..3 {
            v[idx(&format!("f_dc_{c}"))] = [0.4f32, -0.3, 0.2][c];
        }
        for i in 0..45 {
            v[idx(&format!("f_rest_{i}"))] =
                (0.4 * ((i as f64) * 0.7 + (k as f64) * 1.3).sin()) as f32;
        }
        v[idx("opacity")] = 5.0;
        for i in 0..3 {
            v[idx(&format!("scale_{i}"))] = scale[i] as f32;
        }
        for i in 0..4 {
            v[idx(&format!("rot_{i}"))] = quat[k][i];
        }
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
