//! vground-drop — drag splats onto it, pick a viewer, get upright copies.
//!
//! A front-end for people, not pipelines. It never writes a model itself: every
//! estimate and every write is a `vground` run (the exe beside this one or,
//! where this one was copied alone, this one again: it carries the same code),
//! and every decision here is read from that run's `--emit-matrix` JSON on stdout.
//! So the guards that matter — never overwrite the input, never rotate an
//! output twice, the gsbox convention — live in exactly one place.
//!
//! It is one window for a whole sitting: files → what to do → format → plan →
//! write, and from the plan or the end of a batch the user can go back a step,
//! retry what failed, or start on new files. Nothing but `q` (or a fatal
//! start-up error) ends it. `--yes`, `--dry-run` and a piped stdin keep the
//! old one-pass behaviour, because a script must not sit at a prompt.
//!
//! A batch either puts files upright or only converts them (`vground
//! --convert`). A conversion is never named `_vground`: that mark means
//! "already rotated" and is what stops a second rotation.
//!
//! Two ways to turn a file, and the table says which one each file gets:
//!
//!   auto   vground estimates the floor (camera poses found beside the file
//!          settle the up/down sign). Levels a tilted scene. Only offered as
//!          the default when the estimate passes AGENTS.md §4's gate.
//!   reuse  another file in the batch shares this one's camera poses and its
//!          estimate passed: same verified frame, so its floor is borrowed.
//!   fixed  "this file is Z-up" → an exact 90°/180° axis remap. The rotation
//!          is exact; the claim behind it is an assumption — the camera-up
//!          mode or Spirula's convention when the tool proposes it, which is
//!          why `--yes` never writes a FIXED it guessed.

use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const USAGE: &str = "\
vground-drop — put splats upright for the viewer you are about to open,
               or just convert them to another format

USAGE
  Drag splat files or folders onto vground-drop.exe (or a shortcut to it),
  or run it and drag them into the window. The window stays open: when a
  batch is done you can retry what failed, redo the same files for another
  viewer or format, or drop the next batch.

  vground-drop [files or folders…] [options]

OPTIONS
  -t, --target <v>   supersplat | yup | zup   (default: ask; remembers the last)
  -c, --convert      change the format only; orientation is left alone.
                     Needs --format. Writes <name>.<ext> beside each input.
  -f, --format <f>   same | ply | sog | spz | spz3 | spz2 | spx | splat | glb
                     (default: ask; same as the input under --yes).
                     spz is gsbox's newest container (v4); spz3 is the older
                     gzip one more viewers read. sog, spz, spx and splat are
                     lossy. glb is KHR_gaussian_splatting, about ply-sized.
      --yes          write the recommended plan without asking (needs
                     --target or --convert). AUTO and REUSE rows are written;
                     a FIXED axis the tool guessed is skipped, never written
                     unseen, and a conversion never replaces an existing file.
      --dry-run      show the plan, write nothing (and build no gsbox)
      --fetch        find gsbox, or build it if missing, and copy it beside this
                     program (where that folder can be written to), then exit:
                     the folder can then be copied to a machine with no network
      --no-fetch     if gsbox cannot be found, fail instead of building it
                     (also: V_NO_FETCH=1)
  -h, --help         this

Upright copies are written as <name>_<target>_vground.<ext> beside each input.
Originals are never touched. For SuperSplat the file name is kept to 100
characters (its limit) by trimming the front of the name. Folders are searched
up to four levels deep for .ply .splat .spx .spz .sog .ksplat .glb; already
upright (_vground) files are skipped unless you are only converting.
";

/// A viewer family and the up axis it wants.
struct Target {
    id: &'static str,
    name: &'static str,
    axis: &'static str,
    who: &'static str,
    /// Longest file name (with extension) the viewer accepts, if it has a cap.
    max_name: Option<usize>,
}

const TARGETS: [Target; 3] = [
    Target {
        id: "supersplat",
        name: "SuperSplat",
        axis: "-y",
        who: "also PlayCanvas and most 3DGS .ply viewers, which read ply as Y-down",
        max_name: Some(100),
    },
    Target { id: "yup", name: "Y-up", axis: "y", who: "glTF, three.js, dvlt", max_name: None },
    Target { id: "zup", name: "Z-up", axis: "z", who: "Blender, CloudCompare, QGIS", max_name: None },
];

const EXTS: [&str; 7] = ["ply", "splat", "spx", "spz", "sog", "ksplat", "glb"];
/// Every vground output name ends with this; mirrors `MARK` in lib.rs.
const MARK: &str = "_vground";
/// Below this, rewriting the file costs 8-bit requantisation and buys nothing.
const NOTHING_TO_DO_DEG: f64 = 1.0;
/// conhost pastes a dropped path through a MAX_PATH buffer: anything longer
/// arrives cut at 259 characters, closing quote and all.
const DROP_CUT: usize = 255;

/// What the batch does to each file.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Rotate to this viewer's up axis (an index into `TARGETS`).
    Upright(usize),
    /// Change the container only.
    Convert,
}

impl Mode {
    fn target(self) -> Option<&'static Target> {
        match self {
            Mode::Upright(t) => Some(&TARGETS[t]),
            Mode::Convert => None,
        }
    }
    fn id(self) -> &'static str {
        self.target().map_or("convert", |t| t.id)
    }
}

/// An output container. `ext: None` keeps each input's own format.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Fmt {
    ext: Option<&'static str>,
    /// gsbox `-ov`; `None` lets gsbox write its newest.
    version: Option<u32>,
}

impl Fmt {
    /// The version worth putting in a file name: not SOG v2, which is what
    /// `sog` means here, so `scan.sog` rather than `scan_v2.sog`.
    fn name_version(self) -> Option<u32> {
        self.version.filter(|&v| !(self.ext == Some("sog") && v == 2))
    }

    fn words(self) -> String {
        match (self.ext, self.version) {
            (None, _) => "each file's own format".into(),
            (Some(e), Some(v)) => format!("{e} v{v}"),
            (Some(e), None) => e.to_string(),
        }
    }
}

/// Where a step of the conversation goes next.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Flow {
    /// Same files, ask the viewer / format again.
    Back,
    /// Start over with new files.
    Menu,
    Quit,
}

/// A menu answer: a value, or a way out.
enum Pick<T> {
    Got(T),
    Go(Flow),
}

/// The first argument that makes this exe behave as vground. Private: it is
/// how the program calls itself, not an option for people.
const AS_VGROUND: &str = "--as-vground";

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    if argv.next().as_deref() == Some(AS_VGROUND) {
        return vground::cli(argv.collect(), "vground-drop --fetch");
    }
    let ui = Ui::init();
    // A double-clicked exe that panics takes its window, and the reason, with
    // it. Catch it so the pause below still happens.
    let code = match std::panic::catch_unwind(|| run(&ui)) {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => {
            println!("\n{}", ui.red(&format!("error: {e}")));
            pause_if_owned(&ui);
            1
        }
        Err(_) => {
            println!("\n{}", ui.red("vground-drop hit an internal error (details above). Nothing was left half-written under a real name."));
            pause_if_owned(&ui);
            2
        }
    };
    std::process::exit(code);
}

/// Double-clicked or drag-dropped: Windows made a console just for us and will
/// close it the instant we exit, taking the report with it.
fn pause_if_owned(ui: &Ui) {
    if ui.owns_console && io::stdin().is_terminal() {
        print!("\nPress Enter to close.");
        let _ = io::stdout().flush();
        let _ = io::stdin().lock().read_line(&mut String::new());
    }
}

struct Opts {
    inputs: Vec<PathBuf>,
    mode: Option<Mode>,
    format: Option<Fmt>,
    yes: bool,
    dry_run: bool,
    fetch: bool,
}

fn parse_args() -> Result<Opts, String> {
    let mut o = Opts { inputs: vec![], mode: None, format: None, yes: false, dry_run: false, fetch: false };
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "-t" | "--target" => {
                let v = argv.get(i + 1).ok_or("--target needs a value")?;
                let t = target_from(v)
                    .ok_or_else(|| format!("--target must be supersplat, yup or zup, got `{v}`"))?;
                if o.mode == Some(Mode::Convert) {
                    return Err("--target and --convert conflict: a conversion does not rotate".into());
                }
                o.mode = Some(Mode::Upright(t));
                i += 1;
            }
            "-c" | "--convert" => {
                if matches!(o.mode, Some(Mode::Upright(_))) {
                    return Err("--target and --convert conflict: a conversion does not rotate".into());
                }
                o.mode = Some(Mode::Convert);
            }
            "-f" | "--format" => {
                let v = argv.get(i + 1).ok_or("--format needs a value")?;
                o.format = Some(format_from(v).ok_or_else(|| {
                    format!("--format must be same, ply, sog, spz, spz3, spz2, spx, splat or glb, got `{v}`")
                })?);
                i += 1;
            }
            "--yes" => o.yes = true,
            "--dry-run" => o.dry_run = true,
            "--fetch" => o.fetch = true,
            // For this program's own vground runs, which inherit it.
            "--no-fetch" => std::env::set_var("V_NO_FETCH", "1"),
            s if s.starts_with("--") => return Err(format!("unknown option `{s}` (try --help)")),
            s => o.inputs.push(PathBuf::from(s)),
        }
        i += 1;
    }
    Ok(o)
}

/// A format by name, as `--format` and the menu both accept it.
fn format_from(s: &str) -> Option<Fmt> {
    let f = |ext, version| Some(Fmt { ext: Some(ext), version });
    match s.trim().trim_start_matches('.').to_lowercase().as_str() {
        "same" | "keep" => Some(Fmt::default()),
        "ply" => f("ply", None),
        // Plain `sog` is v2 on purpose: gsbox v4.10 made v3 its default, and
        // v2 is what every SOG reader so far understands.
        "sog" | "sog2" | "sogv2" => f("sog", Some(2)),
        "sog3" | "sogv3" => f("sog", Some(3)),
        "spz" | "spz4" | "spzv4" => f("spz", None),
        "spz3" | "spzv3" => f("spz", Some(3)),
        "spz2" | "spzv2" => f("spz", Some(2)),
        "spx" => f("spx", None),
        "splat" => f("splat", None),
        "glb" | "gltf" => f("glb", None),
        _ => None,
    }
}

/// The format menu, in the order it is numbered.
const FORMAT_MENU: [(&str, &str, &str); 9] = [
    ("same", "keep", "each file stays in its own format (a .ply stays .ply: biggest, least loss)"),
    ("sog", "SOG v2", "PlayCanvas / SuperSplat compressed, roughly 15-20x smaller, lossy"),
    ("spz3", "SPZ v3", "Niantic compressed, roughly 10x smaller, lossy; the version most viewers read"),
    ("spz", "SPZ v4", "the newest SPZ container, slightly smaller; older viewers may not read it yet"),
    ("glb", "GLB", "glTF with KHR_gaussian_splatting; about the size of the ply"),
    ("ply", "PLY", "standard 3DGS ply"),
    ("spx", "SPX", "Reall3dViewer compressed, lossy"),
    ("splat", "splat", "antimatter15 .splat: no view-dependent colour, lossy"),
    ("sog3", "SOG v3", "the newer SOG; needs gsbox 4.10+, and a viewer that reads v3"),
];

fn target_from(s: &str) -> Option<usize> {
    match s.trim().to_lowercase().as_str() {
        "1" | "supersplat" | "ss" | "playcanvas" | "-y" => Some(0),
        "2" | "yup" | "y-up" | "y" | "gltf" | "threejs" => Some(1),
        "3" | "zup" | "z-up" | "z" | "blender" | "cloudcompare" => Some(2),
        _ => None,
    }
}

