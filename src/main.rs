//! vground — estimate gravity from a 3D model or splat and write it upright.
//!
//! stdout is the answer (the matrix, with --emit-matrix); stderr is diagnostics.
//! Same convention as vfold: never parse stderr for the result.

mod cameras;
mod estimate;
mod gsbox;
mod ply;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
vground 0.1.0 — put a 3D model or splat upright

USAGE
  vground <input> [options]

  Writes <input_stem>_upright_vground.<ext> beside the input.

OPTIONS
  -o, --output <file>   output path (default: alongside the input)
      --to <ext>        output format: ply|splat|spx|spz|sog|glb (default: same as input)
      --up-axis <y|z>   which axis 'up' means (default: y — glTF, three.js)
                        use z for CloudCompare / QGIS / Blender
      --cameras <path>  transforms.json, COLMAP images.bin/.txt, or a sparse dir.
                        Settles the up/down sign when the capture's poses exist.
      --flip            invert the estimated up direction
      --dry-run         estimate and report, write nothing
      --emit-matrix     print the rotation as JSON on stdout
      --sample <n>      splats to sample for estimation (default: 400000)
      --gsbox <path>    path to the gsbox binary
      --selftest        verify gsbox's rotation convention, then exit
  -h, --help            this

NOTES
  vground writes no model files itself — it estimates the rotation and hands it
  to gsbox, which rotates positions, splat quaternions and SH bands correctly.
  Run --selftest after upgrading gsbox.
";

