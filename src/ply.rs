//! Binary PLY reading, sampled.
//!
//! vground never writes a model — it only needs enough of the input to estimate
//! gravity. A 1.24 GB splat is read at a stride, so the cost is set by the
//! sample budget rather than the file size.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Ty {
    fn size(self) -> usize {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }

    fn parse(s: &str) -> Option<Ty> {
        Some(match s {
            "char" | "int8" => Ty::I8,
            "uchar" | "uint8" => Ty::U8,
            "short" | "int16" => Ty::I16,
            "ushort" | "uint16" => Ty::U16,
            "int" | "int32" => Ty::I32,
            "uint" | "uint32" => Ty::U32,
            "float" | "float32" => Ty::F32,
            "double" | "float64" => Ty::F64,
            _ => return None,
        })
    }

    /// Read one value and widen to f64. Integer properties are returned as-is,
    /// not normalised — the only integer fields we care about are colours, and
    /// those are handled by the caller.
    fn read(self, b: &[u8]) -> f64 {
        match self {
            Ty::I8 => b[0] as i8 as f64,
            Ty::U8 => b[0] as f64,
            Ty::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Ty::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Ty::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Ty::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Ty::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Ty::F64 => f64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]),
        }
    }
}

pub struct Prop {
    pub name: String,
    pub ty: Ty,
    pub off: usize,
}

pub struct Header {
    pub props: Vec<Prop>,
    pub rec: usize,
    pub count: usize,
    pub data_off: u64,
}

impl Header {
    pub fn find(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }

    fn get(&self, buf: &[u8], name: &str) -> Option<f64> {
        self.find(name).map(|p| p.ty.read(&buf[p.off..]))
    }

    /// A 3DGS ply is identified by the fields that make it one: a per-splat
    /// orientation and three log-scales. Without those there are no free
    /// normals and the estimator falls back to positions alone.
    pub fn is_splat(&self) -> bool {
        ["rot_0", "rot_1", "rot_2", "rot_3", "scale_0", "scale_1", "scale_2"]
            .iter()
            .all(|n| self.find(n).is_some())
    }
}

