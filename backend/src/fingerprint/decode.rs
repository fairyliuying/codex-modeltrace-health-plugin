//! 指纹库张量解码（移植自上游 v6_portable.py 的 codec 与
//! decode_portable_bank，MIT）。Base64 手写解码，不引入新依赖。

use super::tables::tables;
use serde_json::Value;
use std::collections::HashMap;

fn base64_decode(input: &str) -> Vec<u8> {
    fn val(c: u8) -> u32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc: u32 = 0;
        let mut pad = 0;
        for i in 0..4 {
            acc <<= 6;
            if i < chunk.len() && chunk[i] != b'=' {
                acc |= val(chunk[i]);
            } else {
                pad += 1;
            }
        }
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    out
}

/// unpack_f64：字符串为小端 f64 的 Base64；{"f32": ...} 为小端 f32。
pub(crate) fn unpack_f64(val: &Value) -> Vec<f64> {
    if let Some(obj) = val.as_object() {
        if let Some(f32_b64) = obj.get("f32").and_then(Value::as_str) {
            let raw = base64_decode(f32_b64);
            return raw
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64)
                .collect();
        }
    }
    let raw = base64_decode(val.as_str().unwrap_or_default());
    raw.chunks_exact(8)
        .map(|c| f64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
        .collect()
}

fn unpack_i32(b64: &str) -> Vec<i64> {
    let raw = base64_decode(b64);
    raw.chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as i64)
        .collect()
}

/// 安全解码行缩放量化矩阵（bits=8 时为 i8，否则 i16），
/// 供 v6_portable 兼容门禁与常规解码共用，不因畸形数据 panic。
pub(crate) fn try_unpack_mat(obj: &Value, label: &str) -> Result<Vec<Vec<f64>>, String> {
    let shape = obj
        .get("shape")
        .and_then(Value::as_array)
        .filter(|s| s.len() == 2)
        .ok_or_else(|| format!("v6_portable 量化矩阵 {label} 缺少有效 shape"))?;
    let rows = shape[0].as_u64().ok_or_else(|| format!("{label} rows 无效"))? as usize;
    let cols = shape[1].as_u64().ok_or_else(|| format!("{label} cols 无效"))? as usize;
    if rows == 0 || cols == 0 {
        return Ok(vec![Vec::new(); rows]);
    }
    let scales_raw = base64_decode(
        obj.get("scales")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("v6_portable 量化矩阵 {label} 缺少 scales"))?,
    );
    let scales: Vec<f64> = scales_raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64)
        .collect();
    if scales.len() < rows {
        return Err(format!("v6_portable 量化矩阵 {label} scales 长度不足"));
    }
    let raw = base64_decode(
        obj.get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("v6_portable 量化矩阵 {label} 缺少 data"))?,
    );
    let bits = obj.get("bits").and_then(Value::as_u64).unwrap_or(16);
    let elem_bytes = if bits == 8 { 1 } else { 2 };
    let needed = rows
        .checked_mul(cols)
        .and_then(|n| n.checked_mul(elem_bytes))
        .ok_or_else(|| format!("v6_portable 量化矩阵 {label} 尺寸溢出"))?;
    if raw.len() < needed {
        return Err(format!("v6_portable 量化矩阵 {label} data 长度不足"));
    }
    let mut out = vec![vec![0.0; cols]; rows];
    if bits == 8 {
        for r in 0..rows {
            for c in 0..cols {
                out[r][c] = raw[r * cols + c] as i8 as f64 * scales[r];
            }
        }
    } else {
        for r in 0..rows {
            for c in 0..cols {
                let i = (r * cols + c) * 2;
                out[r][c] = i16::from_le_bytes([raw[i], raw[i + 1]]) as f64 * scales[r];
            }
        }
    }
    Ok(out)
}

/// unpack_mat_i16：行缩放量化矩阵（bits=8 时为 i8，否则 i16），
/// 还原为 q * scales[row] 的 f64 矩阵。
#[allow(dead_code)]
pub(crate) fn unpack_mat(obj: &Value) -> Vec<Vec<f64>> {
    try_unpack_mat(obj, "mat").expect("量化矩阵应有效")
}

fn reshape(flat: Vec<f64>, rows: usize, cols: usize) -> Vec<Vec<f64>> {
    flat.chunks_exact(cols)
        .take(rows)
        .map(|c| c.to_vec())
        .collect()
}

