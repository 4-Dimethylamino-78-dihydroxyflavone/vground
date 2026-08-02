//! Gravity estimation from geometry alone.
//!
//! The pipeline that produced most of these scenes estimates up from *camera
//! poses* (`dvlt_postprocess.py::detect_ground_rotation`). vground never has
//! poses — it is handed a finished model — so it has to work from the geometry,
//! which is strictly harder. Two ideas carry it:
//!
//! 1. **A splat file is a normal field.** Each Gaussian's smallest-scale axis
//!    approximates its surface normal, so a 3DGS ply hands over millions of
//!    weighted (if unsigned) normals for free.
//!
//! 2. **Gravity polarises those normals.** Under the correct up-axis `u`, the
//!    distribution of `(n·u)²` is strongly *bimodal* — near 1 for benches,
//!    floors and roofs, near 0 for highwalls, facades and tree trunks. Under a
//!    wrong axis it is diffuse. So gravity maximises `Var[(n·u)²]`.
//!
//! This beats fitting a dominant plane on the scenes that actually matter here:
//! a quarry is a *stepped* pit, where RANSAC locks onto whichever bench happens
//! to be largest, but where vertical highwalls are abundant.

/// `Var[(n·u)²] = E[(n·u)⁴] − E[(n·u)²]²`, and both moments are polynomial in
/// `u`. Accumulating the degree-2 and degree-4 moment tensors once — 6 and 15
/// scalars — makes every subsequent direction an O(1) evaluation instead of an
/// O(N) pass. The sweep is then free regardless of how finely we sample the
/// sphere, which is why this can afford refinement rounds on the full sample
/// rather than a subsample.
pub struct Moments {
    e2: Vec<([u32; 3], f64)>,
    e4: Vec<([u32; 3], f64)>,
    m2: Vec<f64>,
    m4: Vec<f64>,
    w: f64,
}

/// Exponent triples of total degree `deg`, each with its multinomial
/// coefficient — the expansion of `(n·u)^deg`.
fn monomials(deg: u32) -> Vec<([u32; 3], f64)> {
    fn fact(n: u32) -> f64 {
        (1..=n).map(|i| i as f64).product::<f64>().max(1.0)
    }
    let mut out = Vec::new();
    for a in 0..=deg {
        for b in 0..=(deg - a) {
            let c = deg - a - b;
            out.push(([a, b, c], fact(deg) / (fact(a) * fact(b) * fact(c))));
        }
    }
    out
}

fn pow3(v: [f64; 3], e: [u32; 3]) -> f64 {
    v[0].powi(e[0] as i32) * v[1].powi(e[1] as i32) * v[2].powi(e[2] as i32)
}

impl Moments {
    pub fn build(normal: &[[f64; 3]], nw: &[f64]) -> Moments {
        let (e2, e4) = (monomials(2), monomials(4));
        let mut m = Moments {
            m2: vec![0.0; e2.len()],
            m4: vec![0.0; e4.len()],
            e2,
            e4,
            w: 0.0,
        };
        for (n, &w) in normal.iter().zip(nw) {
            if w <= 0.0 {
                continue;
            }
            for (k, (e, _)) in m.e2.iter().enumerate() {
                m.m2[k] += w * pow3(*n, *e);
            }
            for (k, (e, _)) in m.e4.iter().enumerate() {
                m.m4[k] += w * pow3(*n, *e);
            }
            m.w += w;
        }
        m
    }

    fn moment(&self, u: [f64; 3], deg4: bool) -> f64 {
        let (ex, mo) = if deg4 { (&self.e4, &self.m4) } else { (&self.e2, &self.m2) };
        ex.iter()
            .zip(mo)
            .map(|((e, c), m)| c * m * pow3(u, *e))
            .sum::<f64>()
            / self.w
    }

    /// Polarization score. Maximised by the axis that splits surfaces most
    /// cleanly into horizontal and vertical.
    pub fn score(&self, u: [f64; 3]) -> f64 {
        let e2 = self.moment(u, false);
        self.moment(u, true) - e2 * e2
    }
}

pub struct Axis {
    pub up: [f64; 3],
    pub score: f64,
    /// Best coarse-grid score, before refinement. `runner_up` is also a coarse
    /// figure, so the margin must be computed against this rather than against
    /// the refined `score` — otherwise refinement inflates the margin.
    pub coarse_score: f64,
    /// Best score among directions at least 20° away. A margin near zero means
    /// the sweep found no decisive axis and the answer should not be trusted.
    pub runner_up: f64,
    /// Weighted fraction of normals within ~30° of the chosen axis, i.e. the
    /// share of surface that is horizontal under this hypothesis.
    pub horiz_frac: f64,
}

const COARSE: usize = 4096;
const REFINE: usize = 256;

