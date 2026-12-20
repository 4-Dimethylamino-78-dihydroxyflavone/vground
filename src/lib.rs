//! vground — estimate gravity from a 3D model or splat and write it upright.
//!
//! stdout is the answer (the matrix, with --emit-matrix); stderr is diagnostics.
//! Same convention as vfold: never parse stderr for the result.

mod cameras;
mod estimate;
mod fetch;
mod gsbox;
mod ply;
mod sha256;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
vground 0.4.1 — put a 3D model or splat upright

USAGE
  vground <input> [options]

  Writes <input_stem>_upright_vground.<ext> beside the input.

OPTIONS
  -o, --output <file>   output path; its extension picks the format
                        (default: alongside the input, same format)
      --to <ext>        output format: ply|splat|spx|spz|sog|glb; overrides the
                        extension of --output (default: same as input)
      --up-axis <axis>  which axis 'up' means (default: y — glTF, three.js)
                          z    CloudCompare / QGIS / Blender
                          -y   SuperSplat and most 3DGS ply viewers, which
                               assume the COLMAP Y-down frame
                          x, -x, -z also accepted
      --cameras <path>  transforms.json, COLMAP images.bin/.txt, a sparse dir,
                        or a dataset dir. Camera orientations give the up axis
                        a prior and settle the sign; camera height settles it
                        for aerial captures. Looked for beside the input (and
                        through a Spirula run's config.json) when omitted.
      --no-cameras      do not look for poses beside the input
      --up-hint <v>     rough up direction in the input's frame: an axis name
                        (z, -y, …) or three numbers (0.03,0.73,0.68). vground
                        refines it within 30°. Beats the camera prior. For a
                        walkthrough that arrived without its poses.
      --assume-up <v>   skip the estimate: the input's up IS this direction —
                        an axis name (z, -y, …) or three numbers, e.g. the `up`
                        of an earlier run on the same frame. An axis gives an
                        exact remap: a Spirula Z-up splat to SuperSplat is
                        `--assume-up z --up-axis -y`. Reads no splats and no
                        cameras: never confidently wrong, only wrong if the
                        claim is.
      --flip            invert the chosen up direction (applied last)
      --convert         change the format only: no estimate, no rotation.
                        Writes <stem>.<ext> (or <stem>_converted.<ext> when
                        the format is unchanged) unless -o names the output.
                        A vground output may be converted; it is not rotated.
      --out-version <n> container version to write: spz 2|3|4 (default 4, the
                        newest; 3 is the most widely read), spx 1|2|3, sog 2
      --quality <1-9>   gsbox compression quality for spz|sog|spx (default 5)
      --sh <0-3>        highest SH degree to keep (default: all the input has)
      --dry-run         estimate and report, write nothing (and build no gsbox)
      --emit-matrix     print the rotation as JSON on stdout
      --sample <n>      splats to sample for estimation (min 1000, default: 400000)
      --gsbox <path>    path to the gsbox binary
      --no-fetch        if gsbox cannot be found, fail instead of building it
                        (also: V_NO_FETCH=1 or VGROUND_NO_FETCH=1)
      --ensure-gsbox    find gsbox, or build it if missing, print where, exit
      --fetch           the same, and copy that gsbox beside this program (where
                        that folder can be written to) even if this machine has
                        one elsewhere: the folder can then be copied to a
                        machine with no network
      --selftest        verify gsbox's rotation convention, then exit
  -h, --help            this

NOTES
  vground writes no model files itself — it estimates the rotation and hands it
  to gsbox, which rotates positions, splat quaternions and SH bands correctly.
  Run --selftest after upgrading gsbox.

  gsbox publishes no binaries, so when none can be found vground builds one,
  once, from gsbox's source at a pinned commit (with the Go toolchain from
  go.dev; both downloads are checked against pinned SHA-256s) and keeps it in
  ~/.cache/v-tools/gsbox. It is kept only if --selftest passes.
";

/// Half-angle of the cone searched around a prior direction.
const CONE: f64 = 30.0;

/// The whole command line: what `vground` does with its arguments, and what
/// `vground-drop` does when it stands in for a vground that is not beside it.
/// `bring` is the command line that gets gsbox with the program at hand.
pub fn cli(argv: Vec<String>, bring: &str) -> ExitCode {
    match run(argv, bring) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[vground] error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    to: Option<String>,
    up_axis: usize,
    up_sign: f64,
    up_hint: Option<[f64; 3]>,
    assume_up: Option<[f64; 3]>,
    no_cameras: bool,
    no_fetch: bool,
    ensure_gsbox: bool,
    fetch: bool,
    flip: bool,
    convert: bool,
    out_version: Option<u32>,
    quality: Option<u32>,
    sh: Option<u32>,
    dry_run: bool,
    emit: bool,
    sample: usize,
    gsbox: Option<String>,
    cameras: Option<PathBuf>,
    selftest: bool,
}