fn mode_from(s: &str) -> Option<Mode> {
    match s.trim().to_lowercase().as_str() {
        "4" | "c" | "convert" => Some(Mode::Convert),
        other => target_from(other).map(Mode::Upright),
    }
}

/// The whole conversation. Returns the process exit code.
///
/// With `--yes`, `--dry-run` or no terminal it is one pass and out, as a
/// script expects. Otherwise it is a loop in one window: files → what to do →
/// format → plan → write → and back to whichever of those the user asks for.
fn run(ui: &Ui) -> Result<i32, String> {
    let mut o = parse_args()?;
    let scripted = o.yes || o.dry_run || !has_person();
    if o.yes && o.mode.is_none() {
        // A remembered interactive choice is not a decision a script made.
        return Err("--yes needs --target supersplat|yup|zup, or --convert".into());
    }
    if o.mode == Some(Mode::Convert) && scripted && o.format.is_none_or(|f| f.ext.is_none()) {
        return Err("--convert needs --format (ply, sog, spz, spz3, spx, splat, glb)".into());
    }
    let vground = find_vground(o.fetch)?;
    let get = if o.fetch { "--fetch" } else { "--ensure-gsbox" };
    ensure_gsbox(ui, &vground, get, scripted || o.fetch, o.dry_run && !o.fetch)?;
    if o.fetch {
        println!("gsbox is in place: nothing more is needed");
        return Ok(0);
    }
    println!("{}", ui.bold("vground-drop — upright or convert splats for your viewer"));

    let mut pending = std::mem::take(&mut o.inputs);
    let mut unresolved = 0usize;
    // What this drop's jobs have written so far. Going "back" re-reads the
    // dropped folders, and without this the `scan.sog` just made from
    // `scan.ply` would come back as a second input.
    let mut made: Vec<PathBuf> = Vec::new();
    'batch: loop {
        made.clear();
        // ── files ────────────────────────────────────────────────────────────
        let raw = if !pending.is_empty() {
            std::mem::take(&mut pending)
        } else if scripted {
            return Err("no files given (try --help)".into());
        } else {
            match ask_for_drops(ui) {
                Some(v) => v,
                None => break 'batch,
            }
        };
        // What the files are searched for depends on the job (a conversion
        // may take a _vground file, an upright run may not), so the raw drops
        // are kept and expanded once the job is known.
        'job: loop {
            // ── what to do ───────────────────────────────────────────────────
            let mode = match o.mode.take() {
                Some(m) => m,
                None => match ask_mode(ui, load_last_mode().unwrap_or(Mode::Upright(0))) {
                    Pick::Got(m) => m,
                    Pick::Go(Flow::Quit) => break 'batch,
                    Pick::Go(_) => continue 'batch,
                },
            };
            let mut files = expand(&raw, ui, mode);
            files.retain(|f| !made.iter().any(|m| m.to_string_lossy().eq_ignore_ascii_case(&f.to_string_lossy())));
            if files.is_empty() {
                let msg = "no splat files found there (.ply .splat .spx .spz .sog .ksplat .glb)";
                if scripted {
                    return Err(msg.into());
                }
                println!("\n{}", ui.yellow(msg));
                continue 'batch;
            }
            save_last_mode(mode);
            // ── format ───────────────────────────────────────────────────────
            let fmt = match o.format.take() {
                Some(f) => f,
                None if scripted => Fmt::default(),
                None => match ask_format(ui, mode) {
                    Pick::Got(f) => f,
                    Pick::Go(Flow::Quit) => break 'batch,
                    Pick::Go(Flow::Menu) => continue 'batch,
                    Pick::Go(Flow::Back) => continue 'job,
                },
            };
            let (flow, failed) = run_job(ui, &vground, &o, &files, mode, fmt, &mut made);
            unresolved = failed;
            if scripted {
                break 'batch;
            }
            match flow {
                Flow::Back => continue 'job,
                Flow::Menu => continue 'batch,
                Flow::Quit => break 'batch,
            }
        }
    }
    if unresolved > 0 {
        if scripted {
            return Err(format!("{unresolved} file(s) failed to write"));
        }
        return Ok(1);
    }
    Ok(0)
}

/// Make sure gsbox exists before anything is probed. On a machine without
/// it, vground builds one from source, which takes minutes: doing it here,
/// with vground's progress on screen, beats a first probe that looks hung.
/// A dry run builds nothing; vground then says what a real one would. `get`
/// is vground's option for it: `--ensure-gsbox`, or `--fetch` to keep a copy.
fn ensure_gsbox(ui: &Ui, vground: &Vground, get: &str, scripted: bool, dry_run: bool) -> Result<(), String> {
    loop {
        let out = vground
            .command()
            .arg(get)
            .args(dry_run.then_some("--dry-run"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                // Pass progress through line by line, but keep it, so the
                // reason for a failure can be shown once more at the end.
                let mut err = String::new();
                if let Some(pipe) = child.stderr.take() {
                    for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                        // The found-it line is noise when nothing was built.
                        if !(line.starts_with("[vground] gsbox ") && line.contains(".exe  (")) || err.contains("building") {
                            println!("{}", ui.dim(&line));
                        }
                        err.push_str(&line);
                        err.push('\n');
                    }
                }
                child.wait().map(|st| (st, err))
            });
        let (status, err) = out.map_err(|e| format!("could not run vground: {e}"))?;
        if status.success() {
            return Ok(());
        }
        let (what, _) = explain(&err);
        if scripted {
            return Err(format!("gsbox is not available: {what}"));
        }
        println!("\n{}", ui.red(&format!("gsbox is not available: {what}")));
        println!(
            "{}",
            ui.yellow("vground needs gsbox to read and write splats. Fix the cause above (often the internet connection),\nor put gsbox.exe beside this program.")
        );
        match ask(&format!("{} try again   {} quit  > ", ui.bold("[r]"), ui.bold("[Enter]"))) {
            Some(a) if a.trim().eq_ignore_ascii_case("r") => continue,
            _ => return Err("gsbox is not available".into()),
        }
    }
}

/// What a bare Enter does once a batch has been written.
///
/// `None` means Enter does nothing and the user has to pick a letter. The
/// trade is between speed (Enter-Enter-Enter through a pile of batches) and
/// not sliding past a failure nobody read.
fn after_batch_default(_written: usize, failed: usize) -> Option<End> {
    // TODO(you): this is a judgement call about how *you* work — see the
    // note at the end of the session. Current rule: with failures on screen,
    // Enter is inert; otherwise it starts the next batch.
    if failed > 0 {
        None
    } else {
        Some(End::Go(Flow::Menu))
    }
}

/// A choice at the end-of-batch prompt.
#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    Retry,
    Go(Flow),
}

/// One batch with a fixed job: probe, plan, write, then the end-of-batch
/// prompt. Returns where to go next and how many writes are still failed.
fn run_job(
    ui: &Ui,
    vground: &Vground,
    o: &Opts,
    files: &[PathBuf],
    mode: Mode,
    fmt: Fmt,
    made: &mut Vec<PathBuf>,
) -> (Flow, usize) {
    let scripted = o.yes || o.dry_run || !has_person();
    match mode.target() {
        Some(t) => println!("\nTarget: {} (up = {}) — {}", ui.bold(t.name), t.axis, t.who),
        None => println!("\n{} to {} — orientation is left exactly as it is", ui.bold("Convert"), fmt.words()),
    }

    // ── probe: one vground dry run per file, ~1 s each for ply ──────────────
    let conv_outs = plan_outputs(files, None, fmt);
    let mut rows: Vec<Row> = Vec::new();
    match mode.target() {
        Some(target) => {
            println!("\nEstimating ({} file{}) …", files.len(), if files.len() == 1 { "" } else { "s" });
            let outputs = plan_outputs(files, Some(target), fmt);
            for (k, ((f, out), conv)) in files.iter().zip(outputs).zip(conv_outs).enumerate() {
                print!("  [{}/{}] {} ", k + 1, files.len(), short_name(f, 56));
                let _ = io::stdout().flush();
                let probe = probe(vground, f, &out, target.axis);
                let row = Row::new(f.clone(), out, conv, probe, target);
                println!("{}", ui.dim(&format!("{:.1}s", row.probe_secs)));
                rows.push(row);
            }
            link_siblings(&mut rows, target);
        }
        None => rows.extend(files.iter().zip(conv_outs).map(|(f, out)| Row::convert(f.clone(), out, fmt))),
    }
    if o.yes {
        for r in rows.iter_mut() {
            if matches!(&r.action, Action::Fixed(fx) if fx.guess) {
                r.action = Action::Skip;
                r.why = format!("--yes skips a guessed axis — {}", r.why);
            } else if r.soft && matches!(r.action, Action::Auto { .. }) {
                r.action = Action::Skip;
                r.why = "--yes skips an estimate that is worth a look — run without --yes to write it".into();
            } else if r.action == Action::Convert && r.out().exists() {
                // An upright output carries the _vground mark, so replacing
                // one replaces our own work. `scan.spz` carries nothing.
                r.action = Action::Skip;
                r.why = format!("--yes never replaces an existing file: {}", short_name(r.out(), 60).trim_end());
            }
        }
    }

    // ── plan ─────────────────────────────────────────────────────────────────
    loop {
        print_plan(ui, &rows, mode, fmt);
        let n = rows.iter().filter(|r| r.action.writes()).count();
        if n == 0 {
            println!("\nNothing to write.");
            if scripted {
                return (Flow::Quit, 0);
            }
        }
        if o.dry_run {
            println!("\n--dry-run: nothing written.");
            return (Flow::Quit, 0);
        }
        if o.yes {
            break;
        }
        let nav = format!(
            "{} change a file   {} other viewer/format   {} new files   {} quit  > ",
            ui.bold("[number]"),
            ui.bold("[b]"),
            ui.bold("[m]"),
            ui.bold("[q]")
        );
        let prompt = if n > 0 {
            format!("\n{} write {n} file{}   {nav}", ui.bold("[Enter]"), if n == 1 { "" } else { "s" })
        } else {
            format!("\n{nav}")
        };
        let Some(ans) = ask(&prompt) else { return (Flow::Quit, 0) }; // EOF: never write unasked
        let ans = ans.trim().to_lowercase();
        if ans.is_empty() && n > 0 {
            break;
        }
        match ans.as_str() {
            "q" | "quit" => return (Flow::Quit, 0),
            "b" | "back" => return (Flow::Back, 0),
            "m" | "menu" => return (Flow::Menu, 0),
            _ => {}
        }
        match ans.parse::<usize>() {
            Ok(k) if k >= 1 && k <= rows.len() => {
                edit_row(ui, vground, &mut rows[k - 1], mode, fmt);
                if let Some(t) = mode.target() {
                    refresh_reuse(&mut rows, t);
                }
            }
            _ => println!("  {}", ui.yellow("type a file number from the table, Enter, b, m or q")),
        }
    }

    // ── write, and write again for as long as the user says retry ───────────
    let mut todo: Vec<usize> = (0..rows.len()).filter(|&k| rows[k].action.writes()).collect();
    let mut written: Vec<PathBuf> = Vec::new();
    loop {
        println!();
        let mut failed: Vec<usize> = Vec::new();
        for (j, &k) in todo.iter().enumerate() {
            let r = &rows[k];
            let label = format!("  [{}/{}] {}", j + 1, todo.len(), short_name(r.out(), 60));
            match write_one(ui, vground, r, mode, fmt, &label) {
                Ok(secs) => {
                    let size = std::fs::metadata(r.out()).map(|m| m.len()).unwrap_or(0);
                    println!(
                        "\r{label}  {}  {}{}",
                        ui.green("done"),
                        ui.dim(&format!("{secs:.0}s, {}", human_bytes(size))),
                        ui.eol()
                    );
                    written.push(r.out().to_path_buf());
                    made.push(r.out().to_path_buf());
                }
                Err(e) => {
                    failed.push(k);
                    println!("\r{label}  {}{}", ui.red("FAILED"), ui.eol());
                    let (what, hint) = explain(&e);
                    println!("      {}", ui.red(&what));
                    if let Some(h) = hint {
                        println!("      {}", ui.yellow(&h));
                    }
                }
            }
        }

        println!(
            "\n{} written{}.",
            written.len(),
            if failed.is_empty() { String::new() } else { format!(", {} failed", failed.len()) }
        );
        for w in &written {
            println!("  {}", w.display());
        }
        if scripted {
            return (Flow::Quit, failed.len());
        }

        // ── what next ────────────────────────────────────────────────────────
        let default = after_batch_default(written.len(), failed.len());
        let choice = loop {
            let mut p = String::from("\n");
            let mut opt = |key: &str, text: &str, end: End| {
                let key = if default == Some(end) { format!("[Enter/{key}]") } else { format!("[{key}]") };
                p.push_str(&format!("{} {text}   ", ui.bold(&key)));
            };
            if !failed.is_empty() {
                opt("r", &format!("retry the {} failed", failed.len()), End::Retry);
            }
            opt("m", "new files", End::Go(Flow::Menu));
            opt("b", "same files, other viewer/format", End::Go(Flow::Back));
            opt("q", "quit", End::Go(Flow::Quit));
            if !written.is_empty() {
                p.push_str(&format!("{} open the folder   ", ui.bold("[o]")));
            }
            p.push_str("> ");
            let Some(a) = ask(&p) else { break End::Go(Flow::Quit) };
            match a.trim().to_lowercase().as_str() {
                "" => match default {
                    Some(d) => break d,
                    None => println!("  {}", ui.yellow("something failed above — pick a letter")),
                },
                "r" | "retry" if !failed.is_empty() => break End::Retry,
                "m" | "menu" | "n" => break End::Go(Flow::Menu),
                "b" | "back" => break End::Go(Flow::Back),
                "q" | "quit" => break End::Go(Flow::Quit),
                "o" if !written.is_empty() => reveal(written.last().unwrap()),
                _ => println!("  {}", ui.yellow("pick one of the letters above")),
            }
        };
        match choice {
            End::Retry => todo = failed,
            End::Go(flow) => return (flow, failed.len()),
        }
    }
}