pub fn gravity_axis(normal: &[[f64; 3]], nw: &[f64]) -> Result<Axis, String> {
    let m = Moments::build(normal, nw);
    if m.w <= 0.0 {
        return Err("no usable splat normals: every Gaussian was too round, \
                    too transparent, or degenerate"
            .into());
    }

    // The objective is even in u, so a hemisphere covers the whole space.
    let coarse = fib_cap([0.0, 0.0, 1.0], std::f64::consts::FRAC_PI_2, COARSE);
    let mut best = coarse[0];
    let mut best_s = f64::NEG_INFINITY;
    for &u in &coarse {
        let s = m.score(u);
        if s > best_s {
            best_s = s;
            best = u;
        }
    }
    let coarse_score = best_s;
    // Runner-up before refinement: the honest question is whether a *different*
    // axis explains the scene nearly as well, not whether a neighbouring
    // direction does.
    let cos20 = (20f64).to_radians().cos();
    let runner_up = coarse
        .iter()
        .filter(|u| dot(**u, best).abs() < cos20)
        .map(|u| m.score(*u))
        .fold(f64::NEG_INFINITY, f64::max);

    // Shrink a cap around the winner. Deterministic by construction — no RNG
    // anywhere, unlike the seeded RANSAC this replaces. Five rounds rather than
    // three because each direction costs O(1) against the prebuilt moments:
    // the coarse grid resolves to ~2.8°, and every round divides that by four,
    // so the extra two rounds buy ~0.01° for ~512 arithmetic evaluations.
    let mut cap = std::f64::consts::PI / (COARSE as f64).sqrt();
    for _ in 0..5 {
        for u in fib_cap(best, cap, REFINE) {
            let s = m.score(u);
            if s > best_s {
                best_s = s;
                best = u;
            }
        }
        cap /= 4.0;
    }

    let cos30 = (30f64).to_radians().cos();
    let (mut hw, mut tw) = (0.0, 0.0);
    for (n, &w) in normal.iter().zip(nw) {
        if w <= 0.0 {
            continue;
        }
        tw += w;
        if dot(*n, best).abs() > cos30 {
            hw += w;
        }
    }

    Ok(Axis {
        up: best,
        score: best_s,
        coarse_score,
        runner_up,
        horiz_frac: if tw > 0.0 { hw / tw } else { 0.0 },
    })
}

/// Deterministic near-uniform points inside a spherical cap of half-angle
/// `cap` around `axis`. With `cap = pi/2` this is a Fibonacci hemisphere.
fn fib_cap(axis: [f64; 3], cap: f64, n: usize) -> Vec<[f64; 3]> {
    let (e1, e2) = basis(axis);
    let ga = std::f64::consts::PI * (3.0 - 5f64.sqrt()); // golden angle
    let zmin = cap.cos();
    (0..n)
        .map(|i| {
            let z = 1.0 - (1.0 - zmin) * (i as f64 + 0.5) / n as f64;
            let r = (1.0 - z * z).max(0.0).sqrt();
            let t = ga * i as f64;
            norm([
                axis[0] * z + r * (e1[0] * t.cos() + e2[0] * t.sin()),
                axis[1] * z + r * (e1[1] * t.cos() + e2[1] * t.sin()),
                axis[2] * z + r * (e1[2] * t.cos() + e2[2] * t.sin()),
            ])
        })
        .collect()
}

fn basis(a: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let t = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let e1 = norm(cross(a, t));
    (e1, norm(cross(a, e1)))
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn norm(a: [f64; 3]) -> [f64; 3] {
    let n = dot(a, a).sqrt();
    if n < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [a[0] / n, a[1] / n, a[2] / n]
    }
}

// ─── sign ────────────────────────────────────────────────────────────────────

/// Five independent votes on which end of the estimated axis is *up*.
///
/// Every cue is normalised to roughly [-1, +1] with a single shared meaning:
/// **positive means `+u` points up.** They are deliberately kept separate from
/// the decision that combines them, because their relative trustworthiness is a
/// property of the scenes being flown, not of the code.
pub struct SignCues {
    /// Sharpness asymmetry of the height histogram. The ground end is a
    /// *cliff* — nothing is reconstructed below it, so occupancy goes 0 → full
    /// within a bin or two. The sky end tapers. This is a property of how
    /// reconstruction works rather than of scene content, which is why it is
    /// the one cue that should survive unusual scenes.
    pub edge: f64,
    /// Splat footprint asymmetry. Ground splats are large and flat; sky and
    /// foliage splats are small and noisy.
    pub area: f64,
    /// Where the horizontal surfaces sit. Outdoors there is a floor and rarely
    /// a ceiling, so the `|n·u| ≈ 1` cluster should sit below the scene median.
    /// Indoors this weakens — floor *and* ceiling both qualify.
    pub horiz: f64,
    /// Brightness asymmetry. Sky is bright; ground is not.
    pub colour: f64,
    /// Scene mass below the midpoint. **Known unreliable**: the pipeline
    /// recorded this prior voting *inverted* on a capture that was 68% sky
    /// (`dvlt_postprocess.py:176-180`). Retained for the cases where nothing
    /// else fires, not because it is trustworthy.
    pub mass: f64,
}