fn parse(argv: Vec<String>) -> Result<Args, String> {
    let mut a = Args {
        input: None,
        output: None,
        to: None,
        up_axis: 1,
        up_sign: 1.0,
        up_hint: None,
        assume_up: None,
        no_cameras: false,
        flip: false,
        convert: false,
        out_version: None,
        quality: None,
        sh: None,
        dry_run: false,
        emit: false,
        sample: 400_000,
        gsbox: None,
        cameras: None,
        selftest: false,
        no_fetch: false,
        ensure_gsbox: false,
        fetch: false,
    };
    let mut i = 0;
    while i < argv.len() {
        // Reject a flag where a value belongs. Without this, `-o --dry-run`
        // silently sets the output path to the literal string "--dry-run" and
        // loses the flag. Single-dash values (`-y`, `-0.1,0.7,0.7`) are values.
        let next = |i: usize, what: &str| -> Result<String, String> {
            match argv.get(i + 1) {
                Some(v) if v.starts_with("--") => {
                    Err(format!("{what} needs a value, but got the flag `{v}`"))
                }
                Some(v) => Ok(v.clone()),
                None => Err(format!("{what} needs a value")),
            }
        };
        match argv[i].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "-o" | "--output" => {
                a.output = Some(PathBuf::from(next(i, "--output")?));
                i += 1;
            }
            "--to" => {
                a.to = Some(next(i, "--to")?.trim_start_matches('.').to_lowercase());
                i += 1;
            }
            "--up-axis" => {
                let v = next(i, "--up-axis")?;
                let (idx, sign) = parse_axis(&v).ok_or_else(|| {
                    format!("--up-axis must be one of x, y, z, -x, -y, -z, got `{v}`")
                })?;
                a.up_axis = idx;
                a.up_sign = sign;
                i += 1;
            }
            "--up-hint" => {
                a.up_hint = Some(parse_hint(&next(i, "--up-hint")?)?);
                i += 1;
            }
            "--assume-up" => {
                a.assume_up = Some(parse_dir(&next(i, "--assume-up")?, "--assume-up")?);
                i += 1;
            }
            "--sample" => {
                a.sample = next(i, "--sample")?
                    .parse()
                    .map_err(|_| "--sample needs a number".to_string())?;
                if a.sample < 1000 {
                    return Err("--sample below 1000 cannot support the estimate".into());
                }
                i += 1;
            }
            "--gsbox" => {
                a.gsbox = Some(next(i, "--gsbox")?);
                i += 1;
            }
            "--cameras" => {
                a.cameras = Some(PathBuf::from(next(i, "--cameras")?));
                i += 1;
            }
            "--no-cameras" => a.no_cameras = true,
            "--no-fetch" => a.no_fetch = true,
            "--ensure-gsbox" => a.ensure_gsbox = true,
            "--fetch" => a.fetch = true,
            "--flip" => a.flip = true,
            "--convert" => a.convert = true,
            "--out-version" => {
                let v = next(i, "--out-version")?;
                a.out_version =
                    Some(v.parse().map_err(|_| format!("--out-version needs a number, got `{v}`"))?);
                i += 1;
            }
            "--quality" => {
                let v = next(i, "--quality")?;
                a.quality = Some(
                    v.parse()
                        .ok()
                        .filter(|q| (1..=9).contains(q))
                        .ok_or_else(|| format!("--quality must be 1 to 9, got `{v}`"))?,
                );
                i += 1;
            }
            "--sh" => {
                let v = next(i, "--sh")?;
                a.sh = Some(
                    v.parse()
                        .ok()
                        .filter(|d| *d <= 3)
                        .ok_or_else(|| format!("--sh must be 0 to 3, got `{v}`"))?,
                );
                i += 1;
            }
            "--dry-run" => a.dry_run = true,
            "--emit-matrix" => a.emit = true,
            "--selftest" => a.selftest = true,
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option `{s}` (try --help)"))
            }
            s => {
                if a.input.is_some() {
                    return Err(format!("unexpected second input `{s}`"));
                }
                a.input = Some(PathBuf::from(s));
            }
        }
        i += 1;
    }
    // An assumption and a hint answer the same question two different ways;
    // silently preferring one would hide that the caller was confused.
    if a.assume_up.is_some() && a.up_hint.is_some() {
        return Err("--assume-up and --up-hint conflict: --assume-up is exact, --up-hint is \
                    refined within 30°. Pass one."
            .into());
    }
    if a.assume_up.is_some() && a.cameras.is_some() {
        return Err("--assume-up reads no cameras; drop --cameras, or drop --assume-up to let \
                    the poses decide"
            .into());
    }
    if a.convert {
        // A conversion that also took an orientation flag would look like it
        // had been oriented. Refuse rather than drop the flag on the floor.
        let clash = [
            (a.assume_up.is_some(), "--assume-up"),
            (a.up_hint.is_some(), "--up-hint"),
            (a.flip, "--flip"),
            (a.cameras.is_some(), "--cameras"),
        ];
        if let Some((_, flag)) = clash.iter().find(|(set, _)| *set) {
            return Err(format!("--convert does not rotate, so {flag} has nothing to act on; drop one"));
        }
    }
    Ok(a)
}

/// The gsbox flags for the container options, checked against the format.
///
/// gsbox itself is forgiving in the wrong direction: `-ov 5` for spz silently
/// writes the newest version instead (measured on v4.8.4 and v4.10.0), so a
/// typo for "3" would produce a v4 file under a name that says otherwise.
///
/// What each gsbox writes, measured with `gsbox info` on the output:
///   v4.8.4   spz 2 3 4   spx 1 2 3     sog 2 (anything else is an error)
///   v4.10.0  spz 2 3 4   spx 1 2 3 4   sog 2 3 (default sog is now 3)
/// An unknown or older gsbox gets the v4.8.4 list.
fn container_args(to: &str, a: &Args, gs_version: Option<(u32, u32, u32)>) -> Result<Vec<String>, String> {
    let mut v = Vec::new();
    if let Some(n) = a.out_version {
        let new = gs_version.is_some_and(|g| g >= (4, 10, 0));
        let ok: &[u32] = match (to, new) {
            ("spz", _) => &[2, 3, 4],
            ("spx", false) => &[1, 2, 3],
            ("spx", true) => &[1, 2, 3, 4],
            ("sog", false) => &[2],
            ("sog", true) => &[2, 3],
            _ => return Err(format!("--out-version applies to spz, spx and sog, not .{to}")),
        };
        if !ok.contains(&n) {
            let list: Vec<String> = ok.iter().map(u32::to_string).collect();
            let which = gs_version.map(|(x, y, z)| format!("gsbox v{x}.{y}.{z}")).unwrap_or_else(|| "this gsbox".into());
            return Err(format!("{which} writes .{to} version {} only, not {n}", list.join(", ")));
        }
        v.extend(["-ov".to_string(), n.to_string()]);
    }
    if let Some(q) = a.quality {
        if !["spz", "spx", "sog"].contains(&to) {
            return Err(format!("--quality applies to spz, spx and sog, not .{to}"));
        }
        v.extend(["-q".to_string(), q.to_string()]);
    }
    if let Some(d) = a.sh {
        v.extend(["-sh".to_string(), d.to_string()]);
    }
    Ok(v)
}