/// Turn a failed run's stderr into one line of what happened and, where the
/// cause is one the user can act on, one line of what to do about it.
fn explain(err: &str) -> (String, Option<String>) {
    let what = err
        .lines()
        .rev()
        .find_map(|l| l.split_once("error: ").map(|(_, m)| m.trim().to_string()))
        .or_else(|| err.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string()))
        .unwrap_or_else(|| "vground exited without saying why".into());
    // gsbox logs its reason on a later line than the one vground's "error:"
    // starts on; that reason is the useful half.
    let what = match err.lines().rev().find_map(|l| l.split_once("[Error] ").map(|(_, m)| m.trim())) {
        Some(g) if !what.contains(g) => format!("gsbox: {g}"),
        _ => what,
    };
    let low = err.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
    let hint = if has(&["os error 32", "used by another process", "os error 5)", "access is denied", "could not rename"]) {
        Some("The output file is probably open in a viewer, or the folder is read-only. Close it there, then retry.")
    } else if has(&["os error 112", "not enough space", "no space left"]) {
        Some("The disk is full. Free some space (compressed formats need far less), then retry.")
    } else if has(&["gsbox not found", "could not run"]) {
        Some("gsbox.exe must sit beside this program, or VGROUND_GSBOX must point at it. Fix that, then retry.")
    } else if has(&["no per-splat rotation/scale", "point cloud or mesh"]) {
        Some("This file is a point cloud or mesh, not a Gaussian splat. Retrying will not help.")
    } else if has(&["truncated", "ends before", "unexpected eof", "header not found"]) {
        Some("The input looks incomplete or damaged. Re-copy or re-export it, then retry.")
    } else if has(&["missing or empty"]) {
        Some("gsbox wrote nothing. Check the output folder exists and is writable, then retry.")
    } else if has(&["os error 3)", "os error 206", "cannot find the path"]) {
        Some("The path may be too long for gsbox. Try a shorter folder or file name, then retry.")
    } else {
        None
    };
    (what, hint.map(str::to_string))
}

// ─── what each file gets ─────────────────────────────────────────────────────

#[derive(Clone, PartialEq)]
enum Action {
    /// vground estimates; `flip` inverts its sign.
    Auto { flip: bool },
    /// The input's up is exactly this direction (`--assume-up`).
    Fixed(Fixed),
    /// Change the format, rotate nothing (`--convert`).
    Convert,
    Skip,
}

impl Action {
    fn writes(&self) -> bool {
        !matches!(self, Action::Skip)
    }
}

/// A stated up direction: a coordinate axis, or a vector borrowed from a
/// sibling model's passing estimate.
#[derive(Clone, PartialEq)]
struct Fixed {
    up: [f64; 3],
    /// `z`, `-y`, … or `#2's floor`.
    name: String,
    /// Set by `Fixed::axis` only — never inferred from the components, so a
    /// borrowed vector that happens to be exactly `[0,0,1]` is still passed as
    /// numbers and its label never reaches `--assume-up`.
    axis: bool,
    /// The row whose estimate this borrows (REUSE).
    donor: Option<usize>,
    /// Proposed by the tool rather than chosen by the user or borrowed from
    /// a passing sibling: shown as the default, never written by `--yes`.
    guess: bool,
}

impl Fixed {
    fn axis(a: &str) -> Fixed {
        let (i, neg) = axis_index(a);
        let mut up = [0.0; 3];
        up[i] = if neg { -1.0 } else { 1.0 };
        Fixed { up, name: a.to_string(), axis: true, donor: None, guess: false }
    }
    fn guessed(mut self) -> Fixed {
        self.guess = true;
        self
    }
    fn is_axis(&self) -> bool {
        self.axis
    }
    /// The `--assume-up` value. Full precision for a vector, so the write
    /// reproduces the sibling's rotation rather than a rounded cousin of it.
    fn arg(&self) -> String {
        if self.is_axis() {
            self.name.clone()
        } else {
            format!("{:.9},{:.9},{:.9}", self.up[0], self.up[1], self.up[2])
        }
    }
    /// Degrees of rotation to reach `t`'s up.
    fn turn(&self, t: &Target) -> f64 {
        let tgt = Fixed::axis(t.axis).up;
        let d = self.up[0] * tgt[0] + self.up[1] * tgt[1] + self.up[2] * tgt[2];
        d.clamp(-1.0, 1.0).acos().to_degrees()
    }
}

/// What a vground dry run said about one file, reduced to what the plan needs.
#[derive(Default)]
struct Probe {
    error: Option<String>,
    angle: f64,
    up: [f64; 3],
    sign_source: String,
    sign_method: String,
    sign_conf: f64,
    margin: f64,
    manhattan: bool,
    has_prior: bool,
    refined_deg: f64,
    cameras: bool,
    /// Where the poses came from; models sharing it (and passing the frame
    /// check against it) share a world frame.
    cam_path: Option<String>,
    frame_ok: bool,
    /// Camera-up mode, when poses were read and matched the splat.
    mode: Option<([f64; 3], f64)>,
    /// Camera centres sit outside the scene's height range: a survey, where
    /// camera orientation says nothing about gravity (lib.rs `aerial`).
    aerial: bool,
    /// The frame check had COLMAP points3D to test against — the strong
    /// version. A bare transforms.json only gets a loose bounding-box test.
    points_backed: bool,
    horiz_frac: f64,
    spirula: bool,
    cone_edge: bool,
    usable_pct: Option<f64>,
    /// vground printed its own "flat enough" warning: the gate keys on that
    /// rather than on the rounded percentage.
    flat_warn: bool,
}

struct Row {
    input: PathBuf,
    /// Where an upright copy goes (`…_<target>_vground.<ext>`).
    output: PathBuf,
    /// Where a plain conversion goes. A different name on purpose: the
    /// `_vground` mark means "already rotated", and an unrotated file wearing
    /// it would be refused by every later upright run.
    convert_out: PathBuf,
    probe: Probe,
    probe_secs: f64,
    good: bool,
    /// Not `good`, but every reason is a "worth a look" caution rather than a
    /// failure: written by default when a person is watching, never by --yes.
    soft: bool,
    reasons: Vec<String>,
    /// A fixed direction worth proposing when auto does not pass, and why.
    suggestion: Option<(Fixed, String)>,
    action: Action,
    /// Why the current action was chosen, one line.
    why: String,
}

impl Row {
    fn new(input: PathBuf, output: PathBuf, convert_out: PathBuf, (probe, probe_secs): (Probe, f64), t: &Target) -> Row {
        let mut r = Row {
            input,
            output,
            convert_out,
            probe,
            probe_secs,
            good: false,
            soft: false,
            reasons: vec![],
            suggestion: None,
            action: Action::Skip,
            why: String::new(),
        };
        r.assess(t);
        r
    }

    /// A row for a convert-only batch: nothing is probed, nothing is judged.
    fn convert(input: PathBuf, out: PathBuf, fmt: Fmt) -> Row {
        let mut r = Row {
            input,
            output: out.clone(),
            convert_out: out,
            probe: Probe::default(),
            probe_secs: 0.0,
            good: true,
            soft: false,
            reasons: vec![],
            suggestion: None,
            action: Action::Convert,
            why: "convert only: orientation untouched".into(),
        };
        if !r.convert_changes(fmt) {
            r.action = Action::Skip;
            r.why = format!("already .{} — nothing to convert", ext_of(&r.input));
        }
        r
    }

    /// The file this row writes, given what it is set to do.
    fn out(&self) -> &Path {
        if self.action == Action::Convert { &self.convert_out } else { &self.output }
    }

    /// Would a conversion produce anything the input is not already?
    fn convert_changes(&self, fmt: Fmt) -> bool {
        ext_of(&self.convert_out) != ext_of(&self.input) || fmt.version.is_some()
    }