#[derive(Clone)]
pub(crate) struct Spline {
    pub x_max: f64,
    pub y: Vec<f64>,
    pub dy: Vec<f64>,
}

/// eval_psi_spline：三次 Hermite 样条 + 线性尾部。
pub(crate) fn eval_psi_spline(spline: &Spline, x: &[f64]) -> Vec<f64> {
    let n = spline.y.len();
    let h = spline.x_max / (n - 1) as f64;
    x.iter()
        .map(|&xv| {
            if xv < spline.x_max {
                let xi = xv.max(0.0);
                let pos = xi / h;
                let k = (pos.floor() as usize).min(n - 2);
                let t = pos - k as f64;
                let t2 = t * t;
                let t3 = t2 * t;
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + t;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                h00 * spline.y[k]
                    + h10 * h * spline.dy[k]
                    + h01 * spline.y[k + 1]
                    + h11 * h * spline.dy[k + 1]
            } else {
                spline.y[n - 1] + spline.dy[n - 1] * (xv - spline.x_max)
            }
        })
        .collect()
}

pub(crate) struct PvView {
    pub mu0: Vec<f64>,
    pub sc: Vec<f64>,
    pub u_cot: Vec<f64>,
    pub damp_c: f64,
    pub w1: Vec<Vec<f64>>,
    pub q1: Vec<Vec<f64>>,
    pub b1: Vec<f64>,
    pub r1: f64,
    pub w3: Vec<Vec<f64>>,
    pub q3: Vec<Vec<f64>>,
    pub q_shared: bool,
    pub b3: Vec<f64>,
    pub r3: f64,
}

pub(crate) struct OpenEst {
    pub kap1: Vec<f64>,
    pub ln1: Vec<f64>,
    pub kap3: Vec<f64>,
    pub ln3: Vec<f64>,
    pub kh1: Vec<f64>,
    pub lnh1: Vec<f64>,
    pub kh3: Vec<f64>,
    pub lnh3: Vec<f64>,
}

pub(crate) struct VmfChannel {
    pub r: usize,
    pub spline: Spline,
    pub mu0: Vec<f64>,
    pub sc: Vec<f64>,
    pub p_proj: Vec<Vec<f64>>,
    pub offset_sub: Vec<f64>,
    pub m_unit_base: Vec<Vec<f64>>, // M×r
    pub kappa_c: Vec<f64>,
    pub rho_c: Vec<f64>,
    pub rho_sib: Vec<f64>,
    pub eff_n: Vec<f64>,
    pub open_est: OpenEst,
}

pub(crate) struct Krr {
    pub mu: Vec<f64>,
    pub sd: Vec<f64>,
    pub p_krr: Vec<Vec<f64>>,
    pub z_lm: Vec<Vec<f64>>,
    pub bw: f64,
    pub alpha_rbf: Vec<Vec<f64>>, // n_lm×M
    pub alpha_lap: Vec<Vec<f64>>,
    pub h_rbf: Vec<Vec<f64>>,
    pub h_lap: Vec<Vec<f64>>,
}

pub(crate) struct RefPair {
    pub a: usize,
    pub b: usize,
    pub w1: Vec<f64>,
    pub m1: Vec<f64>,
    pub w_map: HashMap<u32, f64>,
    pub emid: f64,
    pub w2: Vec<f64>,
    pub m2: Vec<f64>,
    pub mu_a: Vec<f64>,
    pub mu_b: Vec<f64>,
    pub var2: Vec<f64>,
    pub rel: f64,
}

pub(crate) struct RefEt {
    pub mu_c: Vec<f64>,
    pub sc_c: Vec<f64>,
    pub mu_g: Vec<f64>,
    pub sc_g: Vec<f64>,
    pub pairs: Vec<RefPair>,
}

pub(crate) struct Sb4Scaler {
    pub mu: Vec<f64>,
    pub sc: Vec<f64>,
    pub uc: Vec<Vec<f64>>,
    pub dmps: Vec<f64>,
}

pub(crate) struct Sb4Pair {
    pub a: usize,
    pub b: usize,
    pub ws: Vec<Vec<f64>>,
    pub mids: Vec<Vec<f64>>,
    pub w_map: HashMap<u32, f64>,
    pub emid_s: f64,
    pub bias: f64,
    pub rel: f64,
    #[allow(dead_code)]
    pub vmf_mid: f64,
}