/// `x`, `-y`, `+z` … → (index, sign).
fn parse_axis(s: &str) -> Option<(usize, f64)> {
    let t = s.trim().to_lowercase();
    let (sign, rest) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t.as_str()),
    };
    let idx = match rest {
        "x" => 0,
        "y" => 1,
        "z" => 2,
        _ => return None,
    };
    Some((idx, sign))
}

/// An axis name or `x,y,z`, normalised.
fn parse_hint(s: &str) -> Result<[f64; 3], String> {
    parse_dir(s, "--up-hint")
}

/// An axis name or `x,y,z`, normalised; errors name `flag`.
fn parse_dir(s: &str, flag: &str) -> Result<[f64; 3], String> {
    if let Some((idx, sign)) = parse_axis(s) {
        let mut v = [0.0; 3];
        v[idx] = sign;
        return Ok(v);
    }
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(format!(
            "{flag} needs an axis name (x, -y, z …) or three numbers `x,y,z`, got `{s}`"
        ));
    }
    let mut v = [0.0; 3];
    for (k, p) in parts.iter().enumerate() {
        v[k] = p.parse().map_err(|_| format!("{flag}: `{p}` is not a number"))?;
    }
    let n = estimate::dot(v, v).sqrt();
    if !n.is_finite() || n < 1e-9 {
        return Err(format!("{flag} must be a finite, non-zero vector"));
    }
    Ok([v[0] / n, v[1] / n, v[2] / n])
}

fn axis_label(idx: usize, sign: f64) -> String {
    format!("{}{}", if sign < 0.0 { "-" } else { "" }, ["x", "y", "z"][idx])
}

fn angle_deg(a: [f64; 3], b: [f64; 3]) -> f64 {
    estimate::dot(a, b).clamp(-1.0, 1.0).acos().to_degrees()
}

/// Angle between two axes regardless of sign.
fn line_angle_deg(a: [f64; 3], b: [f64; 3]) -> f64 {
    estimate::dot(a, b).abs().clamp(0.0, 1.0).acos().to_degrees()
}

const SUFFIX: &str = "_upright_vground";
/// Every name vground or vground-drop writes ends in this, whatever the target
/// tag in front of it (`_upright_vground`, `_supersplat_vground`, ...). The
/// double-rotation guard keys on it.
const MARK: &str = "_vground";

struct Prior {
    dir: [f64; 3],
    /// `hint` or `cameras`.
    source: &'static str,
    /// Cluster contrast for a camera prior; 1 for a hint.
    contrast: f64,
}