    /// AGENTS.md §4's gate, applied to one dry run. `good` means vground's own
    /// answer may be written without a human look; anything else says why not.
    fn assess(&mut self, t: &Target) {
        let p = &self.probe;
        if let Some(e) = &p.error {
            self.why = format!("vground failed on it: {e}");
            return;
        }
        let mut why_not = Vec::new();
        // AGENTS.md §4 calls a floor 20-30° from the prior "legal, worth a
        // look": the cameras still chose the sign and bounded the axis.
        let mut cautions = 0;
        if p.cameras && !p.frame_ok {
            why_not.push("camera poses were found but do not match this splat, so they were ignored".into());
        }
        if p.cone_edge {
            why_not.push("no floor lies within 30° of the camera-up direction (under-trained or tilted capture)".into());
        }
        if p.sign_source == "cues" {
            why_not.push("up vs down rests on weak geometric cues — no usable camera poses decided it".into());
        }
        if p.manhattan && !p.has_prior {
            why_not.push("walls and floor score alike, so the chosen 'floor' may be a wall".into());
        }
        if p.has_prior && p.refined_deg > 20.0 {
            why_not.push(format!(
                "the floor sits {:.0}° from how the camera was held (over 20° is worth a look; 30° is the limit)",
                p.refined_deg
            ));
            cautions += 1;
        }
        if !p.has_prior && p.margin < 0.15 && !p.manhattan {
            why_not.push(format!("a different axis scores nearly as well (margin {:.0}%)", p.margin * 100.0));
        }
        if p.sign_conf < 0.35 && p.sign_source != "cues" {
            why_not.push(format!("the camera-up cluster is weak (contrast {:.2})", p.sign_conf));
        }
        if p.flat_warn {
            why_not.push(format!(
                "only {}% of splats are flat enough to show a surface direction",
                p.usable_pct.map(|u| format!("{u:.0}")).unwrap_or_else(|| "a few".into())
            ));
        }
        if !(0.05..=0.95).contains(&p.horiz_frac) {
            why_not.push(format!(
                "the scene is almost all {} surfaces, which leaves the estimate little to read",
                if p.horiz_frac < 0.05 { "vertical" } else { "flat" }
            ));
        }
        self.good = why_not.is_empty();
        self.soft = !self.good && cautions == why_not.len();
        self.reasons = why_not;

        // A fixed-axis fallback: the camera-up mode snapped to the nearest
        // axis — what the photographer held as up, which needs no floor. Then
        // Spirula's documented Z-up. Never the estimate itself: that is the
        // thing in doubt. `link_siblings` may replace this with something
        // better once every file has been probed.
        //
        // Both are guesses, and both need the poses to have matched this
        // splat: a frame-check failure means the file is not in the dataset's
        // frame (a hand-rotated export, say), so Spirula's axis says nothing
        // about it. On a survey the camera-up mode is a horizontal image-up
        // and would lay the model on its side.
        self.suggestion = match p.mode {
            Some((d, contrast)) if contrast >= 0.3 && p.frame_ok && !p.aerial => {
                let (axis, off) = nearest_axis(d);
                (off <= 30.0).then(|| {
                    (Fixed::axis(axis).guessed(), format!("assuming {axis}-up: the cameras were mostly held that way ({off:.0}° off)"))
                })
            }
            _ => None,
        }
        .or_else(|| {
            (p.spirula && p.cameras && p.frame_ok && !p.aerial).then(|| {
                (Fixed::axis("z").guessed(), "assuming z-up: Spirula aligns Z with the mean camera-up, not with gravity".to_string())
            })
        });
        self.default_action(t);
    }

    fn default_action(&mut self, t: &Target) {
        let p = &self.probe;
        if p.error.is_some() {
            self.action = Action::Skip;
            return;
        }
        if self.good {
            if p.angle < NOTHING_TO_DO_DEG {
                self.action = Action::Skip;
                self.why = format!("already {}-up to within {:.1}° — nothing to do", t.axis, p.angle);
            } else {
                self.action = Action::Auto { flip: false };
                self.why = format!("auto: {}", source_words(p));
            }
            return;
        }
        // A sibling's passing floor beats a cautioned estimate; a guessed
        // axis does not.
        let reuse = matches!(&self.suggestion, Some((fx, _)) if !fx.guess);
        if self.soft && !reuse {
            if p.angle < NOTHING_TO_DO_DEG {
                self.action = Action::Skip;
                self.why = format!("already {}-up to within {:.1}° — nothing to do", t.axis, p.angle);
            } else {
                self.action = Action::Auto { flip: false };
                self.why = format!("auto: {} — check it once it is written", source_words(p));
            }
            return;
        }
        match &self.suggestion {
            Some((fx, why)) => {
                if fx.turn(t) < NOTHING_TO_DO_DEG {
                    self.action = Action::Skip;
                    self.why = format!("{why}, which is already {}-up — nothing to do", t.axis);
                } else {
                    self.action = Action::Fixed(fx.clone());
                    self.why = format!("{}: {why}", if fx.is_axis() { "fixed" } else { "reuse" });
                }
            }
            None => {
                self.action = Action::Skip;
                self.why = "skipped: no safe fallback — press its number to choose".into();
            }
        }
    }
}

/// Models trained from the same poses, each passing the frame check against
/// them, share one world frame — so a floor one of them found answers for the
/// others. The Spirula case: several training runs of one dataset, plus copies
/// cropped in SuperSplat, where an under-trained run cannot find its own floor.
/// Runs after every file is probed, because it needs them all.
fn link_siblings(rows: &mut [Row], t: &Target) {
    // Only a points3D-backed frame check is strong enough to call two models
    // one frame; a bare transforms.json passes on a loose bounding box.
    let key = |r: &Row| {
        r.probe.cam_path.as_ref().filter(|_| r.probe.frame_ok && r.probe.points_backed).map(|p| p.to_lowercase())
    };
    for k in 0..rows.len() {
        if rows[k].good || rows[k].probe.error.is_some() {
            continue;
        }
        let Some(mine) = key(&rows[k]) else { continue };
        let donors: Vec<usize> =
            (0..rows.len()).filter(|&d| d != k && rows[d].good && key(&rows[d]).as_ref() == Some(&mine)).collect();
        let Some(d) = pick_donor(rows, &donors) else { continue };
        // Siblings that passed but disagree say how far the estimate itself
        // wanders on this scene; above 10° the borrowed floor is not a floor.
        let spread = donors.iter().map(|&o| angle_between(rows[o].probe.up, rows[d].probe.up)).fold(0.0, f64::max);
        if spread > 10.0 {
            continue;
        }
        let agree = if donors.len() > 1 {
            format!("; the {} passing siblings agree within {spread:.1}°", donors.len())
        } else {
            String::new()
        };
        rows[k].suggestion = Some((
            Fixed { up: rows[d].probe.up, name: format!("#{}'s floor", d + 1), axis: false, donor: Some(d), guess: false },
            format!("same camera poses as #{}, which passed — reusing its floor{agree}", d + 1),
        ));
        rows[k].default_action(t);
    }
}

/// After the user edits a row, keep every REUSE that borrows from it honest:
/// a flipped donor flips the borrowed vector; a donor the user overrode with
/// a stated axis no longer vouches for its estimate, so the borrower falls
/// back and says so. Skipping a donor only declines its *write* — its
/// estimate still stands and is still lent.
fn refresh_reuse(rows: &mut [Row], t: &Target) {
    for k in 0..rows.len() {
        let Action::Fixed(fx) = &rows[k].action else { continue };
        let Some(d) = fx.donor else { continue };
        let lend = match rows[d].action {
            Action::Auto { flip } => Some(flip),
            Action::Skip if rows[d].good => Some(false),
            _ => None,
        };
        match lend {
            Some(flip) => {
                let u = rows[d].probe.up;
                let up = if flip { [-u[0], -u[1], -u[2]] } else { u };
                if let Action::Fixed(fx) = &mut rows[k].action {
                    if fx.up != up {
                        fx.up = up;
                        rows[k].why = format!("reuse: #{}'s floor, flipped as you flipped #{}", d + 1, d + 1);
                    }
                }
            }
            _ => {
                rows[k].suggestion = None;
                rows[k].assess(t);
                rows[k].why = format!("{} (#{} no longer lends its floor)", rows[k].why, d + 1);
            }
        }
    }
}

/// Which passing sibling lends its floor, when several share the poses.
///
/// They can disagree by a few degrees — on the car capture, a full run and a
/// SuperSplat crop of it landed 5.8° apart — so this is a judgement call. The
/// default takes the biggest file on disk: the least cropped, usually the most
/// trained, so the one with the most floor in it.
fn pick_donor(rows: &[Row], donors: &[usize]) -> Option<usize> {
    donors.iter().copied().max_by_key(|&d| std::fs::metadata(&rows[d].input).map(|m| m.len()).unwrap_or(0))
}

fn angle_between(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    d.clamp(-1.0, 1.0).acos().to_degrees()
}

fn source_words(p: &Probe) -> String {
    match (p.sign_source.as_str(), p.sign_method.as_str()) {
        ("cameras", "orientation") => "floor found near the camera-up direction; up/down from how the camera was held".into(),
        ("cameras", "centres") => "up/down from camera height (aerial)".into(),
        ("cameras", _) => "camera poses decided up/down".into(),
        ("hint", _) => "from a hint".into(),
        _ => "geometry only — up/down UNCONFIRMED".into(),
    }
}

/// `(signed axis name, degrees off)` for the coordinate axis nearest `d`.
fn nearest_axis(d: [f64; 3]) -> (&'static str, f64) {
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-12);
    let mut best = (0usize, 0.0f64);
    for (k, v) in d.iter().enumerate() {
        if v.abs() > best.1.abs() {
            best = (k, *v);
        }
    }
    let names = [["x", "-x"], ["y", "-y"], ["z", "-z"]];
    let axis = names[best.0][(best.1 < 0.0) as usize];
    let off = (best.1.abs() / n).clamp(0.0, 1.0).acos().to_degrees();
    (axis, off)
}

/// Rotation angle between two signed axes: 0, 90 or 180.
fn fixed_angle(a: &str, b: &str) -> f64 {
    let (ia, sa) = axis_index(a);
    let (ib, sb) = axis_index(b);
    if ia != ib {
        90.0
    } else if sa == sb {
        0.0
    } else {
        180.0
    }
}

fn axis_index(a: &str) -> (usize, bool) {
    let neg = a.starts_with('-');
    let i = match a.trim_start_matches(['-', '+']) {
        "x" => 0,
        "y" => 1,
        _ => 2,
    };
    (i, neg)
}

fn output_for(input: &Path, t: Option<&Target>, fmt: Fmt) -> PathBuf {
    named(input, t, fmt, "")
}

fn ext_of(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The output name beside the input.
///
/// Upright (`t` given): `<stem><extra>_<target>_vground.<ext>`.
/// Conversion (`t` none): `<stem><extra>[_v<n>].<ext>`, or `…_converted.<ext>`
/// when nothing else would tell it from the input.
///
/// The stem is trimmed from the front when the viewer caps file-name length.
/// The tail is what survives because that is where run names differ
/// (timestamp, `_edited`). A conversion has no viewer to ask, so it takes the
/// tightest cap known — SuperSplat's 100 — rather than write a file the most
/// likely consumer refuses.
fn named(input: &Path, t: Option<&Target>, fmt: Fmt, extra: &str) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let from = ext_of(input);
    let ext = match fmt.ext {
        Some(f) => f.to_string(),
        // gsbox cannot write ksplat; ply is the lossless choice.
        None if from == "ksplat" => "ply".to_string(),
        None => from.clone(),
    };
    let (suffix, max) = match t {
        Some(t) => (format!("{extra}_{}{MARK}.{ext}", t.id), t.max_name),
        None => {
            let ver = fmt.name_version().map(|v| format!("_v{v}")).unwrap_or_default();
            let tag = if ext == from && ver.is_empty() && extra.is_empty() { "_converted" } else { "" };
            (format!("{extra}{ver}{tag}.{ext}"), TARGETS[0].max_name)
        }
    };
    let stem = match max {
        Some(max) => {
            let room = max.saturating_sub(suffix.chars().count());
            let c: Vec<char> = stem.chars().collect();
            if c.len() > room {
                let mut cut = c.len() - room;
                // A cut that lands inside a word or a date (`…9-2309_Alpha`)
                // leaves a stump: move on to the next `_` or space, if one is
                // close, so the name starts on a whole word.
                let sep = |ch: char| ch == '_' || ch == ' ';
                if cut > 0 && !sep(c[cut - 1]) {
                    if let Some(k) = c[cut..].iter().take(24).position(|&ch| sep(ch)) {
                        cut += k;
                    }
                }
                let tail: String = c[cut..].iter().collect();
                // Do not start a name on punctuation left over from the cut.
                tail.trim_start_matches(|ch: char| !ch.is_alphanumeric()).to_string()
            } else {
                stem
            }
        }
        None => stem,
    };
    input.with_file_name(format!("{stem}{suffix}"))
}