pub(crate) struct DecodedBank {
    pub m: usize,
    pub present_sources: Vec<String>,
    pub hazard: Vec<f64>,
    pub ar_b0: Vec<f64>,
    pub ar_a0: Vec<f64>,
    pub ar_m_base: Vec<Vec<f64>>, // 355×355
    pub rv_coefs: Vec<Vec<f64>>,  // M×355
    pub rv_shared: Vec<f64>,
    pub pvs: Vec<PvView>,
    pub vmfs: Vec<VmfChannel>,
    pub kr: Krr,
    pub ref_et: RefEt,
    pub sb4_scalers: Vec<Sb4Scaler>,
    pub sb4_pairs: Vec<Sb4Pair>,
    pub theta_1: Vec<f64>,
    pub theta_3: Vec<f64>,
    pub tau_1: f64,
    pub tau_2: f64,
    pub tau_3: f64,
}

fn f64_field(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or(0.0)
}

fn w_map_of(pm: &Value) -> HashMap<u32, f64> {
    let wi = pm["wi"].as_str().unwrap_or_default();
    let wv = &pm["wv"];
    if wi.is_empty() {
        return HashMap::new();
    }
    let indices = unpack_i32(wi);
    let values = unpack_f64(wv);
    indices
        .into_iter()
        .zip(values)
        .map(|(i, v)| (i as u32, v))
        .collect()
}

#[allow(dead_code)]
pub(crate) fn decode_portable_bank(portable: &Value) -> DecodedBank {
    try_decode_portable_bank(portable).expect("内置 v6_portable 指纹库应可解码")
}