fn main() -> ExitCode {
    match run() {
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
    flip: bool,
    dry_run: bool,
    emit: bool,
    sample: usize,
    gsbox: Option<String>,
    cameras: Option<PathBuf>,
    selftest: bool,
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        input: None,
        output: None,
        to: None,
        up_axis: 1,
        flip: false,
        dry_run: false,
        emit: false,
        sample: 400_000,
        gsbox: None,
        cameras: None,
        selftest: false,
    };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let next = |i: usize, what: &str| -> Result<String, String> {
            argv.get(i + 1).cloned().ok_or_else(|| format!("{what} needs a value"))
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
                a.up_axis = match next(i, "--up-axis")?.to_lowercase().as_str() {
                    "y" => 1,
                    "z" => 2,
                    other => return Err(format!("--up-axis must be y or z, got `{other}`")),
                };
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
            "--flip" => a.flip = true,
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
    Ok(a)
}

const SUFFIX: &str = "_upright_vground";

fn run() -> Result<(), String> {
    let a = parse()?;
    let gs = gsbox::find(a.gsbox.as_deref())?;

    if a.selftest {
        eprintln!("[vground] gsbox   {gs}");
        eprintln!("[vground] ok      {}", gsbox::selftest(&gs)?);
        return Ok(());
    }

    let input = a.input.ok_or_else(|| "no input file (try --help)".to_string())?;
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
    if stem.ends_with(SUFFIX) {
        return Err(format!(
            "{} is already a vground output; refusing to rotate it twice",
            input.display()
        ));
    }

    let to = a.to.clone().unwrap_or_else(|| from.clone());
    let sub = gsbox::subcommand(&from, &to)?;
    let output = a.output.clone().unwrap_or_else(|| {
        input.with_file_name(format!("{stem}{SUFFIX}.{to}"))
    });
    if output == input {
        return Err("output would overwrite the input".into());
    }

    // ── read ─────────────────────────────────────────────────────────────────
    let mut temp: Option<PathBuf> = None;
    let src = if from == "ply" {
        input.clone()
    } else {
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
    if cloud.flat_frac < 0.15 {
        eprintln!(
            "[vground] warn    only {:.0}% of sampled splats are flat enough to carry a \
             normal — the axis estimate is weakly supported",
            cloud.flat_frac * 100.0
        );
    }

    // ── estimate ─────────────────────────────────────────────────────────────
    let ax = estimate::gravity_axis(&cloud.normal, &cloud.nw)?;
    let margin = if ax.score > 0.0 { 1.0 - ax.runner_up / ax.score } else { 0.0 };
    eprintln!(
        "[vground] axis    [{:+.3}, {:+.3}, {:+.3}]  score {:.4}  runner-up {:.4} \
         (margin {:.0}%)  horizontal {:.0}%",
        ax.up[0], ax.up[1], ax.up[2], ax.score, ax.runner_up, margin * 100.0, ax.horiz_frac * 100.0
    );
    if margin < 0.15 {
        eprintln!(
            "[vground] warn    a competing axis scores nearly as well — verify before \
             trusting this (try --dry-run on a second capture of the same site)"
        );
    }

    let cues = estimate::sign_cues(
        &cloud.pos, &cloud.col, &cloud.area, &cloud.normal, &cloud.nw, ax.up,
    );
    let (mut vote, mut conf) = estimate::resolve_sign(&cues);
    eprintln!(
        "[vground] sign    {}  confidence {:.2}   \
         (edge {:+.2}  area {:+.2}  horiz {:+.2}  colour {:+.2}  mass {:+.2})",
        if vote >= 0.0 { "as-estimated" } else { "INVERTED" },
        conf, cues.edge, cues.area, cues.horiz, cues.colour, cues.mass
    );

    // Poses, when offered, outrank every geometric cue: "are the camera centres
    // above the scene?" is one unambiguous test where the cues are five
    // ambiguous ones. It is not made the default because a splat handed to you
    // by someone else rarely arrives with its poses.
    if let Some(cp) = &a.cameras {
        let cams = cameras::load(cp)?;
        let v = cameras::verdict(&cams.centres, &cloud.pos, ax.up);
        if v.decisive {
            let agrees = (v.sep > 0.0) == (vote >= 0.0);
            vote = v.sep;
            conf = 1.0;
            eprintln!(
                "[vground] cameras {} poses ({}): centres at {:+.3}, scene at {:+.3} along the \
                 axis — cameras {} the scene, so sign is {} ({} the geometric vote)",
                cams.centres.len(),
                cams.source,
                v.cam_med,
                v.scene_med,
                if v.sep > 0.0 { "above" } else { "below" },
                if v.sep >= 0.0 { "as-estimated" } else { "INVERTED" },
                if agrees { "confirming" } else { "OVERRIDING" }
            );
        } else {
            eprintln!(
                "[vground] cameras {} poses ({}): centres sit inside the scene \
                 (separation {:.1}% of extent) — indecisive, keeping the geometric vote",
                cams.centres.len(),
                cams.source,
                v.sep * 100.0
            );
        }
    }

    if conf < 0.35 {
        eprintln!(
            "[vground] warn    sign is a close call. If the result is upside down, \
             re-run with --flip{}",
            if a.cameras.is_none() { " (or pass --cameras)" } else { "" }
        );
    }

    let mut up = ax.up;
    if vote < 0.0 {
        up = [-up[0], -up[1], -up[2]];
    }
    if a.flip {
        up = [-up[0], -up[1], -up[2]];
        eprintln!("[vground] flip    --flip: using the opposite direction");
    }

    // ── rotate ───────────────────────────────────────────────────────────────
    let mut target = [0.0; 3];
    target[a.up_axis] = 1.0;
    let r = gsbox::rodrigues(up, target);
    let (rx, ry, rz) = gsbox::euler_zyx(r);
    let angle = (((r[0][0] + r[1][1] + r[2][2]) - 1.0) / 2.0)
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    eprintln!(
        "[vground] rotate  {angle:.2}° to {}-up   ->  -rx {rx:.4} -ry {ry:.4} -rz {rz:.4}",
        ["x", "y", "z"][a.up_axis]
    );

    if a.emit {
        println!(
            "{{\"input\":{},\"output\":{},\"up\":[{:.9},{:.9},{:.9}],\
\"up_axis\":\"{}\",\"angle_deg\":{:.6},\
\"rotation\":[[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}],[{:.9},{:.9},{:.9}]],\
\"euler_deg\":{{\"rx\":{:.6},\"ry\":{:.6},\"rz\":{:.6},\"order\":\"R = Rz*Ry*Rx\"}},\
\"score\":{:.9},\"runner_up\":{:.9},\"margin\":{:.6},\"horiz_frac\":{:.6},\
\"sign\":{{\"vote\":{:.6},\"confidence\":{:.6},\"edge\":{:.6},\"area\":{:.6},\
\"horiz\":{:.6},\"colour\":{:.6},\"mass\":{:.6}}}}}",
            json_str(&input.to_string_lossy()),
            json_str(&output.to_string_lossy()),
            up[0], up[1], up[2],
            ["x", "y", "z"][a.up_axis],
            angle,
            r[0][0], r[0][1], r[0][2],
            r[1][0], r[1][1], r[1][2],
            r[2][0], r[2][1], r[2][2],
            rx, ry, rz,
            ax.score, ax.runner_up, margin, ax.horiz_frac,
            vote, conf, cues.edge, cues.area, cues.horiz, cues.colour, cues.mass
        );
    }

    if a.dry_run {
        eprintln!("[vground] dry-run nothing written");
        return Ok(());
    }

    // Measured, not assumed (ADR-0001 Validation): gsbox round-trips through
    // its 8-bit splat model, so even an identity pass requantises rotation,
    // colour, opacity and SH. For spz/sog/splat that loss is inherent to the
    // container. For ply it is not, and a float32 master silently becoming
    // 8-bit is exactly the kind of thing that should never be silent.
    if to == "ply" {
        eprintln!(
            "[vground] note    gsbox re-encodes via its 8-bit splat model: splat orientation \
             shifts ~0.9° median, colour/opacity/SH quantise to 8 bits. Positions and scales \
             are exact. Keep the original as the master."
        );
    }

    // ── apply ────────────────────────────────────────────────────────────────
    gsbox::run(
        &gs,
        &[
            sub.clone(),
            "-i".into(),
            input.to_string_lossy().into_owned(),
            "-o".into(),
            output.to_string_lossy().into_owned(),
            "-rx".into(),
            format!("{rx:.6}"),
            "-ry".into(),
            format!("{ry:.6}"),
            "-rz".into(),
            format!("{rz:.6}"),
        ],
    )?;
    eprintln!(
        "[vground] wrote   {}  (gsbox {sub})",
        output.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(())
}

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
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