/// Output paths for a batch, made unique: two inputs that would map onto one
/// file (`scan.ply` and `scan.ksplat` both → `.ply`, or two long names that
/// trim to the same tail) are told apart instead of overwriting each other.
/// A conversion can also land on another *input* of the batch (`scan.ply` →
/// `scan.spz` with `scan.spz` dropped beside it); that is renamed too.
fn plan_outputs(files: &[PathBuf], t: Option<&Target>, fmt: Fmt) -> Vec<PathBuf> {
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    let naive: Vec<PathBuf> = files.iter().map(|f| output_for(f, t, fmt)).collect();
    let mut outs = naive.clone();
    for k in 0..outs.len() {
        // Judged against the unrenamed list, so every member of a clash is
        // renamed, not all but the last.
        let clash = (0..naive.len()).any(|o| o != k && same(&naive[o], &naive[k]));
        let onto_input = files.iter().any(|f| same(f, &naive[k]));
        if clash || onto_input {
            outs[k] = named(&files[k], t, fmt, &format!("_{}", ext_of(&files[k])));
        }
    }
    // Whatever still collides (same extension, same trimmed tail) is numbered.
    for k in 0..outs.len() {
        let mut n = 2;
        while (0..k).any(|o| same(&outs[o], &outs[k])) || files.iter().any(|f| same(f, &outs[k])) {
            outs[k] = named(&files[k], t, fmt, &format!("_{n}"));
            n += 1;
        }
    }
    outs
}

// ─── talking to vground ──────────────────────────────────────────────────────

/// The vground this window runs.
struct Vground {
    exe: PathBuf,
    /// No vground sits beside this exe, so `exe` is this one.
    own: bool,
}

impl Vground {
    fn command(&self) -> Command {
        let mut c = Command::new(&self.exe);
        c.args(self.own.then_some(AS_VGROUND));
        c
    }
}

/// `own` asks for the code this exe carries, whatever sits beside it: an older
/// vground there does not know `--fetch`.
fn find_vground(own: bool) -> Result<Vground, String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot locate myself: {e}"))?;
    let beside = me.with_file_name(format!("vground{}", std::env::consts::EXE_SUFFIX));
    Ok(if !own && beside != me && beside.is_file() { Vground { exe: beside, own: false } } else { Vground { exe: me, own: true } })
}

fn probe(vground: &Vground, f: &Path, output: &Path, axis: &str) -> (Probe, f64) {
    let t0 = Instant::now();
    // The same -o the write will use, so the dry run checks the conversion
    // that will actually happen (a .ksplat input is written as .ply).
    let out = vground
        .command()
        .arg(f)
        .arg("-o")
        .arg(output)
        .args(["--dry-run", "--emit-matrix", "--up-axis", axis])
        .stdin(Stdio::null())
        .output();
    let secs = t0.elapsed().as_secs_f64();
    let out = match out {
        Ok(o) => o,
        Err(e) => return (Probe { error: Some(format!("could not run vground: {e}")), ..Default::default() }, secs),
    };
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let msg = err
            .lines()
            .rev()
            .find_map(|l| l.split_once("error: ").map(|(_, m)| m.to_string()))
            .unwrap_or_else(|| err.trim().to_string());
        return (Probe { error: Some(msg), ..Default::default() }, secs);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let j = match json::parse(text.trim()) {
        Ok(j) => j,
        Err(e) => return (Probe { error: Some(format!("unreadable vground output ({e})")), ..Default::default() }, secs),
    };
    let num = |v: Option<&json::J>| v.and_then(|x| x.num()).unwrap_or(0.0);
    let vec3 = |v: Option<&json::J>| -> Option<[f64; 3]> {
        let a = v?.arr()?;
        Some([a.first()?.num()?, a.get(1)?.num()?, a.get(2)?.num()?])
    };
    let sign = j.get("sign");
    let prior = j.get("prior").filter(|p| !p.is_null());
    let cams = j.get("cameras").filter(|c| !c.is_null());
    let frame_ok = cams.and_then(|c| c.get("frame_ok")).and_then(|b| b.bool()).unwrap_or(false);
    let mode = cams
        .filter(|_| frame_ok)
        .and_then(|c| c.get("mode"))
        .filter(|m| !m.is_null())
        .and_then(|m| Some((vec3(m.get("dir"))?, num(m.get("contrast")))));
    let p = Probe {
        error: None,
        angle: num(j.get("angle_deg")),
        up: vec3(j.get("up")).unwrap_or([0.0; 3]),
        sign_source: sign.and_then(|s| s.get("source")).and_then(|s| s.str()).unwrap_or("").to_string(),
        sign_method: sign.and_then(|s| s.get("method")).and_then(|s| s.str()).unwrap_or("").to_string(),
        sign_conf: num(sign.and_then(|s| s.get("confidence"))),
        margin: num(j.get("margin")),
        manhattan: j.get("manhattan").and_then(|b| b.bool()).unwrap_or(false),
        has_prior: prior.is_some(),
        refined_deg: num(prior.and_then(|p| p.get("refined_deg"))),
        cameras: cams.is_some(),
        cam_path: cams.and_then(|c| c.get("path")).and_then(|s| s.str()).map(str::to_string),
        frame_ok,
        mode,
        aerial: cams.and_then(|c| c.get("aerial")).and_then(|b| b.bool()).unwrap_or(false),
        // lib.rs reports near = 0 exactly when there were no points3D.
        points_backed: num(cams.and_then(|c| c.get("near"))) > 0.0,
        horiz_frac: j.get("horiz_frac").and_then(|x| x.num()).unwrap_or(0.5),
        flat_warn: err.contains("flat enough to carry a normal"),
        // stderr is diagnostics, never the answer: these two only shape the
        // explanation and the fallback suggestion, not whether auto passes.
        spirula: err.contains("via Spirula"),
        cone_edge: err.contains("edge of its"),
        usable_pct: err
            .split_once("sampled ")
            .and_then(|(_, r)| r.split_once("% usable"))
            .and_then(|(l, _)| l.rsplit(", ").next()?.trim().parse().ok()),
    };
    (p, secs)
}

fn write_one(ui: &Ui, vground: &Vground, r: &Row, mode: Mode, fmt: Fmt, label: &str) -> Result<f64, String> {
    // Write beside the target under a temporary name and rename on success: a
    // failed or interrupted gsbox run must not leave a truncated file under
    // the real name, nor destroy a good output from an earlier run.
    let out = r.out();
    let ext = out.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let partial = out.with_file_name(format!("{stem}.partial.{ext}"));
    // A window closed mid-write leaves one of these behind; it is ours.
    let _ = std::fs::remove_file(&partial);
    if !r.input.is_file() {
        return Err(format!("error: the input is no longer there: {}", r.input.display()));
    }
    let mut cmd = vground.command();
    cmd.arg(&r.input).arg("-o").arg(&partial);
    if let (Some(_), Some(v)) = (fmt.ext, fmt.version) {
        cmd.arg("--out-version").arg(v.to_string());
    }
    match (&r.action, mode.target()) {
        (Action::Convert, _) => {
            cmd.arg("--convert");
        }
        (Action::Auto { flip }, Some(t)) => {
            cmd.args(["--up-axis", t.axis]);
            if *flip {
                cmd.arg("--flip");
            }
        }
        (Action::Fixed(fx), Some(t)) => {
            cmd.args(["--up-axis", t.axis]).arg("--assume-up").arg(fx.arg());
        }
        _ => return Err("error: this row has nothing to write (internal)".into()),
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run vground: {e}"))?;
    // Drain stderr on its own thread so a chatty child can never block on a
    // full pipe while we sit in the progress loop.
    let mut pipe = child.stderr.take().ok_or("no stderr pipe")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = pipe.read_to_string(&mut s);
        s
    });
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        // A ticking counter is for eyes; in a log it is a wall of repeats.
        if ui.tty {
            print!("\r{label}  {}{}", ui.dim(&format!("writing… {:.0}s", t0.elapsed().as_secs_f64())), ui.eol());
            let _ = io::stdout().flush();
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let err = reader.join().unwrap_or_default();
    if !status.success() {
        let _ = std::fs::remove_file(&partial);
        return Err(err);
    }
    // Exit 0 with no file behind it is not a success.
    if std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0) == 0 {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("{err}\nerror: vground reported success but the output is missing or empty"));
    }
    if let Err(e) = std::fs::rename(&partial, out) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("error: wrote the file but could not rename it into place: {e}"));
    }
    Ok(t0.elapsed().as_secs_f64())
}

// ─── the plan table ──────────────────────────────────────────────────────────

fn print_plan(ui: &Ui, rows: &[Row], mode: Mode, fmt: Fmt) {
    let t = mode.target();
    match t {
        Some(t) => println!("\n{}", ui.bold(&format!("Plan — {} ({}-up)", t.name, t.axis))),
        None => println!("\n{}", ui.bold(&format!("Plan — convert to {}, no rotation", fmt.words()))),
    }
    let is = |r: &Row, exts: &[&str]| {
        r.action.writes() && r.out().extension().is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
    };
    if rows.iter().any(|r| is(r, &["sog", "spz", "spx", "splat"])) {
        println!(
            "{}",
            ui.dim("Note: sog/spz/spx/splat are lossy: positions go onto a fixed-point grid and colour/SH are quantised.\n      Keep the originals as masters.")
        );
    }
    if rows.iter().any(|r| is(r, &["ply"])) {
        println!(
            "{}",
            ui.dim("Note: gsbox re-encodes through an 8-bit splat model (orientation ~0.9° median, colour/SH 8-bit);\n      positions and scales stay exact. Keep the originals as masters.")
        );
    }
    for (k, r) in rows.iter().enumerate() {
        let size = std::fs::metadata(&r.input).map(|m| m.len()).unwrap_or(0);
        let (tag, detail) = match &r.action {
            Action::Auto { flip } => (
                ui.green(" AUTO "),
                format!("turn {:.1}°{}", r.probe.angle, if *flip { ", then flipped" } else { "" }),
            ),
            Action::Fixed(fx) if fx.is_axis() => (
                ui.cyan(" FIXED"),
                t.map(|t| format!("{}-up → {}-up, exact {:.0}°", fx.name, t.axis, fx.turn(t))).unwrap_or_default(),
            ),
            Action::Fixed(fx) => (
                ui.cyan(" REUSE"),
                t.map(|t| format!("{} → {}-up, turn {:.1}°", fx.name, t.axis, fx.turn(t))).unwrap_or_default(),
            ),
            Action::Convert => (
                ui.cyan(" CONV "),
                format!(
                    ".{} → .{}{}, not rotated",
                    ext_of(&r.input),
                    ext_of(r.out()),
                    fmt.version.map(|v| format!(" v{v}")).unwrap_or_default()
                ),
            ),
            Action::Skip if r.probe.error.is_some() => (ui.red(" ERROR"), String::new()),
            Action::Skip => (ui.dim(" SKIP "), String::new()),
        };
        println!(
            "\n {:>2}  {tag}  {}  {}  {}",
            k + 1,
            short_name(&r.input, 52),
            ui.dim(&human_bytes(size)),
            detail
        );
        println!("        {}", ui.dim(&r.why));
        if r.action == Action::Convert {
            // Nothing about the estimate bears on a file that is not rotated.
        } else if !r.good && r.probe.error.is_none() {
            let head = if matches!(r.action, Action::Auto { .. }) && r.soft {
                "auto, but worth a look:".to_string()
            } else if matches!(r.action, Action::Auto { .. }) {
                "auto chosen by hand despite:".to_string()
            } else {
                format!("auto not trusted here (it would turn {:.1}°):", r.probe.angle)
            };
            println!("        {}", ui.yellow(&head));
            for why in &r.reasons {
                println!("          {}", ui.yellow(&format!("- {why}")));
            }
        } else if let (Action::Auto { .. }, true) = (&r.action, r.good) {
            let (axis, off) = nearest_axis(r.probe.up);
            if off >= 0.5 {
                println!(
                    "        {}",
                    ui.dim(&format!("levels a {off:.1}° tilt that a plain {axis}-up remap would leave in"))
                );
            }
        }
        if r.action.writes() {
            let out = r.out();
            let name = out.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            // The name is shown whenever it is not simply the expected one:
            // trimmed for a viewer's cap, renamed to dodge a clash, or — for
            // a conversion — always, since there is no tag to predict it by.
            let expected = t.map(|t| {
                format!("{}_{}{MARK}", r.input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), t.id)
            });
            let got = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if r.action == Action::Convert || expected.as_deref() != Some(got.as_str()) {
                println!("        {}", ui.dim(&format!("-> {name}  ({} chars)", name.chars().count())));
            } else if out.extension() != r.input.extension() {
                println!("        {}", ui.dim(&format!("-> .{}", out.extension().unwrap_or_default().to_string_lossy())));
            }
            if out.exists() {
                println!("        {}", ui.yellow(&format!("will overwrite {}", short_name(out, 60).trim_end())));
            }
        }
    }
}