fn run(argv: Vec<String>, bring: &str) -> Result<(), String> {
    let a = parse(argv)?;
    // A dry run builds nothing either. Where a build, or the error that there
    // may be none, would come next it says so and goes on: a ply is estimated
    // without gsbox.
    let may_build = !a.no_fetch && fetch::allowed();
    let found = if a.dry_run && a.gsbox.is_none() {
        gsbox::find(None).ok()
    } else {
        Some(gsbox::find_or_fetch(a.gsbox.as_deref(), !a.no_fetch)?)
    };
    let missing = found.is_none();
    let gs = found.unwrap_or_else(|| "gsbox".into());
    let gs_version = if missing { gsbox::parse_version(fetch::GSBOX_VERSION) } else { gsbox::version(&gs) };
    if missing && may_build {
        eprintln!(
            "[vground] gsbox   not found; without --dry-run it would be built now from its source \
             (one time, ~80 MB to download, a few minutes)"
        );
    } else if missing {
        eprintln!(
            "[vground] gsbox   not found, and building it is turned off (--no-fetch, V_NO_FETCH or \
             VGROUND_NO_FETCH); without --dry-run this run would stop here"
        );
    }
    // What to do about it, where a dry run cannot go on without.
    let get = if may_build {
        format!("run `{bring}` first")
    } else {
        "put gsbox beside this program or set VGROUND_GSBOX".into()
    };

    if a.ensure_gsbox || a.fetch {
        if missing {
            return Ok(());
        }
        let gs = if a.fetch && !a.dry_run { gsbox::keep_beside(&gs)? } else { gs };
        let v = gs_version.map(|(x, y, z)| format!("v{x}.{y}.{z}")).unwrap_or_else(|| "version unknown".into());
        eprintln!("[vground] gsbox   {gs}  ({v})");
        return Ok(());
    }
    if a.selftest {
        if missing {
            return Err(format!("--selftest tests gsbox, and there is none here, nor does a dry run build one: {get}"));
        }
        eprintln!("[vground] gsbox   {gs}");
        eprintln!("[vground] ok      {}", gsbox::selftest(&gs)?);
        return Ok(());
    }

    let input = a.input.clone().ok_or_else(|| "no input file (try --help)".to_string())?;
    if !input.is_file() {
        return Err(format!("{}: not a file", input.display()));
    }
    let from = ext(&input);
    if !gsbox::FORMATS.contains(&from.as_str()) {
        return Err(format!(
            "`.{from}` is not a format gsbox reads ({})",
            gsbox::FORMATS.join(", ")
        ));
    }
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The guard is against rotating twice; a conversion rotates nothing.
    if !a.convert && stem.to_lowercase().ends_with(MARK) {
        return Err(format!(
            "{} is already a vground output; refusing to rotate it twice",
            input.display()
        ));
    }

    // An explicit `-o something.spz` names the format the user wants. Honouring
    // only `--to` would happily write ply bytes into a file called .spz.
    let out_ext = a.output.as_deref().map(ext);
    let to = match (&a.to, &out_ext) {
        (Some(t), _) => t.clone(),
        (None, Some(e)) if gsbox::FORMATS.contains(&e.as_str()) => e.clone(),
        _ => from.clone(),
    };
    if let (Some(t), Some(e)) = (&a.to, &out_ext) {
        if t != e && !e.is_empty() {
            eprintln!(
                "[vground] warn    --to {t} but the output is named `.{e}`; writing {t} data \
                 under a .{e} name"
            );
        }
    }
    let sub = gsbox::subcommand(&from, &to)?;
    let extra = container_args(&to, &a, gs_version)?;
    let output = a.output.clone().unwrap_or_else(|| {
        if !a.convert {
            input.with_file_name(format!("{stem}{SUFFIX}.{to}"))
        } else if to == from {
            input.with_file_name(format!("{stem}_converted.{to}"))
        } else {
            input.with_file_name(format!("{stem}.{to}"))
        }
    });
    if same_file(&input, &output) {
        return Err(format!(
            "output would overwrite the input ({} and {} are the same file)",
            input.display(),
            output.display()
        ));
    }

    if a.convert {
        // `scan.spz` beside `scan.ply` is as likely someone else's file as an
        // earlier conversion; only an explicit -o may replace it.
        if a.output.is_none() && output.exists() && !a.dry_run {
            return Err(format!("{} already exists; pass -o to replace it or name another", output.display()));
        }
        // Refuse only what is known to be wrong. A header vground cannot
        // read (an ascii ply, say) may still be one gsbox can, and nothing
        // here needs the splats — so that case is gsbox's to judge.
        if from == "ply" && ply::read_header(&input).is_ok_and(|h| !h.is_splat()) {
            return Err(format!(
                "{}: no per-splat rotation/scale fields — a plain point cloud or mesh, which \
                 gsbox cannot convert as a splat",
                input.display()
            ));
        }
        eprintln!(
            "[vground] convert {from} -> {to}{}: format only, orientation untouched",
            a.out_version.map(|n| format!(" v{n}")).unwrap_or_default()
        );
        if a.emit {
            println!(
                "{{\"input\":{},\"output\":{},\"converted\":true,\"to\":{},\"out_version\":{}}}",
                json_str(&input.to_string_lossy()),
                json_str(&output.to_string_lossy()),
                json_str(&to),
                a.out_version.map(|n| n.to_string()).unwrap_or_else(|| "null".into())
            );
        }
        return finish(&gs, &sub, &input, &output, &to, None, &extra, a.dry_run);
    }

    if let Some(assumed) = a.assume_up {
        // Nothing is estimated, but a dry run must still refuse what the real
        // write would: for a ply that costs one header read. Other formats are
        // only validated by gsbox at write time, and the line below says so.
        if from == "ply" {
            if !ply::read_header(&input)?.is_splat() {
                return Err(format!(
                    "{}: no per-splat rotation/scale fields — a plain point cloud or mesh, which \
                     gsbox will not rotate as a splat",
                    input.display()
                ));
            }
        } else if a.dry_run {
            eprintln!(
                "[vground] note    --assume-up reads nothing from a .{from} input; gsbox validates it \
                 only when the real write runs"
            );
        }
        return run_assumed(
            &gs, &input, &output, &sub, &to, assumed, (a.up_axis, a.up_sign), a.flip, a.emit,
            &extra, a.dry_run,
        );
    }

    // ── read ─────────────────────────────────────────────────────────────────
    let mut temp: Option<PathBuf> = None;
    let src = if from == "ply" {
        input.clone()
    } else {
        if missing {
            return Err(format!(
                "a .{from} is read through gsbox, which a dry run does not build: {get}"
            ));
        }
        eprintln!("[vground] decode  {from} -> temporary ply (sh 0) for estimation");
        let t = gsbox::decode_for_estimate(&gs, &input, &from)?;
        temp = Some(t.clone());
        t
    };
    let hdr = ply::read_header(&src)?;
    let cloud = ply::sample(&src, &hdr, a.sample)?;
    if let Some(t) = &temp {
        let _ = std::fs::remove_file(t);
    }

    if !cloud.is_splat {
        return Err(format!(
            "{}: no per-splat rotation/scale fields — this looks like a plain \
             point cloud or mesh. vground v1 estimates from splat normals; \
             mesh and point-cloud support is deferred (ADR-0001).",
            input.display()
        ));
    }
    eprintln!(
        "[vground] input   {}  ({} splats, sampled {}, {:.0}% usable normals)",
        input.file_name().unwrap_or_default().to_string_lossy(),
        commas(cloud.total),
        commas(cloud.sampled),
        cloud.flat_frac * 100.0
    );
    if cloud.truncated {
        eprintln!(
            "[vground] warn    the ply payload ends before its header's vertex count — the file \
             is truncated. Estimating on the {} splats that were readable.",
            commas(cloud.sampled)
        );
    }
    if cloud.flat_frac < 0.15 {
        eprintln!(
            "[vground] warn    only {:.0}% of sampled splats are flat enough to carry a \
             normal — the axis estimate is weakly supported",
            cloud.flat_frac * 100.0
        );
    }

    // ── estimate: the unconstrained sweep, always ────────────────────────────
    let ax = estimate::gravity_axis(&cloud.normal, &cloud.nw)?;
    // Both figures are coarse-grid, so the comparison is like-for-like.
    let margin = if ax.coarse_score > 0.0 { 1.0 - ax.runner_up / ax.coarse_score } else { 0.0 };
    eprintln!(
        "[vground] axis    ±[{:+.3}, {:+.3}, {:+.3}]  score {:.4}  runner-up {:.4} \
         (margin {:.0}%)  horizontal {:.0}%",
        ax.up[0], ax.up[1], ax.up[2], ax.score, ax.runner_up, margin * 100.0, ax.horiz_frac * 100.0
    );
    if ax.manhattan {
        let (d, s) = ax.candidates[1];
        eprintln!(
            "[vground] note    a near-orthogonal axis ±[{:+.3}, {:+.3}, {:+.3}] scores {:.4} \
             ({:.0}% of the winner): floor/ceiling and a wall family are competing, as in any \
             box-shaped interior. From geometry alone the winner can be a wall.",
            d[0], d[1], d[2], s, s / ax.coarse_score * 100.0
        );
    }
    if margin < 0.15 {
        eprintln!(
            "[vground] warn    a competing axis scores nearly as well — verify before \
             trusting this{}",
            if ax.manhattan {
                "; a walkthrough's poses (--cameras) or a rough --up-hint settle it"
            } else {
                " (try --dry-run on a second capture of the same site)"
            }
        );
    }

    // ── prior: an explicit hint, else the camera orientations ────────────────
    let mut prior: Option<Prior> = None;
    if let Some(h) = a.up_hint {
        eprintln!(
            "[vground] hint    up ≈ [{:+.3}, {:+.3}, {:+.3}] (--up-hint); refining within {CONE}°",
            h[0], h[1], h[2]
        );
        prior = Some(Prior { dir: h, source: "hint", contrast: 1.0 });
    }

    // The camera sidecar: named, or found beside the input. Everything it
    // yields is gated on the frame check — poses that do not describe this
    // splat must not be allowed to answer for it.
    let mut cams: Option<cameras::Cameras> = None;
    let mut frame: Option<cameras::FrameCheck> = None;
    let mut mode: Option<cameras::UpMode> = None;
    let mut outside = 0.0;
    let mut aerial = false;
    let cam_path = match (&a.cameras, a.no_cameras) {
        (Some(p), _) => Some((p.clone(), String::from("(--cameras)"))),
        (None, true) => None,
        (None, false) => cameras::discover(&input),
    };
    if let Some((cp, how)) = cam_path {
        let loaded = match cameras::load(&cp) {
            Ok(c) => Some(c),
            Err(e) if a.cameras.is_none() => {
                eprintln!("[vground] warn    poses found {how} could not be read: {e}. Continuing without them.");
                None
            }
            Err(e) => return Err(e),
        };
        if let Some(c) = loaded {
            eprintln!(
                "[vground] cameras {} poses ({}) {}: {}",
                commas(c.centres.len()),
                c.source,
                how,
                cameras::tidy(&c.path)
            );
            let check = cameras::frame_check(&c, &cloud.pos);
            if check.has_points {
                eprintln!(
                    "[vground] frame   {:.0}% of {} sparse points land within {:.4} of a splat (random \
                     points: {:.0}%); {:.0}% of camera centres inside the splat's extent — {}",
                    check.near * 100.0,
                    commas(c.points.len()),
                    check.radius,
                    check.baseline * 100.0,
                    check.inside * 100.0,
                    if check.ok { "the poses share the splat's frame" } else { "NOT this splat's frame" }
                );
            } else {
                eprintln!(
                    "[vground] frame   no points3D beside the poses; {:.0}% of camera centres inside the \
                     splat's extent — {}",
                    check.inside * 100.0,
                    if check.ok { "plausibly the splat's frame" } else { "NOT this splat's frame" }
                );
            }
            if !check.ok {
                eprintln!(
                    "[vground] warn    these poses do not describe this splat — a re-run reconstruction, or \
                     a trainer that normalised its world without writing the model back. Ignoring them."
                );
            } else {
                outside = cameras::outside_fraction(&c.centres, &cloud.pos, ax.up);
                aerial = outside > 0.8;
                let m = cameras::up_mode(&c.ups);
                let n = c.centres.len().max(1) as f64;
                eprintln!(
                    "[vground] held    camera-up mode [{:+.3}, {:+.3}, {:+.3}]: {:.0}% of frames within 30°, \
                     {:.0}% opposed (contrast {:.2}); the mean of the ups |{:.2}| points {:.1}° away{}",
                    m.dir[0],
                    m.dir[1],
                    m.dir[2],
                    m.with as f64 / n * 100.0,
                    m.against as f64 / n * 100.0,
                    m.contrast,
                    m.mean_len,
                    if m.mean_len > 1e-9 { angle_deg(m.dir, estimate::norm(m.mean)) } else { 0.0 },
                    match cameras::rig_disagreement(&c.ups, &c.rig) {
                        Some(d) => format!("; the camera ids' mean ups differ by {d:.1}°"),
                        None => String::new(),
                    }
                );
                if aerial {
                    eprintln!(
                        "[vground] aerial  {:.0}% of camera centres sit outside the scene's height range along \
                         the axis: not a walkthrough. Camera orientation says nothing about gravity here; \
                         camera height does.",
                        outside * 100.0
                    );
                } else if prior.is_none() {
                    let enough = m.with >= 5 && m.with as f64 >= 0.05 * n;
                    if m.contrast >= 0.3 && enough {
                        prior = Some(Prior { dir: m.dir, source: "cameras", contrast: m.contrast });
                    } else {
                        eprintln!(
                            "[vground] warn    the camera-up vectors do not agree on a direction (contrast {:.2}, \
                             {} frames in the cluster): no orientation prior. A rig with one lens mounted \
                             upside down looks like this; pass --up-hint if you know the answer.",
                            m.contrast, m.with
                        );
                    }
                } else {
                    eprintln!("[vground] note    --up-hint given; camera orientations are reported, not used");
                }
                mode = Some(m);
            }
            frame = Some(check);
            cams = Some(c);
        }
    } else if a.cameras.is_none() && !a.no_cameras {
        eprintln!(
            "[vground] cameras none found beside the input (looked for transforms.json, sparse/0 and a \
             Spirula config.json up to four levels up)"
        );
    }

    // ── resolve the axis ─────────────────────────────────────────────────────
    let mut up = ax.up;
    let mut prior_used: Option<(Prior, estimate::NearAxis)> = None;
    if let Some(p) = prior {
        let near = estimate::gravity_axis_near(&cloud.normal, &cloud.nw, p.dir, CONE)?;
        let gdiff = line_angle_deg(near.up, ax.up);
        if near.at_boundary {
            eprintln!(
                "[vground] warn    refining the {} prior ran into the edge of its {CONE}° cone ({:.1}°): no \
                 horizontal-surface family lies near it. Falling back to the unconstrained axis — check \
                 the result, or pass --up-hint / --flip.",
                p.source, near.angle_deg
            );
        } else {
            eprintln!(
                "[vground] prior   {}: refined within {CONE}° -> up = [{:+.3}, {:+.3}, {:+.3}]  ({:.1}° from \
                 the prior; score {:.4}, {:.4} at the prior, horizontal {:.0}%; the unconstrained best \
                 {:.4} lies {:.1}° away{})",
                p.source,
                near.up[0],
                near.up[1],
                near.up[2],
                near.angle_deg,
                near.score,
                near.score_at_prior,
                near.horiz_frac * 100.0,
                ax.score,
                gdiff,
                if gdiff > 45.0 { " — a different surface family, the interior ambiguity above" } else { "" }
            );
            up = near.up;
            prior_used = Some((p, near));
        }
    }

    // ── resolve the sign ─────────────────────────────────────────────────────
    // The cues are always computed on the final axis: as the decision when
    // nothing better exists, as a cross-check otherwise.
    let cues = estimate::sign_cues(
        &cloud.pos, &cloud.col, &cloud.area, &cloud.normal, &cloud.nw, up,
    );
    let (cue_vote, cue_conf) = estimate::resolve_sign(&cues);
    let cue_line = format!(
        "(edge {:+.2}  area {:+.2}  horiz {:+.2}  colour {:+.2}  mass {:+.2})",
        cues.edge, cues.area, cues.horiz, cues.colour, cues.mass
    );
    let verdict_word = |v: f64| if v >= 0.0 { "as-estimated" } else { "INVERTED" };
    // `vote` changes units with its source (cue score, cluster contrast, or
    // camera/scene separation), so the JSON records which one produced it.
    let mut vote = cue_vote;
    let mut conf = cue_conf;
    let mut sign_src = "cues";
    let mut sign_method = "cues";
    match &prior_used {
        Some((p, _)) if p.source == "hint" => {
            vote = 1.0;
            conf = 1.0;
            sign_src = "hint";
            sign_method = "hint";
            eprintln!(
                "[vground] sign    from the hint; the geometric cues alone would say {} (confidence {:.2})   {cue_line}",
                verdict_word(cue_vote), cue_conf
            );
        }
        Some((p, _)) => {
            vote = p.contrast;
            conf = p.contrast.min(1.0);
            sign_src = "cameras";
            sign_method = "orientation";
            eprintln!(
                "[vground] sign    from camera orientation (contrast {:.2}); the geometric cues alone would \
                 say {} (confidence {:.2})   {cue_line}",
                p.contrast, verdict_word(cue_vote), cue_conf
            );
        }
        None => {
            eprintln!(
                "[vground] sign    {}  confidence {:.2}   {cue_line}",
                verdict_word(vote), conf
            );
        }
    }

    // Camera height: decisive for an aerial capture, informational otherwise.
    if let (Some(c), Some(f)) = (&cams, &frame) {
        if f.ok {
            let v = cameras::verdict(&c.centres, &cloud.pos, up);
            if aerial && prior_used.is_none() && v.decisive {
                let above = v.sep > 0.0;
                let agrees = above == (vote >= 0.0);
                vote = v.sep;
                conf = 1.0;
                sign_src = "cameras";
                sign_method = "centres";
                eprintln!(
                    "[vground] cameras centres at {:+.3}, scene at {:+.3} along the axis — cameras {} the \
                     scene, so sign is {} ({} the geometric vote)",
                    v.cam_med,
                    v.scene_med,
                    if above { "above" } else { "below" },
                    verdict_word(v.sep),
                    if agrees { "confirming" } else { "OVERRIDING" }
                );
            } else if aerial {
                eprintln!(
                    "[vground] cameras centres sit {} the scene along the axis, which {} the {} sign",
                    if v.sep > 0.0 { "above" } else { "below" },
                    if v.sep > 0.0 { "agrees with" } else { "CONTRADICTS" },
                    sign_src
                );
            } else {
                eprintln!(
                    "[vground] cameras centres sit inside the scene ({:.0}% outside its height range): a \
                     walkthrough, so camera height says nothing about the sign",
                    outside * 100.0
                );
            }
        }
    }

    if sign_src == "cues" && conf < 0.35 {
        eprintln!(
            "[vground] warn    sign is a close call. If the result is upside down, \
             re-run with --flip{}",
            if cams.is_none() { " (or pass --cameras)" } else { "" }
        );
    }

    if vote < 0.0 && prior_used.is_none() {
        up = [-up[0], -up[1], -up[2]];
    }
    if a.flip {
        up = [-up[0], -up[1], -up[2]];
        eprintln!("[vground] flip    --flip: using the opposite direction");
    }

    // ── rotate ───────────────────────────────────────────────────────────────
    let mut target = [0.0; 3];
    target[a.up_axis] = a.up_sign;
    let label = axis_label(a.up_axis, a.up_sign);
    let r = gsbox::rodrigues(up, target);
    let (rx, ry, rz) = gsbox::euler_zyx(r);
    let angle = (((r[0][0] + r[1][1] + r[2][2]) - 1.0) / 2.0)
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    // Prints the RESOLVED up (sign applied), not the unsigned axis above, and
    // at the same precision gsbox is actually invoked with, so the line is a
    // faithful reproduction of the command that ran.
    eprintln!(
        "[vground] rotate  up = [{:+.3}, {:+.3}, {:+.3}]   {angle:.2}° to {label}-up   ->  \
         -rx {rx:.6} -ry {ry:.6} -rz {rz:.6}",
        up[0], up[1], up[2]
    );

    if a.emit {
        let cands: Vec<String> = ax
            .candidates
            .iter()
            .map(|(d, s)| format!("[{:.9},{:.9},{:.9},{:.9}]", d[0], d[1], d[2], s))
            .collect();
        let prior_json = match &prior_used {
            Some((p, n)) => format!(
                "{{\"source\":\"{}\",\"dir\":[{:.9},{:.9},{:.9}],\"refined_deg\":{:.6},\"contrast\":{:.6}}}",
                p.source, p.dir[0], p.dir[1], p.dir[2], n.angle_deg, p.contrast
            ),
            None => "null".into(),
        };
        let cams_json = match (&cams, &frame) {
            (Some(c), Some(f)) => format!(
                "{{\"path\":{},\"poses\":{},\"frame_ok\":{},\"near\":{:.6},\"baseline\":{:.6},\
                 \"inside\":{:.6},\"outside\":{:.6},\"aerial\":{},\"mode\":{}}}",
                json_str(&cameras::tidy(&c.path)),
                c.centres.len(),
                f.ok,
                f.near,
                f.baseline,
                f.inside,
                outside,
                aerial,
                match &mode {
                    Some(m) => format!(
                        "{{\"dir\":[{:.9},{:.9},{:.9}],\"contrast\":{:.6},\"mean_len\":{:.6}}}",
                        m.dir[0], m.dir[1], m.dir[2], m.contrast, m.mean_len
                    ),
                    None => "null".into(),
                }
            ),
            _ => "null".into(),
        };
        println!(
            "{{\"input\":{},\"output\":{},\"up\":[{:.9},{:.9},{:.9}],\
\"up_axis\":\"{}\",\"angle_deg\":{:.6},\
\"rotation\":[[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}]],\
\"euler_deg\":{{\"rx\":{:.6},\"ry\":{:.6},\"rz\":{:.6},\"order\":\"R = Rz*Ry*Rx\"}},\
\"score\":{:.9},\"runner_up\":{:.9},\"margin\":{:.6},\"horiz_frac\":{:.6},\
\"candidates\":[{}],\"manhattan\":{},\"prior\":{},\"cameras\":{},\
\"sign\":{{\"source\":\"{}\",\"method\":\"{}\",\"vote\":{:.6},\"confidence\":{:.6},\"edge\":{:.6},\
\"area\":{:.6},\"horiz\":{:.6},\"colour\":{:.6},\"mass\":{:.6}}}}}",
            json_str(&input.to_string_lossy()),
            json_str(&output.to_string_lossy()),
            up[0], up[1], up[2],
            label,
            angle,
            r[0][0], r[0][1], r[0][2],
            r[1][0], r[1][1], r[1][2],
            r[2][0], r[2][1], r[2][2],
            rx, ry, rz,
            ax.score, ax.runner_up, margin, ax.horiz_frac,
            cands.join(","), ax.manhattan, prior_json, cams_json,
            sign_src, sign_method, vote, conf,
            cues.edge, cues.area, cues.horiz, cues.colour, cues.mass
        );
    }

    finish(&gs, &sub, &input, &output, &to, Some((rx, ry, rz)), &extra, a.dry_run)
}

