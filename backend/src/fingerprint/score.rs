//! v6 打分引擎（移植自上游 v6_portable.py 的 score_pl_rank_one_portable、
//! _score_pv/vmf/krr_one_packet、evaluate_selective_decision 与
//! score_v6_portable_packet，MIT）。

use super::decode::{eval_psi_spline, DecodedBank, Krr, PvView, VmfChannel};
use super::features_a::{extract_seq_grammar, extract_taboo_fast};
use super::features_b::{
    distinct_order, extract_ar_fisher_from_state, extract_chunk1065, extract_freq_and_replag,
    extract_geometry_fast, extract_markov1497, extract_model_free, extract_sibling_open,
    extract_windowed_cdf_lex_orders, precompute_ar_state, precompute_cdf_marg99,
};
use super::helpers::{col_mean, dot, logsumexp, median, norm, std_pop, var_pop};
use super::tables::{macro_cols, stable_cdf_cols, subliminal_cols, DIMENSION};

const GAMMA_COND_VMF: f64 = 0.38;
const VMF_WEIGHTS_6: [f64; 6] = [0.22, 0.15, 0.15, 0.15, 0.16, 0.17];
const U_UNIFORM_WEIGHT: f64 = 0.20;
const U_SIBLING_WEIGHT: f64 = 0.80;
const ALPHA_SIBLING: f64 = 0.65;
const SIBLING_CLIP: f64 = 6.0;
const DEBIASED_SIB_MASK: [f64; 13] = [
    1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0,
];

pub(crate) struct DecisionInfo {
    pub decision: String,
    pub predicted_source: Option<String>,
    pub reject_reason: Option<String>,
    pub reject_reason_zh: Option<String>,
    #[allow(dead_code)]
    pub top_candidate: String,
    #[allow(dead_code)]
    pub absolute_probability: f64,
    pub runner_up_candidate: Option<String>,
    pub runner_up_probability: f64,
    pub rival_dominance_ratio: f64,
    pub unknown_dominance_ratio: f64,
    pub check_tau_abs: bool,
    pub check_dom_rival: bool,
    pub check_dom_u: bool,
}

pub(crate) struct V6Result {
    pub known_probabilities: Vec<f64>,
    pub conditional_probabilities: Vec<f64>,
    pub raw_scores: Vec<f64>,
    pub unknown_probability: f64,
    pub decision: DecisionInfo,
}

fn logaddexp2(a: f64, b: f64) -> f64 {
    let mx = a.max(b);
    if !mx.is_finite() {
        return mx;
    }
    mx + ((a - mx).exp() + (b - mx).exp()).ln()
}

fn argmax_first(values: &[f64]) -> usize {
    let mut best = 0;
    for i in 1..values.len() {
        if values[i] > values[best] {
            best = i;
        }
    }
    best
}

fn concat(parts: &[&[f64]]) -> Vec<f64> {
    parts.iter().flat_map(|p| p.iter().copied()).collect()
}

fn select_cols(x: &[Vec<f64>], cols: &[usize]) -> Vec<Vec<f64>> {
    x.iter()
        .map(|row| cols.iter().map(|&c| row[c]).collect())
        .collect()
}

fn slice_cols(x: &[Vec<f64>], start: usize, end: usize) -> Vec<Vec<f64>> {
    x.iter().map(|row| row[start..end].to_vec()).collect()
}

fn hstack(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    a.iter()
        .zip(b.iter())
        .map(|(ra, rb)| concat(&[ra, rb]))
        .collect()
}

/// score_pl_rank_one_portable：Plackett-Luce 排名打分。
fn score_pl_rank_one(coefs: &[Vec<f64>], shared: &[f64], order: &[u32]) -> (Vec<f64>, f64) {
    let mut all_b: Vec<&[f64]> = coefs.iter().map(|r| r.as_slice()).collect();
    all_b.push(shared);
    let mut unobs = [true; DIMENSION];
    for &o in order {
        unobs[o as usize] = false;
    }
    let any_unobs = unobs.iter().any(|&u| u);
    let mut scores = Vec::with_capacity(all_b.len());
    for row in &all_b {
        let outside = if any_unobs {
            let vals: Vec<f64> = (0..DIMENSION)
                .filter(|&i| unobs[i])
                .map(|i| row[i])
                .collect();
            logsumexp(&vals)
        } else {
            f64::NEG_INFINITY
        };
        let chosen: Vec<f64> = order.iter().map(|&o| row[o as usize]).collect();
        let n_o = chosen.len();
        let mut suffix = vec![0.0; n_o];
        suffix[n_o - 1] = chosen[n_o - 1];
        for t in (0..n_o - 1).rev() {
            suffix[t] = logaddexp2(suffix[t + 1], chosen[t]);
        }
        let mut sum = 0.0;
        for t in 0..n_o {
            sum += logaddexp2(suffix[t], outside) - chosen[t];
        }
        scores.push(-sum / n_o as f64);
    }
    let pop = scores.pop().unwrap_or(0.0);
    (scores, pop)
}

fn cauchy_radial(raw: &[Vec<f64>], radius: f64) -> Vec<Vec<f64>> {
    let r_safe = radius.max(1e-6);
    raw.iter()
        .map(|row| {
            let u: Vec<f64> = row.iter().map(|v| v / r_safe).collect();
            let rms = (u.iter().map(|v| v * v).sum::<f64>() / u.len() as f64).sqrt();
            let denom = (1.0 + 0.65 * rms * rms).sqrt();
            u.iter().map(|v| 1.35 * v / denom).collect()
        })
        .collect()
}