fn edit_row(ui: &Ui, vground: &Vground, r: &mut Row, mode: Mode, fmt: Fmt) {
    println!("\n  {}", ui.bold(short_name(&r.input, 70).trim_end()));
    let t = mode.target();
    let failed = r.probe.error.is_some();
    let can_convert = r.convert_changes(fmt);
    // Orientation choices need a target to turn towards and a file vground
    // could read.
    let orient = t.filter(|_| !failed);
    if let Some(e) = &r.probe.error {
        let (what, hint) = explain(e);
        println!("  {}", ui.red(&format!("vground could not read this file: {what}")));
        if let Some(h) = hint {
            println!("  {}", ui.yellow(&h));
        }
        if t.is_some() {
            println!("    {}  try reading it again", ui.bold("p"));
        }
    }
    let reuse = r.suggestion.as_ref().filter(|(fx, _)| !fx.is_axis()).cloned();
    if let Some(t) = orient {
        println!("    {}  auto ({:.1}° turn{})", ui.bold("a"), r.probe.angle, if r.good { "" } else if r.soft { ", worth a look" } else { ", not trusted" });
        println!("    {}  auto, upside-down fixed (--flip)", ui.bold("f"));
        println!("    {}  the file is Z-up        (Spirula, Blender, CloudCompare)", ui.bold("z"));
        println!("    {}  the file is Y-up        (glTF, three.js)", ui.bold("y"));
        println!("   {}  the file is Y-down      (raw COLMAP / INRIA 3DGS output)", ui.bold("-y"));
        println!("   {}  the file is Z-down", ui.bold("-z"));
        if let Some((fx, _)) = &reuse {
            println!("    {}  reuse {} ({:.1}° turn)", ui.bold("r"), fx.name, fx.turn(t));
        }
    }
    if can_convert {
        println!("    {}  leave it as it lies, just convert to .{}", ui.bold("c"), ext_of(&r.convert_out));
    } else if t.is_some() {
        println!("    {}", ui.dim("(to convert without rotating, go back [b] and pick an output format)"));
    }
    println!("    {}  skip", ui.bold("s"));
    let Some(a) = ask("  > ") else { return };
    let a = a.trim().to_lowercase();
    match (a.as_str(), orient) {
        ("s", _) => {
            r.action = Action::Skip;
            r.why = "skipped by you".into();
        }
        ("c", _) if can_convert => {
            r.action = Action::Convert;
            r.why = "convert only, chosen by you: orientation untouched".into();
        }
        ("p", _) if failed && t.is_some() => {
            let t = t.unwrap();
            print!("  reading… ");
            let _ = io::stdout().flush();
            let (probe, secs) = probe(vground, &r.input, &r.output, t.axis);
            println!("{}", ui.dim(&format!("{secs:.1}s")));
            r.probe = probe;
            r.probe_secs = secs;
            r.action = Action::Skip;
            r.suggestion = None;
            r.assess(t);
            if r.probe.error.is_some() {
                println!("  {}", ui.red("still unreadable"));
            }
        }
        ("r", Some(_)) if reuse.is_some() => {
            let (fx, why) = reuse.unwrap();
            r.action = Action::Fixed(fx);
            r.why = format!("fixed: {why}");
        }
        ("a", Some(_)) => {
            r.action = Action::Auto { flip: false };
            r.why = format!("auto: {}", source_words(&r.probe));
        }
        ("f", Some(_)) => {
            r.action = Action::Auto { flip: true };
            r.why = "auto, flipped by you".into();
        }
        (axis @ ("z" | "y" | "-y" | "-z" | "x" | "-x"), Some(t)) => {
            r.action = Action::Fixed(Fixed::axis(axis));
            r.why = format!("fixed: you said the file is {axis}-up");
            if fixed_angle(axis, t.axis) < NOTHING_TO_DO_DEG {
                r.why.push_str(&format!(" — already {}-up, so this rewrite changes nothing but quality", t.axis));
            }
        }
        _ => println!("  {}", ui.yellow("unchanged")),
    }
}

// ─── input gathering ─────────────────────────────────────────────────────────

/// Collect dropped paths until an empty Enter. `None` means the user quit.
fn ask_for_drops(ui: &Ui) -> Option<Vec<PathBuf>> {
    println!(
        "\nDrag splat files or folders into this window and press Enter.\n{}",
        ui.dim("(more drops add to the list; an empty Enter starts; q quits)")
    );
    let mut all = Vec::new();
    loop {
        let Some(line) = ask("> ") else {
            return if all.is_empty() { None } else { Some(all) };
        };
        let line = line.trim();
        if line.is_empty() {
            if all.is_empty() {
                continue;
            }
            break;
        }
        if all.is_empty() && (line.eq_ignore_ascii_case("q") || line.eq_ignore_ascii_case("quit")) {
            return None;
        }
        let before = all.len();
        for p in split_drop(line) {
            if p.exists() {
                all.push(p);
                continue;
            }
            let long = p.to_string_lossy().chars().count() >= DROP_CUT;
            let found = if long { complete_cut_path(&p) } else { vec![] };
            match found.len() {
                0 => {
                    println!("  {}", ui.yellow(&format!("not found: {}", p.display())));
                    if long {
                        println!(
                            "  {}",
                            ui.yellow("That path is long enough that the console cut it when you dropped it (it stops at 259\n  characters). Paste the full path instead: Shift+right-click the file → Copy as path.")
                        );
                    }
                }
                1 => {
                    println!(
                        "  {}",
                        ui.dim(&format!("the console cut that drop at 259 characters; completed it to {}", short_name(&found[0], 60).trim_end()))
                    );
                    all.extend(found);
                }
                _ => {
                    println!("  {}", ui.yellow("the console cut that drop at 259 characters; these all start with what was left:"));
                    for (k, f) in found.iter().enumerate() {
                        println!("    {}  {}", ui.bold(&(k + 1).to_string()), short_name(f, 70).trim_end());
                    }
                    let pick = ask("  which? (numbers, Enter = all, n = none) > ").unwrap_or_default();
                    let pick = pick.trim().to_lowercase();
                    if pick.is_empty() {
                        all.extend(found);
                    } else if pick != "n" {
                        for k in pick.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse::<usize>().ok()) {
                            if let Some(f) = k.checked_sub(1).and_then(|k| found.get(k)) {
                                all.push(f.clone());
                            }
                        }
                    }
                }
            }
        }
        if all.len() > before {
            println!("  {}", ui.dim(&format!("{} item(s) queued — drop more or press Enter", all.len())));
        }
    }
    Some(all)
}

/// A dropped path the console cut short: what, in its folder, starts with the
/// part that survived? Splat files and folders only.
fn complete_cut_path(p: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { return vec![] };
    let prefix = name.to_string_lossy().to_lowercase();
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut hits: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|q| q.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with(&prefix)))
        .filter(|q| q.is_dir() || (is_splat(q) && !is_partial(q)))
        .collect();
    hits.sort();
    hits
}

/// Split a dropped/pasted line into paths. Explorer quotes paths containing
/// spaces and leaves others bare; several drops arrive space-separated. A bare
/// unquoted path with spaces is caught by trying the whole line as one path.
fn split_drop(line: &str) -> Vec<PathBuf> {
    let whole = line.trim().trim_matches(|c| c == '"' || c == '\'');
    if Path::new(whole).exists() {
        return vec![PathBuf::from(whole)];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut in_tok = false;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c.is_whitespace() => {
                if in_tok {
                    out.push(PathBuf::from(std::mem::take(&mut cur)));
                    in_tok = false;
                }
            }
            None if (c == '"' || c == '\'') && !in_tok => {
                quote = Some(c);
                in_tok = true;
            }
            None => {
                cur.push(c);
                in_tok = true;
            }
        }
    }
    if in_tok {
        out.push(PathBuf::from(cur));
    }
    // PowerShell drops arrive as `& 'path'`.
    out.retain(|p| p.as_os_str() != "&");
    out
}

fn is_splat(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    EXTS.contains(&ext.as_str())
}

/// A half-written file from a run that was interrupted.
fn is_partial(p: &Path) -> bool {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase().ends_with(".partial")).unwrap_or(false)
}

fn is_output(p: &Path) -> bool {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase().ends_with(MARK)).unwrap_or(false)
}

/// Dropped items → the splat files to work on. An upright batch leaves
/// `_vground` files out (they are already rotated); a conversion takes them.
fn expand(raw: &[PathBuf], ui: &Ui, mode: Mode) -> Vec<PathBuf> {
    let take_outputs = mode == Mode::Convert;
    let mut out: Vec<PathBuf> = Vec::new();
    for p in raw {
        if p.is_dir() {
            let before = out.len();
            walk(p, 4, take_outputs, &mut out);
            if out.len() == before {
                println!("  {}", ui.yellow(&format!("no splats in {}", p.display())));
            }
        } else if p.is_file() {
            if !is_splat(p) {
                println!("  {}", ui.yellow(&format!("not a splat format, skipped: {}", short_name(p, 60).trim_end())));
            } else if is_output(p) && !take_outputs {
                println!(
                    "  {}",
                    ui.yellow(&format!("already a vground output, skipped (convert-only would take it): {}", short_name(p, 60).trim_end()))
                );
            } else {
                out.push(p.clone());
            }
        } else {
            println!("  {}", ui.yellow(&format!("not found (moved or deleted?): {}", p.display())));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.to_string_lossy().to_lowercase()));
    out
}

fn walk(dir: &Path, depth: usize, take_outputs: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if depth > 0 {
                walk(&p, depth - 1, take_outputs, out);
            }
        } else if is_splat(&p) && !is_partial(&p) && (take_outputs || !is_output(&p)) {
            out.push(p);
        }
    }
}

fn ask_mode(ui: &Ui, default: Mode) -> Pick<Mode> {
    println!("\nWhat should happen to them?");
    let star = |on: bool| if on { ui.bold("*") } else { " ".into() };
    for (k, t) in TARGETS.iter().enumerate() {
        println!(
            "  {}{}  {:<13}{}",
            star(default == Mode::Upright(k)),
            ui.bold(&(k + 1).to_string()),
            t.name,
            ui.dim(&format!("put upright for {}", t.who.trim_start_matches("also ")))
        );
    }
    println!(
        "  {}{}  {:<13}{}",
        star(default == Mode::Convert),
        ui.bold("4"),
        "Convert only",
        ui.dim("change the format, leave the orientation exactly as it is")
    );
    let name = default.target().map_or("Convert only", |t| t.name);
    loop {
        let prompt = format!("  [Enter = {name}]   {} new files   {} quit  > ", ui.bold("[m]"), ui.bold("[q]"));
        let Some(a) = ask(&prompt) else { return Pick::Got(default) };
        match a.trim().to_lowercase().as_str() {
            "" => return Pick::Got(default),
            "q" | "quit" => return Pick::Go(Flow::Quit),
            "m" | "menu" | "b" | "back" => return Pick::Go(Flow::Menu),
            other => match mode_from(other) {
                Some(m) => return Pick::Got(m),
                None => println!("  {}", ui.yellow("1, 2, 3 or 4")),
            },
        }
    }
}