/// `--assume-up`: the caller states the input's up direction outright. No
/// splat is read, no camera is consulted, nothing is estimated — the rotation
/// is the shortest one from that direction to the target. For a coordinate
/// axis that is an exact 90° or 180° turn: the right tool for "this trainer
/// always writes Z-up", the wrong one for a scene that is merely roughly
/// level. A vector is for reusing an estimate made on another model in the
/// same frame (a sibling training run, a cropped copy).
#[allow(clippy::too_many_arguments)]
fn run_assumed(
    gs: &str,
    input: &Path,
    output: &Path,
    sub: &str,
    to: &str,
    assumed: [f64; 3],
    (ti, tsign): (usize, f64),
    flip: bool,
    emit: bool,
    extra: &[String],
    dry_run: bool,
) -> Result<(), String> {
    let mut up = assumed;
    let is_axis = up.iter().filter(|c| c.abs() == 1.0).count() == 1;
    eprintln!(
        "[vground] assume  up = [{:+.3}, {:+.3}, {:+.3}] in the input's frame (--assume-up): no \
         estimate, no cameras — {}, only as right as that claim",
        up[0],
        up[1],
        up[2],
        if is_axis { "an exact axis remap" } else { "a stated direction" }
    );
    if flip {
        up = [-up[0], -up[1], -up[2]];
        eprintln!("[vground] flip    --flip: using the opposite direction");
    }
    let mut target = [0.0; 3];
    target[ti] = tsign;
    let label = axis_label(ti, tsign);
    let r = gsbox::rodrigues(up, target);
    let (rx, ry, rz) = gsbox::euler_zyx(r);
    let angle = (((r[0][0] + r[1][1] + r[2][2]) - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
    eprintln!(
        "[vground] rotate  up = [{:+.3}, {:+.3}, {:+.3}]   {angle:.2}° to {label}-up   ->  \
         -rx {rx:.6} -ry {ry:.6} -rz {rz:.6}",
        up[0], up[1], up[2]
    );
    if emit {
        // The estimate's fields (score, margin, candidates, manhattan, prior,
        // cameras) are absent rather than faked: nothing was estimated.
        println!(
            "{{\"input\":{},\"output\":{},\"assumed\":true,\"up\":[{:.9},{:.9},{:.9}],\
\"up_axis\":\"{}\",\"angle_deg\":{:.6},\
\"rotation\":[[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}]],\
\"euler_deg\":{{\"rx\":{:.6},\"ry\":{:.6},\"rz\":{:.6},\"order\":\"R = Rz*Ry*Rx\"}},\
\"sign\":{{\"source\":\"assumed\",\"method\":\"assumed\",\"flip\":{}}}}}",
            json_str(&input.to_string_lossy()),
            json_str(&output.to_string_lossy()),
            up[0], up[1], up[2],
            label,
            angle,
            r[0][0], r[0][1], r[0][2],
            r[1][0], r[1][1], r[1][2],
            r[2][0], r[2][1], r[2][2],
            rx, ry, rz,
            flip
        );
    }
    finish(gs, sub, input, output, to, Some((rx, ry, rz)), extra, dry_run)
}

/// The shared tail: the requantisation note, the dry-run stop, the gsbox write.
/// `rot` is `None` for a conversion, which passes gsbox no rotation at all.
#[allow(clippy::too_many_arguments)]
fn finish(
    gs: &str,
    sub: &str,
    input: &Path,
    output: &Path,
    to: &str,
    rot: Option<(f64, f64, f64)>,
    extra: &[String],
    dry_run: bool,
) -> Result<(), String> {
    // Measured, not assumed (ADR-0001 Validation): gsbox round-trips through
    // its 8-bit splat model, so even an identity pass requantises rotation,
    // colour, opacity and SH. For spz/sog/splat that loss is inherent to the
    // container. For ply it is not, and a float32 master silently becoming
    // 8-bit is exactly the kind of thing that should never be silent.
    //
    // Printed before the dry-run return so a dry run shows every consequence
    // the real run would have.
    if to == "ply" {
        eprintln!(
            "[vground] note    gsbox re-encodes via its 8-bit splat model: splat orientation \
             shifts ~0.9° median, colour/opacity/SH quantise to 8 bits. Positions and scales \
             are exact. Keep the original as the master."
        );
    }

    if dry_run {
        eprintln!("[vground] dry-run nothing written");
        return Ok(());
    }

    let mut args = vec![
        sub.to_string(),
        "-i".into(),
        input.to_string_lossy().into_owned(),
        "-o".into(),
        output.to_string_lossy().into_owned(),
    ];
    if let Some((rx, ry, rz)) = rot {
        args.extend(["-rx".into(), format!("{rx:.6}"), "-ry".into(), format!("{ry:.6}"), "-rz".into(), format!("{rz:.6}")]);
    }
    args.extend(extra.iter().cloned());
    gsbox::run(gs, &args)?;
    // gsbox can exit 0 having written nothing (a bad output folder, a full
    // disk caught late). A success that left no file is a failure.
    match std::fs::metadata(output) {
        Ok(m) if m.len() > 0 => {}
        _ => return Err(format!("gsbox reported success but {} is missing or empty", output.display())),
    }
    eprintln!(
        "[vground] wrote   {}  (gsbox {sub})",
        output.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(())
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Would writing to `out` clobber `input`?
///
/// A plain `PathBuf` comparison is not enough, and the difference is
/// destructive rather than cosmetic: Rust compares path components byte-wise
/// and case-sensitively, while NTFS is case-insensitive. So `-o QUARRY.ply`
/// against `quarry.ply`, or a relative `-o` against an absolute input, both
/// slip past `==` and hand gsbox the same file as `-i` and `-o` — silently
/// destroying the original.
///
/// The output usually does not exist yet, so canonicalise its *parent* and
/// compare that plus the file name. Falls back to the literal comparison when
/// a path cannot be resolved, which is no worse than before.
fn same_file(input: &Path, out: &Path) -> bool {
    let norm = |p: &Path| -> Option<(PathBuf, std::ffi::OsString)> {
        let parent = match p.parent() {
            Some(q) if !q.as_os_str().is_empty() => q,
            _ => Path::new("."),
        };
        Some((
            std::fs::canonicalize(parent).ok()?,
            p.file_name()?.to_os_string(),
        ))
    };
    match (norm(input), norm(out)) {
        (Some((da, na)), Some((db, nb))) => {
            let names_eq = if cfg!(windows) {
                na.to_string_lossy().eq_ignore_ascii_case(&nb.to_string_lossy())
            } else {
                na == nb
            };
            da == db && names_eq
        }
        _ => input == out,
    }
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn commas(n: usize) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push(',');
        }
        o.push(c);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes_parse_with_and_without_sign() {
        assert_eq!(parse_axis("y"), Some((1, 1.0)));
        assert_eq!(parse_axis("-y"), Some((1, -1.0)));
        assert_eq!(parse_axis("+Z"), Some((2, 1.0)));
        assert_eq!(parse_axis(" -x "), Some((0, -1.0)));
        assert_eq!(parse_axis("w"), None);
        assert_eq!(parse_axis("-"), None);
        assert_eq!(parse_axis(""), None);
    }

    #[test]
    fn hints_accept_axis_names_and_vectors() {
        assert_eq!(parse_hint("-y").unwrap(), [0.0, -1.0, 0.0]);
        let v = parse_hint("0.03, 0.73, 0.68").unwrap();
        assert!((estimate::dot(v, v) - 1.0).abs() < 1e-12);
        assert!(v[1] > 0.7);
        assert!(parse_hint("0,0,0").is_err());
        assert!(parse_hint("1,2").is_err());
        assert!(parse_hint("a,b,c").is_err());
    }

    #[test]
    fn axis_labels_carry_the_sign() {
        assert_eq!(axis_label(1, 1.0), "y");
        assert_eq!(axis_label(1, -1.0), "-y");
        assert_eq!(axis_label(2, 1.0), "z");
    }
}