fn packet_var_col(x: &[Vec<f64>]) -> Vec<f64> {
    if x.is_empty() {
        return Vec::new();
    }
    (0..x[0].len())
        .map(|c| var_pop(&x.iter().map(|r| r[c]).collect::<Vec<_>>()))
        .collect()
}

fn score_pv_one_packet(pv: &PvView, x_pkt: &[Vec<f64>]) -> (Vec<f64>, Vec<f64>) {
    let k = x_pkt.len();
    let mut z: Vec<Vec<f64>> = x_pkt
        .iter()
        .map(|row| {
            row.iter()
                .zip(pv.mu0.iter().zip(pv.sc.iter()))
                .map(|(v, (mu, sc))| (v - mu) / sc)
                .collect()
        })
        .collect();
    if pv.damp_c > 0.0 {
        for row in z.iter_mut() {
            let coeff = pv.damp_c * dot(row, &pv.u_cot);
            for (v, u) in row.iter_mut().zip(pv.u_cot.iter()) {
                *v -= coeff * u;
            }
        }
    }
    let h1 = super::helpers::mat_mat_t(&z, &pv.q1);
    let raw1: Vec<Vec<f64>> = super::helpers::mat_mat_t(&h1, &pv.w1)
        .into_iter()
        .map(|row| row.iter().zip(pv.b1.iter()).map(|(v, b)| v + b).collect())
        .collect();
    let h3 = if pv.q_shared {
        h1
    } else {
        super::helpers::mat_mat_t(&z, &pv.q3)
    };
    let raw3: Vec<Vec<f64>> = super::helpers::mat_mat_t(&h3, &pv.w3)
        .into_iter()
        .map(|row| row.iter().zip(pv.b3.iter()).map(|(v, b)| v + b).collect())
        .collect();
    let t1 = cauchy_radial(&raw1, pv.r1);
    let t3 = cauchy_radial(&raw3, pv.r3);

    if k == 1 {
        let tb: Vec<f64> = t1[0]
            .iter()
            .zip(t3[0].iter())
            .map(|(a, b)| 0.72 * a + 0.28 * b)
            .collect();
        let th: Vec<f64> = tb.iter().map(|v| v.tanh()).collect();
        return (tb, th);
    }
    if k == 2 {
        let tb: Vec<Vec<f64>> = t1
            .iter()
            .zip(t3.iter())
            .map(|(ra, rb)| {
                ra.iter()
                    .zip(rb.iter())
                    .map(|(a, b)| 0.50 * a + 0.50 * b)
                    .collect()
            })
            .collect();
        let m_out = col_mean(&tb);
        let th: Vec<Vec<f64>> = tb
            .iter()
            .map(|row| row.iter().map(|v| v.tanh()).collect())
            .collect();
        let th_mean = col_mean(&th);
        let th_var = packet_var_col(&th);
        let c_out: Vec<f64> = th_mean
            .iter()
            .zip(th_var.iter())
            .map(|(m, v)| m * (1.0 - 0.60 * v).max(0.25))
            .collect();
        return (m_out, c_out);
    }
    let tb: Vec<Vec<f64>> = t1
        .iter()
        .zip(t3.iter())
        .map(|(ra, rb)| {
            ra.iter()
                .zip(rb.iter())
                .map(|(a, b)| 0.30 * a + 0.70 * b)
                .collect()
        })
        .collect();
    let d = tb[0].len();
    let med: Vec<f64> = (0..d)
        .map(|c| median(&tb.iter().map(|r| r[c]).collect::<Vec<_>>()))
        .collect();
    let tb_mean = col_mean(&tb);
    let m_out: Vec<f64> = tb_mean
        .iter()
        .zip(med.iter())
        .map(|(m, md)| 0.65 * m + 0.35 * md)
        .collect();
    let th: Vec<Vec<f64>> = tb
        .iter()
        .map(|row| row.iter().map(|v| v.tanh()).collect())
        .collect();
    let th_mean = col_mean(&th);
    let th_var = packet_var_col(&th);
    let c_out: Vec<f64> = th_mean
        .iter()
        .zip(th_var.iter())
        .map(|(m, v)| m * (1.0 - 0.85 * v).max(0.25))
        .collect();
    (m_out, c_out)
}