fn ask_format(ui: &Ui, mode: Mode) -> Pick<Fmt> {
    // "Keep" is the default for an upright copy and meaningless for a
    // conversion, so there it is not offered and nothing is the default.
    let keep = mode != Mode::Convert;
    println!("\nOutput format?");
    for (k, (_, name, note)) in FORMAT_MENU.iter().enumerate() {
        if k == 0 && !keep {
            continue;
        }
        let star = if k == 0 { ui.bold("*") } else { " ".into() };
        println!("  {star}{}  {:<7}{}", ui.bold(&(k + 1).to_string()), name, ui.dim(note));
    }
    loop {
        let prompt = format!(
            "  [{}]   {} back   {} quit  > ",
            if keep { "Enter = keep" } else { "2-9" },
            ui.bold("[b]"),
            ui.bold("[q]")
        );
        let Some(a) = ask(&prompt) else {
            return if keep { Pick::Got(Fmt::default()) } else { Pick::Go(Flow::Quit) };
        };
        let a = a.trim().to_lowercase();
        let picked = match a.as_str() {
            "" if keep => Some(Fmt::default()),
            "q" | "quit" => return Pick::Go(Flow::Quit),
            "b" | "back" => return Pick::Go(Flow::Back),
            "m" | "menu" => return Pick::Go(Flow::Menu),
            other => match other.parse::<usize>() {
                Ok(n) => n.checked_sub(1).and_then(|k| FORMAT_MENU.get(k)).and_then(|(key, _, _)| format_from(key)),
                Err(_) => format_from(other),
            },
        };
        match picked {
            Some(f) if keep || f.ext.is_some() => return Pick::Got(f),
            _ => println!("  {}", ui.yellow(if keep { "a number from 1 to 9" } else { "a number from 2 to 9" })),
        }
    }
}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("XDG_CONFIG_HOME"))?;
    Some(PathBuf::from(base).join("vground").join("drop-target.txt"))
}

fn load_last_mode() -> Option<Mode> {
    mode_from(&std::fs::read_to_string(config_path()?).ok()?)
}

fn save_last_mode(m: Mode) {
    if let Some(p) = config_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, m.id());
    }
}

// ─── small helpers ───────────────────────────────────────────────────────────

/// Is someone there to answer prompts? A terminal, normally. Setting
/// `VGROUND_DROP_PROMPT` says a piped stdin is a person too — that is how the
/// conversation is driven end to end in testing, and how another front-end
/// could drive it.
fn has_person() -> bool {
    io::stdin().is_terminal() || std::env::var_os("VGROUND_DROP_PROMPT").is_some()
}

/// Print a prompt and read a line; `None` at end of input.
fn ask(prompt: &str) -> Option<String> {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut s = String::new();
    match io::stdin().lock().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(s),
    }
}

/// The file name, cut from the left so the distinguishing tail survives —
/// Spirula run names share a 60-character prefix.
fn short_name(p: &Path, max: usize) -> String {
    let n = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let chars: Vec<char> = n.chars().collect();
    if chars.len() <= max {
        format!("{n:<max$}")
    } else {
        let tail: String = chars[chars.len() - (max - 3)..].iter().collect();
        format!("...{tail}")
    }
}

fn human_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

/// Show the file in Explorer (Windows) or its folder elsewhere.
fn reveal(p: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer wants `/select,"path"` verbatim; std's argument quoting
        // would wrap the whole thing and explorer would open Documents.
        let path = p.to_string_lossy().replace('/', "\\");
        if path.chars().count() < 260 {
            let _ = Command::new("explorer").raw_arg(format!("/select,\"{path}\"")).spawn();
        } else if let Some(d) = p.parent() {
            // Explorer's /select gives up past MAX_PATH; the folder still opens.
            let dir = d.to_string_lossy().replace('/', "\\");
            let _ = Command::new("explorer").raw_arg(format!("\"{dir}\"")).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(d) = p.parent() {
            let _ = Command::new("xdg-open").arg(d).spawn();
        }
    }
}

// ─── console ─────────────────────────────────────────────────────────────────

struct Ui {
    /// stdout is a console, not a file or a pipe.
    tty: bool,
    color: bool,
    owns_console: bool,
}

impl Ui {
    fn init() -> Ui {
        let tty = io::stdout().is_terminal();
        let color = tty && std::env::var_os("NO_COLOR").is_none() && console::enable_vt();
        Ui { tty, color, owns_console: console::owns_console() }
    }
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    /// Clear the rest of a `\r`-overwritten line.
    fn eol(&self) -> &'static str {
        if self.color { "\x1b[K" } else { "                    " }
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31;1", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("32;1", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn cyan(&self, s: &str) -> String {
        self.paint("36;1", s)
    }
}

/// The only `unsafe` in vground: three kernel32 calls, so that a double-clicked
/// window stays open long enough to read and colours work in the classic
/// console. Both degrade to "no pause, no colour" if any call fails.
#[cfg(windows)]
mod console {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n: u32) -> *mut c_void;
        fn GetConsoleMode(h: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(h: *mut c_void, mode: u32) -> i32;
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    pub fn enable_vt() -> bool {
        // SAFETY: plain Win32 calls on our own std handle; `mode` outlives them.
        unsafe {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            if h.is_null() || h as isize == -1 {
                return false;
            }
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) == 0 {
                return false;
            }
            mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
                || SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
        }
    }

    /// True when this process is the console's only one — Explorer launched
    /// us (double-click, drag-drop, Send To) rather than a shell.
    pub fn owns_console() -> bool {
        let mut ids = [0u32; 4];
        // SAFETY: the buffer and its length agree.
        let n = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
        n == 1
    }
}

#[cfg(not(windows))]
mod console {
    pub fn enable_vt() -> bool {
        true
    }
    pub fn owns_console() -> bool {
        false
    }
}

// ─── a JSON reader for vground's own output ──────────────────────────────────