/// 安全解码 v6_portable 张量库，用于热更新兼容门禁（不 panic）。
pub(crate) fn try_decode_portable_bank(portable: &Value) -> Result<DecodedBank, String> {
    if !portable.is_object() {
        return Err("指纹库缺少 v6_portable 对象，与当前插件算法版本不兼容".to_owned());
    }
    let m = portable
        .get("M")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    if m < 2 {
        return Err("v6_portable 候选模型数 M 无效（至少需要 2 个模型）".to_owned());
    }
    let ar_b0 = unpack_f64(&portable["ar_b0"]);
    let ar_a0 = unpack_f64(&portable["ar_a0"]);
    if ar_b0.len() != 355 || ar_a0.len() < 11 {
        return Err("v6_portable 马尔可夫参数维度与 v6 不兼容".to_owned());
    }
    let t = tables();
    let ar_m_base: Vec<Vec<f64>> = (0..355)
        .map(|u| {
            (0..355)
                .map(|v| {
                    let mut sum = ar_b0[v];
                    for k in 0..11 {
                        sum += t.markov_b(u, v, k) * ar_a0[k];
                    }
                    sum
                })
                .collect()
        })
        .collect();

    let splines: HashMap<usize, Spline> = portable["psi_splines"]
        .as_object()
        .map(|obj| {
            obj.iter()
                .map(|(k, sp)| {
                    (
                        k.parse::<usize>().unwrap_or(0),
                        Spline {
                            x_max: f64_field(sp, "x_max"),
                            y: unpack_f64(&sp["y"]),
                            dy: unpack_f64(&sp["dy"]),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    let pvs_arr = portable
        .get("pvs")
        .and_then(Value::as_array)
        .ok_or_else(|| "v6_portable 缺少 pvs 视角数组".to_owned())?;
    let mut pvs = Vec::with_capacity(pvs_arr.len());
    for (idx, pv) in pvs_arr.iter().enumerate() {
        let q_shared = pv.get("Q").is_some();
        let q = if q_shared {
            try_unpack_mat(&pv["Q"], &format!("pvs[{idx}].Q"))?
        } else {
            Vec::new()
        };
        let q1 = if q_shared {
            q.clone()
        } else {
            try_unpack_mat(&pv["Q1"], &format!("pvs[{idx}].Q1"))?
        };
        let q3 = if q_shared {
            q
        } else {
            try_unpack_mat(&pv["Q3"], &format!("pvs[{idx}].Q3"))?
        };
        pvs.push(PvView {
            mu0: unpack_f64(&pv["mu0"]),
            sc: unpack_f64(&pv["sc"]),
            u_cot: unpack_f64(&pv["u_cot"]),
            damp_c: f64_field(pv, "damp_c"),
            w1: try_unpack_mat(&pv["W1"], &format!("pvs[{idx}].W1"))?,
            q1,
            b1: unpack_f64(&pv["b1"]),
            r1: f64_field(pv, "r1"),
            w3: try_unpack_mat(&pv["W3"], &format!("pvs[{idx}].W3"))?,
            q3,
            q_shared,
            b3: unpack_f64(&pv["b3"]),
            r3: f64_field(pv, "r3"),
        });
    }
    if pvs.is_empty() {
        return Err("v6_portable pvs 为空".to_owned());
    }

    let vmfs_arr = portable
        .get("vmfs")
        .and_then(Value::as_array)
        .ok_or_else(|| "v6_portable 缺少 vmfs 通道数组".to_owned())?;
    let mut vmfs = Vec::with_capacity(vmfs_arr.len());
    for (idx, vm) in vmfs_arr.iter().enumerate() {
        let r = vm.get("r").and_then(Value::as_u64).unwrap_or(0) as usize;
        if r == 0 {
            return Err(format!("v6_portable vmfs[{idx}] 缺少有效维度 r"));
        }
        let est = &vm["open_est"];
        let spline = splines.get(&r).cloned().unwrap_or(Spline {
            x_max: 1.0,
            y: vec![0.0, 0.0],
            dy: vec![0.0, 0.0],
        });
        if spline.y.len() < 2 || spline.dy.len() < spline.y.len() {
            return Err(format!("v6_portable vmfs[{idx}] 样条参数无效"));
        }
        let m_unit_base = reshape(unpack_f64(&vm["M_unit_base"]), m, r);
        if m_unit_base.len() != m {
            return Err(format!("v6_portable vmfs[{idx}].M_unit_base 维度不足"));
        }
        vmfs.push(VmfChannel {
            r,
            spline,
            mu0: unpack_f64(&vm["mu0"]),
            sc: unpack_f64(&vm["sc"]),
            p_proj: try_unpack_mat(&vm["P_proj"], &format!("vmfs[{idx}].P_proj"))?,
            offset_sub: unpack_f64(&vm["offset_sub"]),
            m_unit_base,
            kappa_c: unpack_f64(&vm["kappa_c"]),
            rho_c: unpack_f64(&vm["rho_c"]),
            rho_sib: unpack_f64(&vm["rho_sib"]),
            eff_n: unpack_f64(&vm["eff_n"]),
            open_est: OpenEst {
                kap1: unpack_f64(&est["kap1"]),
                ln1: unpack_f64(&est["ln1"]),
                kap3: unpack_f64(&est["kap3"]),
                ln3: unpack_f64(&est["ln3"]),
                kh1: unpack_f64(&est["kh1"]),
                lnh1: unpack_f64(&est["lnh1"]),
                kh3: unpack_f64(&est["kh3"]),
                lnh3: unpack_f64(&est["lnh3"]),
            },
        });
    }
    if vmfs.is_empty() {
        return Err("v6_portable vmfs 为空".to_owned());
    }

    let kr = portable
        .get("kr_mm")
        .filter(|v| v.is_object())
        .ok_or_else(|| "v6_portable 缺少 kr_mm 对象".to_owned())?;
    let n_lm = kr.get("n_lm").and_then(Value::as_u64).unwrap_or(0) as usize;
    if n_lm == 0 {
        return Err("v6_portable kr_mm.n_lm 无效".to_owned());
    }
    let kr_dec = Krr {
        mu: unpack_f64(&kr["mu"]),
        sd: unpack_f64(&kr["sd"]),
        p_krr: try_unpack_mat(&kr["P_krr"], "kr_mm.P_krr")?,
        z_lm: try_unpack_mat(&kr["Z_lm"], "kr_mm.Z_lm")?,
        bw: f64_field(kr, "bw"),
        alpha_rbf: reshape(unpack_f64(&kr["alpha_rbf"]), n_lm, m),
        alpha_lap: reshape(unpack_f64(&kr["alpha_lap"]), n_lm, m),
        h_rbf: try_unpack_mat(&kr["H_rbf"], "kr_mm.H_rbf")?,
        h_lap: try_unpack_mat(&kr["H_lap"], "kr_mm.H_lap")?,
    };
    if kr_dec.alpha_rbf.len() != n_lm || kr_dec.alpha_lap.len() != n_lm {
        return Err("v6_portable kr_mm 权重矩阵维度不足".to_owned());
    }

    let ref_v = &portable["ref_et"];
    let ref_et = RefEt {
        mu_c: unpack_f64(&ref_v["mu_c"]),
        sc_c: unpack_f64(&ref_v["sc_c"]),
        mu_g: unpack_f64(&ref_v["mu_g"]),
        sc_g: unpack_f64(&ref_v["sc_g"]),
        pairs: ref_v["pairs"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .map(|pm| RefPair {
                        a: pm["a"].as_u64().unwrap_or(0) as usize,
                        b: pm["b"].as_u64().unwrap_or(0) as usize,
                        w1: unpack_f64(&pm["w1"]),
                        m1: unpack_f64(&pm["m1"]),
                        w_map: w_map_of(pm),
                        emid: f64_field(pm, "emid"),
                        w2: unpack_f64(&pm["w2"]),
                        m2: unpack_f64(&pm["m2"]),
                        mu_a: unpack_f64(&pm["mu_a"]),
                        mu_b: unpack_f64(&pm["mu_b"]),
                        var2: unpack_f64(&pm["var2"]),
                        rel: f64_field(pm, "rel"),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    let sb4 = &portable["sref_b4"];
    let sb4_scalers = sb4["scalers"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|s| {
                    let mu = unpack_f64(&s["mu"]);
                    let sc = unpack_f64(&s["sc"]);
                    let (uc, dmps) = if let Some(rc) = s.get("rc").and_then(Value::as_u64) {
                        let rc = rc as usize;
                        if rc > 0 {
                            (
                                reshape(unpack_f64(&s["uc"]), rc, mu.len()),
                                unpack_f64(&s["dmp"]),
                            )
                        } else {
                            (Vec::new(), Vec::new())
                        }
                    } else {
                        let uc_v = unpack_f64(&s["uc"]);
                        let dmp_v = f64_field(s, "dmp");
                        if dmp_v > 0.0 {
                            (vec![uc_v], vec![dmp_v])
                        } else {
                            (Vec::new(), Vec::new())
                        }
                    };
                    Sb4Scaler { mu, sc, uc, dmps }
                })
                .collect()
        })
        .unwrap_or_default();
    let sb4_pairs = sb4["pairs"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|pm| Sb4Pair {
                    a: pm["a"].as_u64().unwrap_or(0) as usize,
                    b: pm["b"].as_u64().unwrap_or(0) as usize,
                    ws: pm["ws"]
                        .as_array()
                        .map(|ws| ws.iter().map(unpack_f64).collect())
                        .unwrap_or_default(),
                    mids: pm["mids"]
                        .as_array()
                        .map(|ms| ms.iter().map(unpack_f64).collect())
                        .unwrap_or_default(),
                    w_map: w_map_of(pm),
                    emid_s: f64_field(pm, "emid_s"),
                    bias: f64_field(pm, "bias"),
                    rel: f64_field(pm, "rel"),
                    vmf_mid: pm.get("vmf_mid").and_then(Value::as_f64).unwrap_or(0.0),
                })
                .collect()
        })
        .unwrap_or_default();

    let present_sources: Vec<String> = portable
        .get("present_sources")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if present_sources.len() != m {
        return Err("v6_portable present_sources 长度与 M 不一致".to_owned());
    }
    let rv_coefs = reshape(unpack_f64(&portable["rv_coefs"]), m, 355);
    if rv_coefs.len() != m {
        return Err("v6_portable rv_coefs 维度与 M×355 不一致".to_owned());
    }
    let hazard = unpack_f64(&portable["hazard"]);
    let rv_shared = unpack_f64(&portable["rv_shared"]);
    let theta_1 = unpack_f64(&portable["theta_1"]);
    let theta_3 = unpack_f64(&portable["theta_3"]);
    if hazard.is_empty() || rv_shared.len() != 355 || theta_1.is_empty() || theta_3.is_empty() {
        return Err("v6_portable 关键参数数组缺失或维度不匹配".to_owned());
    }
    let tau_1 = f64_field(portable, "tau_1");
    let tau_3 = f64_field(portable, "tau_3");

    Ok(DecodedBank {
        m,
        present_sources,
        hazard,
        ar_b0,
        ar_a0,
        ar_m_base,
        rv_coefs,
        rv_shared,
        pvs,
        vmfs,
        kr: kr_dec,
        ref_et,
        sb4_scalers,
        sb4_pairs,
        theta_1,
        theta_3,
        tau_1,
        tau_2: portable
            .get("tau_2")
            .and_then(Value::as_f64)
            .unwrap_or(0.5 * (tau_1 + tau_3)),
        tau_3,
    })
}