pub fn sign_cues(
    pos: &[[f64; 3]],
    col: &[[f64; 3]],
    area: &[f64],
    normal: &[[f64; 3]],
    nw: &[f64],
    u: [f64; 3],
) -> SignCues {
    let h: Vec<f64> = pos.iter().map(|p| dot(*p, u)).collect();
    let mut sorted = h.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pct = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
    let (lo, hi) = (pct(0.005), pct(0.995));
    let span = (hi - lo).max(1e-9);

    // ── edge: how many bins each end needs to reach half the typical density ──
    const NB: usize = 256;
    let mut bins = [0u32; NB];
    for &v in &h {
        let b = (((v - lo) / span) * NB as f64) as isize;
        if (0..NB as isize).contains(&b) {
            bins[b as usize] += 1;
        }
    }
    let mut nz: Vec<u32> = bins.iter().copied().filter(|c| *c > 0).collect();
    nz.sort_unstable();
    let half = if nz.is_empty() { 0.0 } else { nz[nz.len() / 2] as f64 * 0.5 };
    let d_lo = bins.iter().position(|c| *c as f64 >= half).unwrap_or(NB / 2) as f64;
    let d_hi = (NB - 1 - bins.iter().rposition(|c| *c as f64 >= half).unwrap_or(NB / 2)) as f64;
    let edge = (d_hi - d_lo) / (d_hi + d_lo).max(1.0);

    // ── decile comparisons ───────────────────────────────────────────────────
    let (p10, p90) = (pct(0.10), pct(0.90));
    let mean_where = |f: &dyn Fn(usize) -> f64, keep: &dyn Fn(f64) -> bool| -> f64 {
        let (mut s, mut n) = (0.0, 0usize);
        for i in 0..h.len() {
            if keep(h[i]) {
                s += f(i);
                n += 1;
            }
        }
        if n == 0 {
            0.0
        } else {
            s / n as f64
        }
    };
    let ratio = |a: f64, b: f64| {
        if a + b <= 0.0 {
            0.0
        } else {
            (a - b) / (a + b)
        }
    };

    let a_lo = mean_where(&|i| area[i], &|v| v < p10);
    let a_hi = mean_where(&|i| area[i], &|v| v > p90);
    let area_cue = ratio(a_lo, a_hi);

    let bright = |i: usize| (col[i][0] + col[i][1] + col[i][2]) / 3.0;
    let b_lo = mean_where(&bright, &|v| v < p10);
    let b_hi = mean_where(&bright, &|v| v > p90);
    let colour = ratio(b_hi, b_lo);

    // ── where the horizontal surfaces sit ────────────────────────────────────
    let cos30 = (30f64).to_radians().cos();
    let mut flat: Vec<(f64, f64)> = Vec::new();
    for i in 0..h.len() {
        if nw[i] > 0.0 && dot(normal[i], u).abs() > cos30 {
            flat.push((h[i], nw[i]));
        }
    }
    let horiz = if flat.is_empty() {
        0.0
    } else {
        flat.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let total: f64 = flat.iter().map(|f| f.1).sum();
        let mut acc = 0.0;
        let mut med = flat[0].0;
        for (v, w) in &flat {
            acc += w;
            if acc >= total * 0.5 {
                med = *v;
                break;
            }
        }
        (2.0 * (pct(0.5) - med) / span).clamp(-1.0, 1.0)
    };

    let mid = (lo + hi) * 0.5;
    let below = h.iter().filter(|v| **v < mid).count() as f64 / h.len() as f64;

    SignCues { edge, area: area_cue, horiz, colour, mass: 2.0 * below - 1.0 }
}

/// Combine the five cues into a decision.
///
/// Returns `(vote, confidence)`. `vote > 0` means the estimated axis already
/// points up; `vote < 0` means flip it. `confidence` in [0, 1] is what gets
/// printed so a marginal call is visible rather than silent.
///
/// PROVISIONAL — see `docs/ADR-0001` "Open question". These weights are a
/// placeholder chosen to be defensible, not tuned: `edge` leads because it is
/// structural, `mass` is heavily discounted because it is the one cue with a
/// recorded inversion. Replace with weights informed by real quarry /
/// desert / underground numbers.
pub fn resolve_sign(c: &SignCues) -> (f64, f64) {
    let w = [
        (c.edge, 1.0),
        (c.area, 0.6),
        (c.horiz, 0.6),
        (c.colour, 0.4),
        (c.mass, 0.15),
    ];
    let total: f64 = w.iter().map(|(_, k)| k).sum();
    let vote: f64 = w.iter().map(|(v, k)| v * k).sum::<f64>() / total;
    (vote, (vote.abs() * 2.5).min(1.0))
}