/// Enough JSON to read `--emit-matrix`, and no more: vground has no
/// dependencies and a 100-line reader is cheaper than the first one.
mod json {
    pub enum J {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<J>),
        Obj(Vec<(String, J)>),
    }

    impl J {
        pub fn get(&self, k: &str) -> Option<&J> {
            match self {
                J::Obj(v) => v.iter().find(|(key, _)| key == k).map(|(_, x)| x),
                _ => None,
            }
        }
        pub fn num(&self) -> Option<f64> {
            if let J::Num(n) = self { Some(*n) } else { None }
        }
        pub fn bool(&self) -> Option<bool> {
            if let J::Bool(b) = self { Some(*b) } else { None }
        }
        pub fn str(&self) -> Option<&str> {
            if let J::Str(s) = self { Some(s) } else { None }
        }
        pub fn arr(&self) -> Option<&[J]> {
            if let J::Arr(a) = self { Some(a) } else { None }
        }
        pub fn is_null(&self) -> bool {
            matches!(self, J::Null)
        }
    }

    pub fn parse(s: &str) -> Result<J, String> {
        let b: Vec<char> = s.chars().collect();
        let mut i = 0;
        let v = value(&b, &mut i)?;
        ws(&b, &mut i);
        if i != b.len() {
            return Err(format!("trailing data at {i}"));
        }
        Ok(v)
    }

    fn ws(b: &[char], i: &mut usize) {
        while *i < b.len() && b[*i].is_whitespace() {
            *i += 1;
        }
    }

    fn lit(b: &[char], i: &mut usize, word: &str, v: J) -> Result<J, String> {
        let w: Vec<char> = word.chars().collect();
        if b.get(*i..*i + w.len()) == Some(&w[..]) {
            *i += w.len();
            Ok(v)
        } else {
            Err(format!("bad literal at {i}"))
        }
    }

    fn value(b: &[char], i: &mut usize) -> Result<J, String> {
        ws(b, i);
        match b.get(*i) {
            None => Err("unexpected end".into()),
            Some('{') => {
                *i += 1;
                let mut o = Vec::new();
                ws(b, i);
                if b.get(*i) == Some(&'}') {
                    *i += 1;
                    return Ok(J::Obj(o));
                }
                loop {
                    ws(b, i);
                    let k = match value(b, i)? {
                        J::Str(s) => s,
                        _ => return Err(format!("object key at {i} is not a string")),
                    };
                    ws(b, i);
                    if b.get(*i) != Some(&':') {
                        return Err(format!("expected ':' at {i}"));
                    }
                    *i += 1;
                    o.push((k, value(b, i)?));
                    ws(b, i);
                    match b.get(*i) {
                        Some(',') => *i += 1,
                        Some('}') => {
                            *i += 1;
                            return Ok(J::Obj(o));
                        }
                        _ => return Err(format!("expected ',' or '}}' at {i}")),
                    }
                }
            }
            Some('[') => {
                *i += 1;
                let mut a = Vec::new();
                ws(b, i);
                if b.get(*i) == Some(&']') {
                    *i += 1;
                    return Ok(J::Arr(a));
                }
                loop {
                    a.push(value(b, i)?);
                    ws(b, i);
                    match b.get(*i) {
                        Some(',') => *i += 1,
                        Some(']') => {
                            *i += 1;
                            return Ok(J::Arr(a));
                        }
                        _ => return Err(format!("expected ',' or ']' at {i}")),
                    }
                }
            }
            Some('"') => {
                *i += 1;
                let mut s = String::new();
                loop {
                    match b.get(*i) {
                        None => return Err("unterminated string".into()),
                        Some('"') => {
                            *i += 1;
                            return Ok(J::Str(s));
                        }
                        Some('\\') => {
                            *i += 1;
                            match b.get(*i) {
                                Some('n') => s.push('\n'),
                                Some('t') => s.push('\t'),
                                Some('r') => s.push('\r'),
                                Some('b') => s.push('\u{8}'),
                                Some('f') => s.push('\u{c}'),
                                Some('u') => {
                                    let hex: String = b.get(*i + 1..*i + 5).ok_or("short \\u")?.iter().collect();
                                    let c = u32::from_str_radix(&hex, 16).map_err(|_| "bad \\u")?;
                                    s.push(char::from_u32(c).unwrap_or('\u{fffd}'));
                                    *i += 4;
                                }
                                Some(c) => s.push(*c),
                                None => return Err("unterminated escape".into()),
                            }
                            *i += 1;
                        }
                        Some(c) => {
                            s.push(*c);
                            *i += 1;
                        }
                    }
                }
            }
            Some('t') => lit(b, i, "true", J::Bool(true)),
            Some('f') => lit(b, i, "false", J::Bool(false)),
            Some('n') => lit(b, i, "null", J::Null),
            Some(_) => {
                let start = *i;
                while *i < b.len() && matches!(b[*i], '0'..='9' | '-' | '+' | '.' | 'e' | 'E') {
                    *i += 1;
                }
                let t: String = b[start..*i].iter().collect();
                t.parse().map(J::Num).map_err(|_| format!("bad number `{t}` at {start}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_split_on_quotes_and_spaces() {
        let v = split_drop(r#""C:\a b\c.ply" D:\x.spz 'E:\q r.sog'"#);
        assert_eq!(v, vec![PathBuf::from(r"C:\a b\c.ply"), PathBuf::from(r"D:\x.spz"), PathBuf::from(r"E:\q r.sog")]);
        let v = split_drop(r"& 'C:\a b\c.ply'");
        assert_eq!(v, vec![PathBuf::from(r"C:\a b\c.ply")]);
        // An apostrophe inside a bare token is part of the name.
        assert_eq!(split_drop(r"D:\Anna's\s.ply"), vec![PathBuf::from(r"D:\Anna's\s.ply")]);
    }

    #[test]
    fn nearest_axis_snaps_with_sign() {
        let (a, off) = nearest_axis([-0.140, -0.211, 0.967]);
        assert_eq!(a, "z");
        assert!((off - 15.0).abs() < 1.0, "{off}");
        assert_eq!(nearest_axis([0.0, -1.0, 0.0]).0, "-y");
        assert_eq!(nearest_axis([0.9, 0.1, 0.0]).0, "x");
    }

    #[test]
    fn a_floor_far_from_the_prior_is_a_caution_not_a_failure() {
        let walk = |refined: f64| Probe {
            angle: 93.6,
            up: [-0.147, 0.063, 0.987],
            sign_source: "cameras".into(),
            sign_method: "orientation".into(),
            sign_conf: 1.0,
            margin: 0.06,
            has_prior: true,
            refined_deg: refined,
            cameras: true,
            frame_ok: true,
            horiz_frac: 0.18,
            ..Default::default()
        };
        let row = |p: Probe| Row::new(PathBuf::from("a.ply"), PathBuf::from("b.ply"), PathBuf::from("c.ply"), (p, 0.0), &TARGETS[0]);
        let mut r = row(walk(24.4));
        r.default_action(&TARGETS[0]);
        assert!(!r.good && r.soft, "cautioned rows must not lend their floor");
        assert!(matches!(r.action, Action::Auto { flip: false }));
        let mut r = row(walk(5.0));
        r.default_action(&TARGETS[0]);
        assert!(r.good && !r.soft);
        // A real failure beside the caution keeps the row skipped.
        let mut r = row(Probe { frame_ok: false, ..walk(24.4) });
        r.default_action(&TARGETS[0]);
        assert!(!r.soft && matches!(r.action, Action::Skip));
    }

    #[test]
    fn fixed_angles() {
        assert_eq!(fixed_angle("z", "-y"), 90.0);
        assert_eq!(fixed_angle("y", "-y"), 180.0);
        assert_eq!(fixed_angle("-y", "-y"), 0.0);
    }

    #[test]
    fn outputs_are_tagged_and_guarded() {
        let keep = Fmt::default();
        let o = output_for(Path::new(r"D:\s\scan.ply"), Some(&TARGETS[0]), keep);
        assert_eq!(o, PathBuf::from(r"D:\s\scan_supersplat_vground.ply"));
        assert!(is_output(&o));
        assert_eq!(output_for(Path::new("a.ksplat"), Some(&TARGETS[2]), keep), PathBuf::from("a_zup_vground.ply"));
    }

    #[test]
    fn colliding_outputs_keep_their_source_extension() {
        let files = [PathBuf::from(r"D:\s\scan.ply"), PathBuf::from(r"D:\s\scan.ksplat"), PathBuf::from(r"D:\s\b.spz")];
        let o = plan_outputs(&files, Some(&TARGETS[0]), Fmt::default());
        assert_eq!(o[0], PathBuf::from(r"D:\s\scan_ply_supersplat_vground.ply"));
        assert_eq!(o[1], PathBuf::from(r"D:\s\scan_ksplat_supersplat_vground.ply"));
        assert_eq!(o[2], PathBuf::from(r"D:\s\b_supersplat_vground.spz"));
    }

    #[test]
    fn a_borrowed_vector_is_passed_as_numbers_even_when_axis_aligned() {
        let fx = Fixed { up: [0.0, 0.0, 1.0], name: "#2's floor".into(), axis: false, donor: Some(1), guess: false };
        assert_eq!(fx.arg(), "0.000000000,0.000000000,1.000000000");
        assert_eq!(Fixed::axis("-y").arg(), "-y");
        assert!(!Fixed::axis("z").guess && Fixed::axis("z").guessed().guess);
    }

    #[test]
    fn supersplat_names_fit_100_chars_and_keep_the_tail() {
        let long = r"D:\o\2026-11-29-2309_Alpha Bravos Car_(26-20261129T230910Z-1-001)_dataset_2_20261130-170005_edited.ply";
        let o = output_for(Path::new(long), Some(&TARGETS[0]), format_from("sog").unwrap());
        let n = o.file_name().unwrap().to_string_lossy().into_owned();
        assert!(n.chars().count() <= 100, "{} {n}", n.chars().count());
        assert!(n.ends_with("_20261130-170005_edited_supersplat_vground.sog"), "{n}");
        assert!(n.chars().next().unwrap().is_alphanumeric());
        // No cap for the other targets.
        assert!(output_for(Path::new(long), Some(&TARGETS[2]), Fmt::default()).file_name().unwrap().len() > 100);
        // Two names that trim to the same tail are numbered apart.
        let a = format!(r"D:\o\A{}.ply", "x".repeat(120));
        let b = format!(r"D:\o\B{}.ply", "x".repeat(120));
        let v = plan_outputs(&[PathBuf::from(a), PathBuf::from(b)], Some(&TARGETS[0]), Fmt::default());
        assert_ne!(v[0], v[1]);
        assert!(v.iter().all(|p| p.file_name().unwrap().len() <= 100));
    }

    #[test]
    fn formats_parse() {
        assert_eq!(format_from("same"), Some(Fmt::default()));
        assert_eq!(format_from("SOG"), Some(Fmt { ext: Some("sog"), version: Some(2) }));
        assert_eq!(format_from("sog3"), Some(Fmt { ext: Some("sog"), version: Some(3) }));
        // Bare `spz` is gsbox's newest; the older container has to be asked for.
        assert_eq!(format_from("spz"), Some(Fmt { ext: Some("spz"), version: None }));
        assert_eq!(format_from(".spz3"), Some(Fmt { ext: Some("spz"), version: Some(3) }));
        assert_eq!(format_from("glb").unwrap().ext, Some("glb"));
        assert_eq!(format_from("ksplat"), None);
        // Every menu line names a format that parses, and only the first keeps.
        for (k, (key, _, _)) in FORMAT_MENU.iter().enumerate() {
            let f = format_from(key).unwrap_or_else(|| panic!("menu key `{key}`"));
            assert_eq!(f.ext.is_none(), k == 0, "{key}");
        }
    }

    #[test]
    fn modes_parse_and_round_trip_through_the_saved_id() {
        assert_eq!(mode_from("4"), Some(Mode::Convert));
        assert_eq!(mode_from("1"), Some(Mode::Upright(0)));
        for m in [Mode::Upright(0), Mode::Upright(1), Mode::Upright(2), Mode::Convert] {
            assert_eq!(mode_from(m.id()), Some(m));
        }
    }

    #[test]
    fn conversions_are_named_without_the_rotation_mark() {
        let spz3 = format_from("spz3").unwrap();
        let sog = format_from("sog").unwrap();
        let o = output_for(Path::new(r"D:\s\scan.ply"), None, spz3);
        assert_eq!(o, PathBuf::from(r"D:\s\scan_v3.spz"));
        assert!(!is_output(&o), "an unrotated file must not look rotated");
        assert_eq!(output_for(Path::new(r"D:\s\scan.ply"), None, sog), PathBuf::from(r"D:\s\scan.sog"));
        // Same container, nothing else to tell them apart.
        assert_eq!(output_for(Path::new(r"D:\s\a.sog"), None, sog), PathBuf::from(r"D:\s\a_converted.sog"));
        // A vground output keeps its mark through a conversion: it *is* rotated.
        assert!(is_output(&output_for(Path::new(r"D:\s\a_zup_vground.ply"), None, sog)));
    }

    #[test]
    fn a_conversion_never_lands_on_another_input() {
        let files = [PathBuf::from(r"D:\s\scan.ply"), PathBuf::from(r"D:\s\scan.spz")];
        let o = plan_outputs(&files, None, format_from("spz").unwrap());
        assert_eq!(o[0], PathBuf::from(r"D:\s\scan_ply.spz"));
        assert_eq!(o[1], PathBuf::from(r"D:\s\scan_converted.spz"));
        let fmt = format_from("spz").unwrap();
        let rows: Vec<Row> = files.iter().zip(o).map(|(f, out)| Row::convert(f.clone(), out, fmt)).collect();
        assert!(rows[0].action == Action::Convert);
        assert!(rows[1].action == Action::Skip, "spz → spz with no version change is not a conversion");
        assert!(Row::convert(files[1].clone(), PathBuf::from("x_v3.spz"), format_from("spz3").unwrap()).action == Action::Convert);
    }

    #[test]
    fn failures_are_explained_only_where_there_is_something_to_do() {
        let (what, hint) = explain("[vground] input x\n[vground] error: gsbox p2z failed (exit code: 1): boom\n");
        assert_eq!(what, "gsbox p2z failed (exit code: 1): boom");
        assert!(hint.is_none());
        let (_, hint) = explain("error: wrote the file but could not rename it into place: Access is denied. (os error 5)");
        assert!(hint.unwrap().contains("open in a viewer"));
        let (_, hint) = explain("[vground] error: a.ply: no per-splat rotation/scale fields — a plain point cloud or mesh");
        assert!(hint.unwrap().contains("will not help"));
        assert_eq!(explain("").0, "vground exited without saying why");
        let gs = "[vground] error: gsbox p2g failed (exit code: 1): 2026/12/07 15:24:25 [Info] convert from ply to sog.
2026/12/07 15:24:25 [Error] ply header not found
";
        let (what, hint) = explain(gs);
        assert_eq!(what, "gsbox: ply header not found");
        assert!(hint.unwrap().contains("incomplete or damaged"));
    }

    #[test]
    fn a_cut_drop_is_completed_from_its_folder() {
        let dir = std::env::temp_dir().join(format!("vground_drop_cut_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["capture_20261207-021516.ply", "capture_20261207-021516.partial.ply", "capture_2026.txt", "other.ply"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let hits = complete_cut_path(&dir.join("capture_202"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert!(hits[0].ends_with("capture_20261207-021516.ply"));
    }

    #[test]
    fn enter_after_a_batch_never_walks_past_a_failure() {
        assert_eq!(after_batch_default(3, 1), None);
        assert_ne!(after_batch_default(3, 0), Some(End::Retry));
    }

    #[test]
    fn json_reads_emit_matrix_shapes() {
        let j = json::parse(r#"{"a":[1,-2.5e-1,3],"p":null,"s":{"source":"cameras","ok":true},"q":"x\"\\y\u0041"}"#).unwrap();
        assert_eq!(j.get("a").unwrap().arr().unwrap()[1].num(), Some(-0.25));
        assert!(j.get("p").unwrap().is_null());
        assert_eq!(j.get("s").unwrap().get("source").unwrap().str(), Some("cameras"));
        assert_eq!(j.get("s").unwrap().get("ok").unwrap().bool(), Some(true));
        assert_eq!(j.get("q").unwrap().str(), Some("x\"\\yA"));
        assert!(json::parse("{\"a\":1} x").is_err());
    }

    #[test]
    fn targets_parse_by_number_and_name() {
        assert_eq!(target_from("1"), Some(0));
        assert_eq!(target_from(" SuperSplat "), Some(0));
        assert_eq!(target_from("zup"), Some(2));
        assert_eq!(target_from("w"), None);
    }
}