pub fn read_header(path: &Path) -> Result<Header, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0u8; 128 * 1024];
    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(n);

    if !buf.starts_with(b"ply") {
        return Err(format!("{}: not a ply (missing magic)", path.display()));
    }
    let end = find(&buf, b"end_header")
        .ok_or_else(|| format!("{}: not a ply (no end_header)", path.display()))?;
    // Past the token to the end of its line, so data_off lands on the payload
    // whether the file uses \n or \r\n.
    let mut off = end + b"end_header".len();
    while off < buf.len() && buf[off] != b'\n' {
        off += 1;
    }
    off += 1;

    let text = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut props = Vec::new();
    let mut count = 0usize;
    let mut rec = 0usize;
    let mut in_vertex = false;
    let mut saw_format = false;

    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        match t.as_slice() {
            ["format", f, ..] => {
                saw_format = true;
                if *f != "binary_little_endian" {
                    return Err(format!(
                        "{}: ply format is `{f}`; vground reads binary_little_endian only \
                         (convert with: gsbox p2p -i <in> -o <out>)",
                        path.display()
                    ));
                }
            }
            ["element", name, n] => {
                in_vertex = *name == "vertex";
                if in_vertex {
                    count = n.parse().map_err(|_| format!("bad vertex count `{n}`"))?;
                }
            }
            ["property", "list", ..] => {
                if in_vertex {
                    return Err(format!(
                        "{}: list properties on the vertex element are unsupported",
                        path.display()
                    ));
                }
                // A list on a non-vertex element (faces) is fine: we stop
                // reading at the end of the vertex block regardless.
            }
            ["property", ty, name] if in_vertex => {
                let ty = Ty::parse(ty)
                    .ok_or_else(|| format!("{}: unknown property type `{ty}`", path.display()))?;
                props.push(Prop { name: name.to_string(), ty, off: rec });
                rec += ty.size();
            }
            _ => {}
        }
    }

    if !saw_format {
        return Err(format!("{}: ply header has no format line", path.display()));
    }
    if count == 0 || rec == 0 {
        return Err(format!("{}: ply has no vertex data", path.display()));
    }
    Ok(Header { props, rec, count, data_off: off as u64 })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A sampled point set. Every vector is parallel and `sampled` long. `nw[i] ==
/// 0.0` marks a splat whose normal is unusable (too round to have a meaningful
/// minor axis, or too transparent to be surface).
pub struct Cloud {
    pub pos: Vec<[f64; 3]>,
    pub normal: Vec<[f64; 3]>,
    pub nw: Vec<f64>,
    pub area: Vec<f64>,
    pub col: Vec<[f64; 3]>,
    pub total: usize,
    pub sampled: usize,
    pub is_splat: bool,
    pub flat_frac: f64,
    /// The payload ended before the header's vertex count. The estimate still
    /// runs on what was readable, but the caller must say so.
    pub truncated: bool,
}

/// SH degree-0 to linear colour. The 3DGS convention stores `f_dc = (rgb - 0.5)
/// / C0`, so this inverts it.
const SH_C0: f64 = 0.282_094_791_773_878_14;

/// Below this the splat is too round for its minor axis to mean "surface
/// normal" — a near-isotropic Gaussian has no orientation worth voting with.
const FLATNESS: f64 = 0.6;
/// Splats this transparent are haze, not surface.
const MIN_ALPHA: f64 = 0.1;

pub fn sample(path: &Path, hdr: &Header, target: usize) -> Result<Cloud, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut r = BufReader::with_capacity(1 << 23, f);
    r.seek(std::io::SeekFrom::Start(hdr.data_off))
        .map_err(|e| e.to_string())?;

    let stride = (hdr.count / target.max(1)).max(1);
    let n_out = (hdr.count + stride - 1) / stride;
    let is_splat = hdr.is_splat();

    let mut c = Cloud {
        pos: Vec::with_capacity(n_out),
        normal: Vec::with_capacity(n_out),
        nw: Vec::with_capacity(n_out),
        area: Vec::with_capacity(n_out),
        col: Vec::with_capacity(n_out),
        total: hdr.count,
        sampled: 0,
        is_splat,
        flat_frac: 0.0,
        truncated: false,
    };

    let mut buf = vec![0u8; hdr.rec];
    let mut flat = 0usize;
    let mut i = 0usize;
    while i < hdr.count {
        if r.read_exact(&mut buf).is_err() {
            // Truncated: estimate on what was readable rather than failing
            // late, but record it so the caller can warn.
            c.truncated = true;
            break;
        }
        let (Some(x), Some(y), Some(z)) =
            (hdr.get(&buf, "x"), hdr.get(&buf, "y"), hdr.get(&buf, "z"))
        else {
            return Err(format!("{}: ply has no x/y/z", path.display()));
        };
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            i += stride;
            skip(&mut r, hdr.rec, stride)?;
            continue;
        }
        c.pos.push([x, y, z]);

        let mut rgb = [0.5, 0.5, 0.5];
        if let (Some(a), Some(b), Some(d)) = (
            hdr.get(&buf, "f_dc_0"),
            hdr.get(&buf, "f_dc_1"),
            hdr.get(&buf, "f_dc_2"),
        ) {
            for (k, v) in [a, b, d].iter().enumerate() {
                rgb[k] = (0.5 + SH_C0 * v).clamp(0.0, 1.0);
            }
        } else if let (Some(a), Some(b), Some(d)) = (
            hdr.get(&buf, "red"),
            hdr.get(&buf, "green"),
            hdr.get(&buf, "blue"),
        ) {
            rgb = [a / 255.0, b / 255.0, d / 255.0];
        }
        c.col.push(rgb);

        if is_splat {
            let s = [
                hdr.get(&buf, "scale_0").unwrap_or(0.0).exp(),
                hdr.get(&buf, "scale_1").unwrap_or(0.0).exp(),
                hdr.get(&buf, "scale_2").unwrap_or(0.0).exp(),
            ];
            let alpha = match hdr.get(&buf, "opacity") {
                Some(o) => 1.0 / (1.0 + (-o).exp()),
                None => 1.0,
            };
            // Order the axes so `imin` is the minor axis and the other two give
            // the splat's footprint.
            let mut ord = [0usize, 1, 2];
            ord.sort_by(|&a, &b| s[a].partial_cmp(&s[b]).unwrap_or(std::cmp::Ordering::Equal));
            let (imin, imid, imax) = (ord[0], ord[1], ord[2]);
            c.area.push(s[imid] * s[imax]);

            let usable = s[imid] > 0.0
                && s[imin] / s[imid] < FLATNESS
                && alpha > MIN_ALPHA
                && s.iter().all(|v| v.is_finite() && *v > 0.0);
            if usable {
                let q = [
                    hdr.get(&buf, "rot_0").unwrap_or(1.0),
                    hdr.get(&buf, "rot_1").unwrap_or(0.0),
                    hdr.get(&buf, "rot_2").unwrap_or(0.0),
                    hdr.get(&buf, "rot_3").unwrap_or(0.0),
                ];
                let n = quat_col(q, imin);
                c.normal.push(n);
                // Big, opaque, flat splats are more trustworthy evidence about
                // the surface they sit on than small transparent ones.
                c.nw.push(s[imid] * s[imax] * alpha);
                flat += 1;
            } else {
                c.normal.push([0.0; 3]);
                c.nw.push(0.0);
            }
        } else {
            c.area.push(0.0);
            c.normal.push([0.0; 3]);
            c.nw.push(0.0);
        }

        i += stride;
        skip(&mut r, hdr.rec, stride)?;
    }

    c.sampled = c.pos.len();
    if c.sampled == 0 {
        return Err(format!("{}: no readable vertices", path.display()));
    }
    c.flat_frac = flat as f64 / c.sampled as f64;

    // A handful of enormous splats (sky domes, background slabs) would
    // otherwise dominate every weighted statistic. Clamp at p95 rather than
    // dropping them: they are real surface, just not 10^4 votes' worth.
    clamp_p95(&mut c.nw);
    Ok(c)
}