fn score_vmf_one_packet(
    vm: &VmfChannel,
    x_pkt: &[Vec<f64>],
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let k = x_pkt.len();
    let m = vm.kappa_c.len();
    let sp = &vm.spline;
    let mu = &vm.m_unit_base;
    let kap_c = &vm.kappa_c;
    let med_kc = median(kap_c);
    let kap_u0: Vec<f64> = kap_c.iter().map(|v| v.min(med_kc * 1.25)).collect();

    let scale_rows = |s: &[f64]| -> Vec<Vec<f64>> {
        mu.iter()
            .zip(s.iter())
            .map(|(row, &sv)| row.iter().map(|v| v * sv).collect())
            .collect()
    };
    let rb = scale_rows(&vm.rho_c);
    let pb0 = eval_psi_spline(sp, &vm.rho_c);
    let rsb = scale_rows(&vm.rho_sib);
    let ps0 = eval_psi_spline(sp, &vm.rho_sib);
    let rho_ring: Vec<f64> = vm
        .rho_sib
        .iter()
        .zip(vm.rho_c.iter())
        .map(|(sib, c)| sib.min(0.52 * c))
        .collect();
    let rring = scale_rows(&rho_ring);
    let pr0 = eval_psi_spline(sp, &rho_ring);

    let log_norm_c: Vec<f64> = eval_psi_spline(sp, kap_c).iter().map(|v| -v).collect();
    let log_norm_u0: Vec<f64> = eval_psi_spline(sp, &kap_u0).iter().map(|v| -v).collect();

    let z: Vec<Vec<f64>> = x_pkt
        .iter()
        .map(|row| {
            row.iter()
                .zip(vm.mu0.iter().zip(vm.sc.iter()))
                .map(|(v, (mu0, sc))| (v - mu0) / sc)
                .collect()
        })
        .collect();
    let zw: Vec<Vec<f64>> = super::helpers::mat_mat_t(&z, &vm.p_proj)
        .into_iter()
        .map(|row| {
            row.iter()
                .zip(vm.offset_sub.iter())
                .map(|(v, o)| v - o)
                .collect()
        })
        .collect();
    let u: Vec<Vec<f64>> = zw
        .iter()
        .map(|row| {
            let denom = norm(row).max(1e-12);
            row.iter().map(|v| v / denom).collect()
        })
        .collect();

    let r = vm.r;
    let mut su = vec![0.0; r];
    for row in &u {
        for (s, v) in su.iter_mut().zip(row.iter()) {
            *s += v;
        }
    }
    let zbar = col_mean(&zw);
    let su_norm = norm(&su);

    let uq_c: Vec<Vec<f64>> = kap_c
        .iter()
        .map(|&kap| su.iter().map(|v| kap * v).collect())
        .collect();
    let norm_of_sum = |base: &[Vec<f64>]| -> Vec<f64> {
        base.iter()
            .zip(uq_c.iter())
            .map(|(b, q)| {
                norm(
                    &b.iter()
                        .zip(q.iter())
                        .map(|(x, y)| x + y)
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    let norm_b = norm_of_sum(&rb);
    let norm_sb = norm_of_sum(&rsb);

    let ll_no_norm: Vec<f64> = eval_psi_spline(sp, &norm_b)
        .iter()
        .zip(pb0.iter())
        .map(|(a, b)| a - b)
        .collect();
    let kf = k as f64;
    let llc: Vec<f64> = log_norm_c
        .iter()
        .zip(ll_no_norm.iter())
        .map(|(ln, ll)| kf * ln + ll)
        .collect();
    let lls: Vec<f64> = log_norm_c
        .iter()
        .zip(eval_psi_spline(sp, &norm_sb).iter().zip(ps0.iter()))
        .map(|(ln, (psi, p0))| kf * ln + psi - p0)
        .collect();
    let su_kap_u0: Vec<f64> = kap_u0.iter().map(|v| su_norm * v).collect();
    let llu0: Vec<f64> = log_norm_u0
        .iter()
        .zip(eval_psi_spline(sp, &su_kap_u0).iter())
        .map(|(ln, psi)| kf * ln + psi)
        .collect();

    let a_u = (U_UNIFORM_WEIGHT / m as f64).ln() + logsumexp(&llu0);
    let b_u = (U_SIBLING_WEIGHT / m as f64).ln() + logsumexp(&lls);
    let llu = logaddexp2(a_u, b_u);
    let coh: Vec<f64> = llc.iter().map(|v| v - llu).collect();

    let norm_ring = norm_of_sum(&rring);
    let su_kap_c: Vec<f64> = kap_c.iter().map(|v| su_norm * v).collect();
    let ll_unif_r = eval_psi_spline(sp, &su_kap_c);
    let ll_halo_r: Vec<f64> = eval_psi_spline(sp, &norm_ring)
        .iter()
        .zip(pr0.iter())
        .map(|(a, b)| a - b)
        .collect();
    let ring: Vec<f64> = ll_no_norm
        .iter()
        .zip(ll_unif_r.iter().zip(ll_halo_r.iter()))
        .map(|(ll, (unif, halo))| ll - logaddexp2(0.28f64.ln() + unif, 0.72f64.ln() + halo))
        .collect();

    let zbar_norm = norm(&zbar).max(1e-12);
    let ubar: Vec<f64> = zbar.iter().map(|v| v / zbar_norm).collect();
    let cos_v = super::helpers::mat_vec(mu, &ubar);
    let est = &vm.open_est;
    let (kap_o, ln_o, kh_o, lnh_o): (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) = if k >= 3 {
        (
            est.kap3.clone(),
            est.ln3.clone(),
            est.kh3.clone(),
            est.lnh3.clone(),
        )
    } else if k == 2 {
        let kap_o: Vec<f64> = est
            .kap1
            .iter()
            .zip(est.kap3.iter())
            .map(|(a, b)| 0.5 * (a + b))
            .collect();
        let kh_o: Vec<f64> = est
            .kh1
            .iter()
            .zip(est.kh3.iter())
            .map(|(a, b)| 0.5 * (a + b))
            .collect();
        let ln_o = eval_psi_spline(sp, &kap_o);
        let lnh_o = eval_psi_spline(sp, &kh_o);
        (kap_o, ln_o, kh_o, lnh_o)
    } else {
        (
            est.kap1.clone(),
            est.ln1.clone(),
            est.kh1.clone(),
            est.lnh1.clone(),
        )
    };
    let ll_c_o: Vec<f64> = kap_o
        .iter()
        .zip(cos_v.iter().zip(ln_o.iter()))
        .map(|(kap, (cos, ln))| kap * cos - ln)
        .collect();
    let ll_h_o: Vec<f64> = kh_o
        .iter()
        .zip(cos_v.iter().zip(lnh_o.iter()))
        .map(|(kh, (cos, ln))| kh * cos - ln)
        .collect();
    let a_m = 0.30f64.ln();
    let b_m = (0.70 / m as f64).ln() + logsumexp(&ll_h_o);
    let ll_u_mix = logaddexp2(a_m, b_m);
    let cent_all: Vec<f64> = ll_c_o.iter().map(|v| v - ll_u_mix).collect();
    let cent_self: Vec<f64> = ll_c_o
        .iter()
        .zip(ll_h_o.iter())
        .map(|(llc_o, llh_o)| llc_o - logaddexp2(a_m, 0.70f64.ln() + llh_o))
        .collect();
    (coh, ring, cent_all, cent_self)
}

fn score_krr_one_packet(kr: &Krr, x_pkt: &[Vec<f64>]) -> Vec<f64> {
    let z_std: Vec<Vec<f64>> = x_pkt
        .iter()
        .map(|row| {
            row.iter()
                .zip(kr.mu.iter().zip(kr.sd.iter()))
                .map(|(v, (mu, sd))| (v - mu) / sd)
                .collect()
        })
        .collect();
    let zq = super::helpers::mat_mat_t(&z_std, &kr.p_krr);
    let n_lm = kr.z_lm.len();
    let l_n2: Vec<f64> = kr.z_lm.iter().map(|row| dot(row, row)).collect();
    let mut kq_rbf: Vec<Vec<f64>> = Vec::with_capacity(zq.len());
    let mut kq_lap: Vec<Vec<f64>> = Vec::with_capacity(zq.len());
    for row in &zq {
        let q_n2 = dot(row, row);
        let mut rbf_row = Vec::with_capacity(n_lm);
        let mut lap_row = Vec::with_capacity(n_lm);
        for (j, lm) in kr.z_lm.iter().enumerate() {
            let dq = (q_n2 + l_n2[j] - 2.0 * dot(row, lm)).max(0.0);
            rbf_row.push((-dq / kr.bw).exp());
            lap_row.push((-(dq / kr.bw).sqrt()).exp());
        }
        kq_rbf.push(rbf_row);
        kq_lap.push(lap_row);
    }
    // fit = Kq @ alpha（alpha 为 n_lm×M）
    let mat_mul = |a: &[Vec<f64>], b: &[Vec<f64>]| -> Vec<Vec<f64>> {
        let cols = b[0].len();
        a.iter()
            .map(|row| {
                (0..cols)
                    .map(|c| row.iter().zip(b.iter()).map(|(v, brow)| v * brow[c]).sum())
                    .collect()
            })
            .collect()
    };
    let fit_rbf = mat_mul(&kq_rbf, &kr.alpha_rbf);
    let fit_lap = mat_mul(&kq_lap, &kr.alpha_lap);
    let kh_rbf = mat_mul(&kq_rbf, &kr.h_rbf);
    let kh_lap = mat_mul(&kq_lap, &kr.h_lap);
    let m = kr.alpha_rbf[0].len();
    let mut sup_sum = vec![0.0; m];
    for qi in 0..zq.len() {
        let ex_rbf: f64 = kq_rbf[qi]
            .iter()
            .zip(kh_rbf[qi].iter())
            .map(|(a, b)| a * b)
            .sum();
        let ex_lap: f64 = kq_lap[qi]
            .iter()
            .zip(kh_lap[qi].iter())
            .map(|(a, b)| a * b)
            .sum();
        let var_rbf = (1.0 - ex_rbf).max(0.0);
        let var_lap = (1.0 - ex_lap).max(0.0);
        for c in 0..m {
            sup_sum[c] += 0.45 * (fit_rbf[qi][c] / (var_rbf + 0.08).sqrt())
                + 0.55 * (fit_lap[qi][c] / (var_lap + 0.08).sqrt());
        }
    }
    sup_sum.iter().map(|v| v / zq.len() as f64).collect()
}

fn fmt_g(v: f64) -> String {
    // 近似 Python 的 :g（阈值量级下与 Rust 默认 Display 一致）
    let s = format!("{v}");
    s
}

pub(crate) fn evaluate_selective_decision(
    known_probs: &[f64],
    p_u: f64,
    present_sources: &[String],
    tau_abs: f64,
    dom_rival: f64,
    dom_u: f64,
) -> DecisionInfo {
    let m = present_sources.len();
    let top_idx = argmax_first(known_probs);
    let p_1 = known_probs[top_idx];
    let (p_2, runner_label) = if m >= 2 {
        let mut masked = known_probs.to_vec();
        masked[top_idx] = -1.0;
        let runner_idx = argmax_first(&masked);
        (
            known_probs[runner_idx],
            Some(present_sources[runner_idx].clone()),
        )
    } else {
        (0.0, None)
    };
    let rival_ratio = p_1 / p_2.max(1e-12);
    let u_ratio = p_1 / p_u.max(1e-12);
    let check_tau = p_1 >= tau_abs;
    let check_rival = rival_ratio >= dom_rival;
    let check_u = u_ratio >= dom_u;
    let (decision, predicted, reason, reason_zh) = if check_tau && check_rival && check_u {
        (
            "accept".to_owned(),
            Some(present_sources[top_idx].clone()),
            None,
            None,
        )
    } else if !check_u {
        (
            "reject".to_owned(),
            None,
            Some("outside_library_or_incompatible".to_owned()),
            Some(format!(
                "首选与未知来源的概率比约为 {u_ratio:.3} 倍，未达到 {} 倍。无法据此断定模型在库外",
                fmt_g(dom_u)
            )),
        )
    } else if !check_rival {
        (
            "reject".to_owned(),
            None,
            Some("insufficient_margin_over_rival".to_owned()),
            Some(format!(
                "首选与 {} 的概率比约为 {rival_ratio:.3} 倍，未达到 {} 倍",
                runner_label.as_deref().unwrap_or_default(),
                fmt_g(dom_rival)
            )),
        )
    } else {
        (
            "reject".to_owned(),
            None,
            Some("below_absolute_probability_floor".to_owned()),
            Some(format!(
                "首选概率约为 {:.2}%，未达到 {}%",
                p_1 * 100.0,
                fmt_g(tau_abs * 100.0)
            )),
        )
    };
    DecisionInfo {
        decision,
        predicted_source: predicted,
        reject_reason: reason,
        reject_reason_zh: reason_zh,
        top_candidate: present_sources[top_idx].clone(),
        absolute_probability: p_1,
        runner_up_candidate: runner_label,
        runner_up_probability: p_2,
        rival_dominance_ratio: rival_ratio,
        unknown_dominance_ratio: u_ratio,
        check_tau_abs: check_tau,
        check_dom_rival: check_rival,
        check_dom_u: check_u,
    }
}

struct PureTuple {
    arr: Vec<u32>,
    ord_a: Vec<u32>,
    fh: Vec<f64>,
    fpl: Vec<f64>,
    fdyn: Vec<f64>,
    fet: (Vec<u32>, Vec<f64>),
    ffreq: Vec<f64>,
    fgeom: Vec<f64>,
    marg99: Vec<f64>,
    f1497: Vec<f64>,
    fchunk: Vec<f64>,
}

fn extract_pure_portable_tuple(seq: &[u32]) -> PureTuple {
    let arr: Vec<u32> = seq
        .iter()
        .copied()
        .filter(|&v| (1..=355).contains(&v))
        .collect();
    let ord_a = distinct_order(&arr);
    let (fh, fpl, fdyn, fet) = extract_model_free(&arr);
    let ffreq = extract_freq_and_replag(&arr);
    let fgeom = extract_geometry_fast(&arr);
    let marg99 = precompute_cdf_marg99(&arr);
    let f1497 = extract_markov1497(&arr);
    let fchunk = extract_chunk1065(&arr);
    PureTuple {
        arr,
        ord_a,
        fh,
        fpl,
        fdyn,
        fet,
        ffreq,
        fgeom,
        marg99,
        f1497,
        fchunk,
    }
}

pub(crate) fn score_v6_portable_packet(
    sequences: &[Vec<u32>],
    decoded: &DecodedBank,
    tau_abs: f64,
    dom_rival: f64,
    dom_u: f64,
) -> Result<V6Result, String> {
    let pi_unknown: f64 = 0.5;
    let mut canon_members: Vec<Vec<u32>> = sequences
        .iter()
        .map(|seq| {
            seq.iter()
                .copied()
                .filter(|&v| (1..=355).contains(&v))
                .collect()
        })
        .collect();
    if canon_members.is_empty() {
        return Err("Empty packet".to_owned());
    }
    canon_members.sort();
    let k = canon_members.len();
    let m = decoded.m;
    let stable_cols = stable_cdf_cols();

    let n_sb4_scalers = decoded.sb4_scalers.len();
    let has_b5 = !decoded.sb4_pairs.is_empty() && n_sb4_scalers == 5;
    let has_b6 = !decoded.sb4_pairs.is_empty() && n_sb4_scalers == 6;

    let mut v1s = Vec::new();
    let mut v2s = Vec::new();
    let mut v3s = Vec::new();
    let mut v4s = Vec::new();
    let mut v5s = Vec::new();
    let mut krrs = Vec::new();
    let mut m14fs = Vec::new();
    let mut cdfs = Vec::new();
    let mut lexs = Vec::new();
    let mut dgs = Vec::new();
    let mut fulls = Vec::new();
    let mut vms = Vec::new();
    let mut geoms = Vec::new();
    let mut ets: Vec<(Vec<u32>, Vec<f64>)> = Vec::new();
    let mut opens = Vec::new();
    let mut fhs = Vec::new();
    let mut taboos = Vec::new();
    let mut grams = Vec::new();
    let mut pl_sum = vec![0.0; m];
    let mut pl_pop_sum = 0.0;

    for tup in &canon_members {
        let p = extract_pure_portable_tuple(tup);
        let far = extract_ar_fisher_from_state(
            &precompute_ar_state(&p.arr),
            &decoded.ar_b0,
            &decoded.ar_a0,
            &decoded.ar_m_base,
        );
        let (fc, fl, ow) =
            extract_windowed_cdf_lex_orders(&p.arr, &p.ord_a, &p.marg99, &decoded.hazard);
        let mut cs_sum = vec![0.0; m];
        let mut ps_sum = 0.0;
        for o in &ow {
            let (cs, ps) = score_pl_rank_one(&decoded.rv_coefs, &decoded.rv_shared, o);
            for (s, v) in cs_sum.iter_mut().zip(cs.iter()) {
                *s += v;
            }
            ps_sum += ps;
        }
        let n_win = ow.len() as f64;
        for (s, v) in pl_sum.iter_mut().zip(cs_sum.iter()) {
            *s += v / n_win;
        }
        pl_pop_sum += ps_sum / n_win;

        v1s.push(fc[..195].to_vec());
        v2s.push(concat(&[&fl, &fc[96..195], &p.ffreq]));
        v3s.push(far.clone());
        v4s.push(concat(&[&p.f1497, &p.fchunk]));
        v5s.push(concat(&[&fc, &p.fdyn, &p.fgeom, &p.fpl]));
        krrs.push(concat(&[&far[..1088], &p.f1497, &fc, &p.fgeom]));
        m14fs.push(concat(&[&p.f1497, &p.ffreq]));

        cdfs.push(fc);
        lexs.push(fl);
        dgs.push(concat(&[&p.fdyn, &p.fgeom]));
        fulls.push(concat(&[&cdfs[cdfs.len() - 1], &p.fpl, &p.fh]));
        vms.push(concat(&[&p.f1497, &p.fchunk[355..]]));
        geoms.push(p.fgeom.clone());
        ets.push(p.fet);
        if has_b5 {
            opens.push(extract_sibling_open(&p.arr, &decoded.hazard));
        }
        if has_b6 {
            fhs.push(p.fh.clone());
            taboos.push(extract_taboo_fast(&p.arr));
            grams.push(extract_seq_grammar(&p.arr));
        }
    }

    let pl_gain: Vec<f64> = pl_sum.iter().map(|v| v - pl_pop_sum).collect();
    let x_cdf = cdfs;
    let x_v3 = v3s;
    let x_b = dgs;
    let x_c = fulls;
    let x_l = lexs;
    let x_m = vms;
    let x_geom = geoms;
    let x_14f = m14fs;

    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for a in 0..m {
        for b in (a + 1)..m {
            pairs.push((a, b));
        }
    }
    let pair_diff = |v: &[f64]| -> Vec<f64> { pairs.iter().map(|&(a, b)| v[a] - v[b]).collect() };

    let pvs = &decoded.pvs;
    let (m1, c1) = score_pv_one_packet(&pvs[0], &v1s);
    let (m2, c2) = score_pv_one_packet(&pvs[1], &v2s);
    let (m3, c3) = score_pv_one_packet(&pvs[2], &x_v3);
    let (m4, c4) = score_pv_one_packet(&pvs[3], &v4s);
    let (m5, c5) = score_pv_one_packet(&pvs[4], &v5s);
    let m_pl = pair_diff(&pl_gain);

    let kr_s = score_krr_one_packet(&decoded.kr, &krrs);
    let med_kr = median(&kr_s);
    let kr_denom = std_pop(&kr_s).max(0.12);
    let kr_z: Vec<f64> = kr_s.iter().map(|v| (v - med_kr) / kr_denom).collect();
    let m_kr = pair_diff(&kr_z);

    let v_inputs: [Vec<Vec<f64>>; 6] = [
        x_v3.clone(),
        select_cols(&x_cdf, &stable_cols),
        x_b.clone(),
        x_c.clone(),
        x_l.clone(),
        x_m.clone(),
    ];
    let mut coh_tot = vec![0.0; m];
    let mut rng_tot = vec![0.0; m];
    let mut cent_all = vec![0.0; m];
    let mut cent_self = vec![0.0; m];
    for (i, vm_ch) in decoded.vmfs.iter().enumerate() {
        let w = VMF_WEIGHTS_6[i];
        let (c_i, r_i, ca_i, cs_i) = score_vmf_one_packet(vm_ch, &v_inputs[i]);
        for j in 0..m {
            coh_tot[j] += w * c_i[j];
            rng_tot[j] += w * r_i[j];
            cent_all[j] += w * ca_i[j];
            cent_self[j] += w * cs_i[j];
        }
    }

    // ET + Subliminal/Macro 兄弟修正
    let b4_covered: std::collections::HashSet<(usize, usize)> =
        decoded.sb4_pairs.iter().map(|pm| (pm.a, pm.b)).collect();
    let ref_et = &decoded.ref_et;
    let r_vmf0: Vec<f64> = coh_tot.iter().map(|v| GAMMA_COND_VMF * v).collect();
    let mut r_vmf = r_vmf0.clone();
    if !ref_et.pairs.is_empty() {
        let lse = logsumexp(&r_vmf0);
        let q0: Vec<f64> = r_vmf0.iter().map(|v| (v - lse).exp()).collect();
        let mut adj = vec![0.0; m];
        let zc_full: Vec<Vec<f64>> = x_cdf
            .iter()
            .map(|row| {
                row.iter()
                    .zip(ref_et.mu_c.iter().zip(ref_et.sc_c.iter()))
                    .map(|(v, (mu, sc))| (v - mu) / sc)
                    .collect()
            })
            .collect();
        let zc = col_mean(&zc_full);
        let zg_full: Vec<Vec<f64>> = x_geom
            .iter()
            .map(|row| {
                row.iter()
                    .zip(ref_et.mu_g.iter().zip(ref_et.sc_g.iter()))
                    .map(|(v, (mu, sc))| (v - mu) / sc)
                    .collect()
            })
            .collect();
        let zg = col_mean(&zg_full);
        let z_sub: Vec<f64> = subliminal_cols().iter().map(|&c| zc[c]).collect();
        let z_macro: Vec<f64> = macro_cols().iter().map(|&c| zc[c]).collect();
        let z_mg = concat(&[&z_macro, &zg]);
        for pm in &ref_et.pairs {
            let (a, b) = (pm.a, pm.b);
            if b4_covered.contains(&(a, b)) || q0[a] + q0[b] < 0.01 {
                continue;
            }
            let mut et_sum = 0.0;
            if !pm.w_map.is_empty() {
                for (c_idx, c_val) in &ets {
                    for (ik, vk) in c_idx.iter().zip(c_val.iter()) {
                        if let Some(w_val) = pm.w_map.get(ik) {
                            et_sum += vk * w_val;
                        }
                    }
                }
            }
            let et_sc = et_sum / k as f64 - pm.emid;
            let s1 =
                0.55 * dot(
                    &z_sub
                        .iter()
                        .zip(pm.m1.iter())
                        .map(|(x, y)| x - y)
                        .collect::<Vec<_>>(),
                    &pm.w1,
                ) + 0.45 * et_sc;
            let s2 = dot(
                &z_mg
                    .iter()
                    .zip(pm.m2.iter())
                    .map(|(x, y)| x - y)
                    .collect::<Vec<_>>(),
                &pm.w2,
            );
            let q2 = [s1, s2];
            let mut lla = 0.0;
            let mut llb = 0.0;
            for i in 0..2 {
                let vk = pm.var2[i] / k as f64;
                lla += -0.5 * (q2[i] - pm.mu_a[i]).powi(2) / vk;
                llb += -0.5 * (q2[i] - pm.mu_b[i]).powi(2) / vk;
            }
            let lam_ab = (ALPHA_SIBLING * pm.rel * (lla - llb)).clamp(-SIBLING_CLIP, SIBLING_CLIP);
            adj[a] += q0[b] * lam_ab;
            adj[b] -= q0[a] * lam_ab;
        }
        r_vmf = r_vmf0.iter().zip(adj.iter()).map(|(x, y)| x + y).collect();
    }

    // 多块兄弟专家（sref_b4）
    let mut b4_pair_mat = vec![vec![0.0; m]; m];
    if !decoded.sb4_pairs.is_empty() {
        let k_gain = k as f64 / (1.0 + (k - 1) as f64 * 0.12);
        let first_mu_len = decoded.sb4_scalers[0].mu.len();
        let raw_blocks: Vec<Vec<Vec<f64>>> = if has_b6 && first_mu_len == 96 {
            vec![
                slice_cols(&x_cdf, 0, 96),
                select_cols(&x_cdf, &stable_cols),
                slice_cols(&x_14f, 355, 1497),
                x_14f.clone(),
                taboos.clone(),
                grams.clone(),
            ]
        } else if has_b6 {
            vec![
                x_cdf.clone(),
                hstack(&fhs, &x_geom),
                x_14f.clone(),
                x_l.clone(),
                taboos.clone(),
                grams.clone(),
            ]
        } else if n_sb4_scalers == 4 && first_mu_len == 96 {
            vec![
                slice_cols(&x_cdf, 0, 96),
                select_cols(&x_cdf, &stable_cols),
                slice_cols(&x_14f, 355, 1497),
                x_14f.clone(),
            ]
        } else if has_b5 {
            vec![
                slice_cols(&x_cdf, 0, 96),
                x_cdf.clone(),
                hstack(&slice_cols(&x_14f, 0, 355), &slice_cols(&x_14f, 1497, 1869)),
                x_l.clone(),
                opens.clone(),
            ]
        } else {
            vec![x_cdf.clone(), x_b.clone(), x_14f.clone(), x_l.clone()]
        };
        let mut zbars: Vec<Vec<f64>> = Vec::new();
        for (x_blk, scaler) in raw_blocks.iter().zip(decoded.sb4_scalers.iter()) {
            let mut z_b: Vec<Vec<f64>> = x_blk
                .iter()
                .map(|row| {
                    row.iter()
                        .zip(scaler.mu.iter().zip(scaler.sc.iter()))
                        .map(|(v, (mu, sc))| (v - mu) / sc)
                        .collect()
                })
                .collect();
            if !scaler.dmps.is_empty() {
                // Z_b -= ((Z_b @ uc.T) * dmps) @ uc
                let proj = super::helpers::mat_mat_t(&z_b, &scaler.uc);
                let scaled: Vec<Vec<f64>> = proj
                    .iter()
                    .map(|row| {
                        row.iter()
                            .zip(scaler.dmps.iter())
                            .map(|(v, d)| v * d)
                            .collect()
                    })
                    .collect();
                let back: Vec<Vec<f64>> = scaled
                    .iter()
                    .map(|row| {
                        let d = scaler.uc[0].len();
                        (0..d)
                            .map(|c| {
                                row.iter()
                                    .zip(scaler.uc.iter())
                                    .map(|(v, uc_row)| v * uc_row[c])
                                    .sum()
                            })
                            .collect()
                    })
                    .collect();
                for (row, brow) in z_b.iter_mut().zip(back.iter()) {
                    for (v, bv) in row.iter_mut().zip(brow.iter()) {
                        *v -= bv;
                    }
                }
            }
            zbars.push(col_mean(&z_b));
        }
        let n_b_use = zbars.len();
        for pm in &decoded.sb4_pairs {
            let (a, b) = (pm.a, pm.b);
            let mut et_sc = 0.0;
            if !pm.w_map.is_empty() {
                let mut et_sum = 0.0;
                for (c_idx, c_val) in &ets {
                    for (ik, vk) in c_idx.iter().zip(c_val.iter()) {
                        if let Some(w_val) = pm.w_map.get(ik) {
                            et_sum += vk * w_val;
                        }
                    }
                }
                et_sc = et_sum / k as f64 - pm.emid_s;
            }
            let mut tot_1 = et_sc + pm.bias;
            for bi in 0..n_b_use {
                tot_1 += dot(
                    &zbars[bi]
                        .iter()
                        .zip(pm.mids[bi].iter())
                        .map(|(x, y)| x - y)
                        .collect::<Vec<_>>(),
                    &pm.ws[bi],
                );
            }
            let llr_k = (pm.rel * k_gain * tot_1).clamp(-9.5, 9.5);
            b4_pair_mat[a][b] = llr_k;
            b4_pair_mat[b][a] = -llr_k;
        }
    }

    let m_vmf = pair_diff(&r_vmf);
    let f_pair_cols: [&Vec<f64>; 13] = [
        &m1, &c1, &m2, &c2, &m3, &c3, &m4, &c4, &m5, &c5, &m_pl, &m_vmf, &m_kr,
    ];
    let (th_use, tau_use): (Vec<f64>, f64) = if k >= 3 {
        (decoded.theta_3.clone(), decoded.tau_3)
    } else if k == 2 {
        (
            decoded
                .theta_1
                .iter()
                .zip(decoded.theta_3.iter())
                .map(|(a, b)| 0.45 * a + 0.55 * b)
                .collect(),
            decoded.tau_2,
        )
    } else {
        (decoded.theta_1.clone(), decoded.tau_1)
    };
    let n_pairs = pairs.len();
    let pair_logits: Vec<f64> = (0..n_pairs)
        .map(|p| {
            f_pair_cols
                .iter()
                .zip(th_use.iter())
                .map(|(col, th)| col[p] * th)
                .sum()
        })
        .collect();
    let mut l_mat = vec![vec![0.0; m]; m];
    for (p, &(a, b)) in pairs.iter().enumerate() {
        l_mat[a][b] = pair_logits[p];
        l_mat[b][a] = -pair_logits[p];
    }
    for pm in &decoded.sb4_pairs {
        let (a, b) = (pm.a, pm.b);
        if pm.rel >= 0.70 {
            let l_debiased = if a < b {
                let p_idx = a * m - (a * (a + 1)) / 2 + (b - a - 1);
                f_pair_cols
                    .iter()
                    .zip(DEBIASED_SIB_MASK.iter().zip(th_use.iter()))
                    .map(|(col, (mask, th))| col[p_idx] * mask * th)
                    .sum::<f64>()
            } else {
                let p_idx = b * m - (b * (b + 1)) / 2 + (a - b - 1);
                -f_pair_cols
                    .iter()
                    .zip(DEBIASED_SIB_MASK.iter().zip(th_use.iter()))
                    .map(|(col, (mask, th))| col[p_idx] * mask * th)
                    .sum::<f64>()
            };
            let lo_ab = 0.25 * l_debiased + 1.20 * b4_pair_mat[a][b];
            l_mat[a][b] = lo_ab;
            l_mat[b][a] = -lo_ab;
        } else {
            let sib_boost = b4_pair_mat[a][b];
            l_mat[a][b] += sib_boost;
            l_mat[b][a] -= sib_boost;
        }
    }
    let raw_cond: Vec<f64> = l_mat
        .iter()
        .map(|row| -logsumexp(&row.iter().map(|v| -v).collect::<Vec<_>>()))
        .collect();
    let scaled_cond: Vec<f64> = raw_cond.iter().map(|v| tau_use * v).collect();
    let lse_scaled = logsumexp(&scaled_cond);
    let log_q_cond: Vec<f64> = scaled_cond.iter().map(|v| v - lse_scaled).collect();
    let top_idx = argmax_first(&scaled_cond);

    let log_prior_odds = ((1.0 - pi_unknown) / pi_unknown).ln();
    let n_top = decoded.vmfs[3].eff_n[top_idx];
    let size_scale = n_top / (n_top + 4.5);
    let lbf_coh = (0.76 * (logsumexp(&coh_tot) - (m as f64).ln())).max(-3.60);
    let (tau_ring, w_krr, krr_flr, cent_thr) = if k >= 3 {
        (1.06 * size_scale, 2.20, 0.12, 1.48 * size_scale)
    } else if k == 2 {
        (0.75 * size_scale, 1.75, 0.11, 1.01 * size_scale)
    } else {
        (0.44 * size_scale, 1.30, 0.10, 0.54 * size_scale)
    };
    let lbf_ring = 0.85 * (rng_tot[top_idx] - tau_ring) + w_krr * (kr_s[top_idx] - krr_flr);
    let cent_lse = logsumexp(&cent_all) - (m as f64).ln();
    let lbf_cent = 0.45 * (0.45 * cent_lse + 0.55 * cent_self[top_idx] - cent_thr);
    let lbf_known_total = 0.44 * lbf_coh + 0.44 * lbf_ring + 0.12 * lbf_cent + log_prior_odds;

    fn logaddexp0(val: f64) -> f64 {
        if val > 0.0 {
            val + (-val).exp().ln_1p()
        } else {
            val.exp().ln_1p()
        }
    }
    let log_p_u = -logaddexp0(lbf_known_total);
    let log_p_known = -logaddexp0(-lbf_known_total);
    let mut joint_lp: Vec<f64> = log_q_cond.iter().map(|v| log_p_known + v).collect();
    joint_lp.push(log_p_u);
    let lse_joint = logsumexp(&joint_lp);
    let mut probs: Vec<f64> = joint_lp.iter().map(|v| (v - lse_joint).exp()).collect();
    let prob_sum: f64 = probs.iter().sum();
    probs.iter_mut().for_each(|p| *p /= prob_sum);
    let known_probs: Vec<f64> = probs[..m].to_vec();
    let p_u = probs[m];
    let mut cond_probs: Vec<f64> = log_q_cond.iter().map(|v| v.exp()).collect();
    let cond_sum: f64 = cond_probs.iter().sum();
    cond_probs.iter_mut().for_each(|p| *p /= cond_sum);

    let decision = evaluate_selective_decision(
        &known_probs,
        p_u,
        &decoded.present_sources,
        tau_abs,
        dom_rival,
        dom_u,
    );
    Ok(V6Result {
        known_probabilities: known_probs,
        conditional_probabilities: cond_probs,
        raw_scores: scaled_cond,
        unknown_probability: p_u,
        decision,
    })
}