/// Read every vertex and return the named properties per row. Used by the
/// self-test, whose fixture is three splats — not a bulk path.
pub fn read_props(path: &Path, hdr: &Header, names: &[&str]) -> Result<Vec<Vec<f64>>, String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut r = BufReader::with_capacity(1 << 16, f);
    r.seek(std::io::SeekFrom::Start(hdr.data_off))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let idx: Vec<&Prop> = names
        .iter()
        .map(|n| {
            hdr.find(n)
                .ok_or_else(|| format!("{}: no property `{n}`", path.display()))
        })
        .collect::<Result<_, _>>()?;
    let mut buf = vec![0u8; hdr.rec];
    let mut out = Vec::with_capacity(hdr.count);
    for _ in 0..hdr.count {
        r.read_exact(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        out.push(idx.iter().map(|p| p.ty.read(&buf[p.off..])).collect());
    }
    Ok(out)
}

fn skip(r: &mut BufReader<File>, rec: usize, stride: usize) -> Result<(), String> {
    if stride > 1 {
        // seek_relative keeps the buffer when the target is still inside it,
        // and discards it when the stride is large — which is exactly the
        // behaviour we want at both ends of the file-size range.
        r.seek_relative(((stride - 1) * rec) as i64)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn clamp_p95(v: &mut [f64]) {
    let mut nz: Vec<f64> = v.iter().copied().filter(|x| *x > 0.0).collect();
    if nz.is_empty() {
        return;
    }
    nz.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let cap = nz[(nz.len() as f64 * 0.95) as usize % nz.len()];
    for x in v.iter_mut() {
        if *x > cap {
            *x = cap;
        }
    }
}

/// Column `k` of the rotation matrix for quaternion `(w, x, y, z)` — i.e. the
/// image of the k-th local axis. For the minor axis this is the splat's
/// (unsigned) surface normal.
fn quat_col(q: [f64; 4], k: usize) -> [f64; 3] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !n.is_finite() || n < 1e-12 {
        return [0.0, 0.0, 0.0];
    }
    let (w, x, y, z) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    match k {
        0 => [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + w * z),
            2.0 * (x * z - w * y),
        ],
        1 => [
            2.0 * (x * y - w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + w * x),
        ],
        _ => [
            2.0 * (x * z + w * y),
            2.0 * (y * z - w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    }
}
