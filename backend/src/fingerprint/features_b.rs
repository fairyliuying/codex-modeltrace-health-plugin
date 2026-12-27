//! 特征提取（B 组）：移植自上游 ModelTrace `v6_portable.py` 第 738–1514 行
//! （MIT 许可，numpy float64 语义逐行对齐）。
//!
//! 约定：`arr` 为 1..=355 的数字序列（原值，非 0-based；内部下标自行 -1）；
//! `order` 为 0-based 下标序列；`hazard` 长度 355。矩阵为行主序
//! `Vec<Vec<f64>>`，浮点求和按下标升序，var/std 为总体口径（ddof=0）。
//!
//! 各函数输出维度：
//! - `distinct_order`：不同值个数（≤355）
//! - `precompute_cdf_marg99`：99
//! - `fast_extract_cdf225`：225
//! - `fast_full_residual`：1065（3×355）
//! - `extract_sibling_open`：2105
//! - `extract_windowed_cdf_lex_orders`：225、1065 与窗口 order 列表
//! - `extract_model_free`：222、383、539 与稀疏事件（下标、值）
//! - `extract_freq_and_replag`：372
//! - `extract_geometry_fast`：436
//! - `extract_markov1497`：1497
//! - `extract_chunk1065`：1065
//! - `extract_ar_fisher_from_state`：1148

use std::collections::HashMap;

use super::features_a::extract_sparse_seq_events;
use super::helpers::{argsort_stable, col_mean, dot, logsumexp, mean, norm, std_pop};
use super::tables::{leg_poly_matrix, tables, DIMENSION};

/// 上游 `_RES_SCALES`（v6_portable.py 第 344 行）。
const RES_SCALES: [f64; 3] = [16.0, 64.0, 1e10];
/// 上游 `_LAG_BINS_EDGE`（v6_portable.py 第 345 行）。
const LAG_BINS_EDGE: [usize; 10] = [1, 2, 4, 8, 16, 32, 64, 128, 256, 400];

/// 值 v（1..=355）对应的 0-based 下标；越界值钳制（上游对此未定义）。
fn zidx(v: u32) -> usize {
    (v.saturating_sub(1) as usize).min(DIMENSION - 1)
}

/// np.bincount(indices, minlength)（float64 计数；下标超限时按 numpy 语义扩长）。
fn bincount_f64(indices: &[usize], minlength: usize) -> Vec<f64> {
    let len = indices
        .iter()
        .max()
        .map_or(minlength, |&m| minlength.max(m + 1));
    let mut out = vec![0.0; len];
    for &i in indices {
        out[i] += 1.0;
    }
    out
}

/// np.bincount(indices, weights=weights, minlength)。
fn bincount_weighted(indices: &[usize], weights: &[f64], minlength: usize) -> Vec<f64> {
    let len = indices
        .iter()
        .max()
        .map_or(minlength, |&m| minlength.max(m + 1));
    let mut out = vec![0.0; len];
    for (k, &i) in indices.iter().enumerate() {
        out[i] += weights[k];
    }
    out
}

/// np.sign：正 1、负 -1、零 0（区别于 f64::signum 对 +0.0 返回 1）。
fn sign_np(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// 布尔均值 count/total；total=0 时为 NaN，对齐 np.mean(空数组)。
fn mean_bool(count: usize, total: usize) -> f64 {
    count as f64 / total as f64
}

/// split_chunks（第 738 行）：把序列尽量均分成 k 块，前 rem 块多一个。
pub(crate) fn split_chunks<T>(arr: &[T], k: usize) -> Vec<&[T]> {
    let n = arr.len();
    let base = n / k;
    let rem = n % k;
    let mut out = Vec::with_capacity(k);
    let mut pos = 0usize;
    for i in 0..k {
        let sz = base + usize::from(i < rem);
        out.push(&arr[pos..pos + sz]);
        pos += sz;
    }
    out
}

/// quantile_linear（第 751 行）：排序后线性插值分位数。
pub(crate) fn quantile_linear(vals: &[f64], qs: &[f64]) -> Vec<f64> {
    if vals.is_empty() {
        // 上游对空输入会索引报错；这里返回零向量避免 panic。
        return vec![0.0; qs.len()];
    }
    let mut s = vals.to_vec();
    s.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    qs.iter()
        .map(|&q| {
            let idx = q * (n - 1) as f64;
            let lo = idx.floor() as usize;
            let hi = (lo + 1).min(n - 1);
            s[lo] + (idx - lo as f64) * (s[hi] - s[lo])
        })
        .collect()
}

/// corrcoef_1d（第 763 行）：皮尔逊相关，分母过小返回 0。
pub(crate) fn corrcoef_1d(a: &[f64], b: &[f64]) -> f64 {
    if a.len() < 2 {
        return 0.0;
    }
    let ma = mean(a);
    let mb = mean(b);
    let da: Vec<f64> = a.iter().map(|x| x - ma).collect();
    let db: Vec<f64> = b.iter().map(|x| x - mb).collect();
    let den = (dot(&da, &da) * dot(&db, &db)).sqrt();
    if den > 1e-12 {
        dot(&da, &db) / den
    } else {
        0.0
    }
}

/// distinct_order（第 772 行）：首次出现顺序的 0-based 下标序列，
/// 越界值（不在 1..=355）跳过，与上游一致。
pub(crate) fn distinct_order(arr: &[u32]) -> Vec<u32> {
    let mut seen = [false; DIMENSION];
    let mut order = Vec::new();
    for &v in arr {
        if (1..=DIMENSION as u32).contains(&v) {
            let z = (v - 1) as usize;
            if !seen[z] {
                seen[z] = true;
                order.push(z as u32);
            }
        }
    }
    order
}

/// precompute_cdf_marg99（第 783 行）：边际基与跳跃幂的指数加权均值，99 维
/// （marg 29×3 + jumps 4×3）。
pub(crate) fn precompute_cdf_marg99(arr: &[u32]) -> Vec<f64> {
    let t = tables();
    let marg_mat: Vec<&[f64]> = arr
        .iter()
        .map(|&v| t.marg_basis[zidx(v)].as_slice())
        .collect();
    let jumps_mat: Vec<[f64; 4]> = arr
        .windows(2)
        .map(|w| {
            let d = (w[1] as f64 - w[0] as f64).abs() / 355.0;
            [d, d * d, d * d * d, d * d * d * d]
        })
        .collect();

    let mut parts: Vec<f64> = Vec::with_capacity(99);
    // 先 marg_mat（29 列），后 jumps_mat（4 列），各按 tau ∈ {16, 64, 1e9}。
    for tau in [16.0, 64.0, 1e9] {
        parts.extend(weighted_col_mean(&marg_mat, 29, tau));
    }
    let jump_rows: Vec<&[f64]> = jumps_mat.iter().map(|r| r.as_slice()).collect();
    for tau in [16.0, 64.0, 1e9] {
        parts.extend(weighted_col_mean(&jump_rows, 4, tau));
    }
    parts
}

/// w = exp(-i/tau) 归一化后 w @ mat；空矩阵返回零向量（对齐上游空乘积）。
fn weighted_col_mean(mat: &[&[f64]], cols: usize, tau: f64) -> Vec<f64> {
    let mut w: Vec<f64> = (0..mat.len()).map(|i| (-(i as f64) / tau).exp()).collect();
    let sum: f64 = w.iter().sum();
    if sum != 0.0 {
        for x in &mut w {
            *x /= sum;
        }
    }
    let mut out = vec![0.0; cols];
    for (i, row) in mat.iter().enumerate() {
        for (o, &v) in out.iter_mut().zip(row.iter()) {
            *o += w[i] * v;
        }
    }
    out
}

/// fast_extract_cdf225（第 797 行）：225 维 = res 残差 96 + marg99 + PIT 30。
pub(crate) fn fast_extract_cdf225(order: &[u32], marg99: &[f64], hazard: &[f64]) -> Vec<f64> {
    let t = tables();
    let n = order.len();
    if n == 0 {
        // 上游对空 order 形状不成立；返回零向量避免 panic。
        return vec![0.0; 225];
    }
    let ord: Vec<usize> = order
        .iter()
        .map(|&v| (v as usize).min(DIMENSION - 1))
        .collect();
    // prev = [177, order[:-1]]
    let prev: Vec<usize> = std::iter::once(177usize)
        .chain(ord[..n - 1].iter().copied())
        .collect();
    let jump_sel: Vec<usize> = (0..n).map(|i| t.inv_jump[prev[i]][ord[i]]).collect();
    let chosen: Vec<f64> = ord.iter().map(|&o| hazard[o]).collect();
    let hazard_sum: f64 = hazard.iter().sum();
    // total[i] = max(sum(hazard) - cumsum(chosen)[i-1], 1e-9)，i=0 时减 0。
    let mut total = Vec::with_capacity(n);
    let mut cum_chosen = 0.0;
    for i in 0..n {
        total.push((hazard_sum - cum_chosen).max(1e-9));
        cum_chosen += chosen[i];
    }

    // wb = hazard[:,None] * res_basis；wb2 = hazard[:,None] * res_basis^2（355×32）
    let mut wb_sum = vec![0.0; 32];
    let mut wb2_sum = vec![0.0; 32];
    for v in 0..DIMENSION {
        for j in 0..32 {
            let b = t.res_basis[v][j];
            wb_sum[j] += hazard[v] * b;
            wb2_sum[j] += hazard[v] * (b * b);
        }
    }
    // already[i] = sum_{s<i} wb[order[s]]；residual / variance 逐行计算。
    let mut residual: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut variance: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut already = vec![0.0; 32];
    let mut already2 = vec![0.0; 32];
    for i in 0..n {
        let mut res_row = vec![0.0; 32];
        let mut var_row = vec![0.0; 32];
        for j in 0..32 {
            let expectation = (wb_sum[j] - already[j]) / total[i];
            var_row[j] =
                ((wb2_sum[j] - already2[j]) / total[i] - expectation * expectation).max(0.0);
            res_row[j] = t.res_basis[ord[i]][j] - expectation;
        }
        residual.push(res_row);
        variance.push(var_row);
        for j in 0..32 {
            let b = t.res_basis[ord[i]][j];
            already[j] += hazard[ord[i]] * b;
            already2[j] += hazard[ord[i]] * (b * b);
        }
    }

    let mut out: Vec<f64> = Vec::with_capacity(225);
    for tau in RES_SCALES {
        let w: Vec<f64> = (0..n).map(|i| (-(i as f64) / tau).exp()).collect();
        for j in 0..32 {
            let mut num = 0.0;
            let mut den = 0.0;
            for i in 0..n {
                num += w[i] * residual[i][j];
                den += (w[i] * w[i]) * variance[i][j];
            }
            out.push(num / (den + 0.1).sqrt());
        }
    }
    out.extend_from_slice(marg99);

    // prob[i][v] = hazard[v]/total[i]（当 i <= rank_pos[v]），行归一化。
    let mut rank_pos = vec![n; DIMENSION];
    for (i, &o) in ord.iter().enumerate() {
        rank_pos[o] = i;
    }
    let mut prob: Vec<Vec<f64>> = Vec::with_capacity(n);
    for i in 0..n {
        let mut row: Vec<f64> = (0..DIMENSION)
            .map(|v| {
                if i <= rank_pos[v] {
                    hazard[v] / total[i]
                } else {
                    0.0
                }
            })
            .collect();
        let row_sum: f64 = row.iter().sum();
        for x in &mut row {
            *x /= row_sum;
        }
        prob.push(row);
    }

    // 五组排序下的 (upper, sel_mass)：3 组 CDF 置换、jump 序、hazard 序。
    let h_perm = argsort_stable(hazard);
    let mut inv_h_perm = vec![0usize; h_perm.len()];
    for (i, &p) in h_perm.iter().enumerate() {
        inv_h_perm[p] = i;
    }
    // 每组给出每行 mass 的列序 perm 与选中位置 sel_ix。
    let mut groups: Vec<(Vec<Vec<usize>>, Vec<usize>)> = Vec::with_capacity(5);
    for g in 0..3 {
        let perm = &t.cdf_perms[g];
        let inv_p = &t.inv_cdf_perms[g];
        groups.push((
            vec![perm.clone(); n],
            ord.iter().map(|&o| inv_p[o]).collect(),
        ));
    }
    groups.push((
        prev.iter().map(|&p| t.jump_order[p].clone()).collect(),
        jump_sel,
    ));
    groups.push((
        vec![h_perm.clone(); n],
        ord.iter().map(|&o| inv_h_perm[o]).collect(),
    ));

    // u_mat / s_mat：n×5
    let mut u_mat = vec![vec![0.0; 5]; n];
    let mut s_mat = vec![vec![0.0; 5]; n];
    for (g, (perms, sel_ix)) in groups.iter().enumerate() {
        for i in 0..n {
            let perm = &perms[i];
            let s_ix = sel_ix[i];
            let mut cum = 0.0;
            for &col in &perm[..=s_ix] {
                cum += prob[i][col];
            }
            u_mat[i][g] = cum;
            s_mat[i][g] = prob[i][perm[s_ix]];
        }
    }

    // Legendre 递推：P_hi[0..=7]、P_lo[0..=7]，每个为 n×5。
    let hi: Vec<Vec<f64>> = u_mat
        .iter()
        .map(|row| row.iter().map(|&u| 2.0 * u - 1.0).collect())
        .collect();
    let lo: Vec<Vec<f64>> = u_mat
        .iter()
        .zip(s_mat.iter())
        .map(|(u_row, s_row)| {
            u_row
                .iter()
                .zip(s_row.iter())
                .map(|(&u, &s)| 2.0 * (u - s) - 1.0)
                .collect()
        })
        .collect();
    let legendre_stack = |x: &[Vec<f64>]| -> Vec<Vec<Vec<f64>>> {
        let mut p: Vec<Vec<Vec<f64>>> = vec![vec![vec![1.0; 5]; n], x.to_vec()];
        for k in 1..7usize {
            let kf = k as f64;
            let mut next = vec![vec![0.0; 5]; n];
            for i in 0..n {
                for c in 0..5 {
                    next[i][c] = ((2.0 * kf + 1.0) * x[i][c] * p[k][i][c] - kf * p[k - 1][i][c])
                        / (kf + 1.0);
                }
            }
            p.push(next);
        }
        p
    };
    let p_hi = legendre_stack(&hi);
    let p_lo = legendre_stack(&lo);

    let w16: Vec<f64> = (0..n).map(|i| (-(i as f64) / 16.0).exp()).collect();
    let w16_sq_sum: f64 = w16.iter().map(|x| x * x).sum();
    // pit_cols[deg-1] 为长度 5；上游 stack(axis=1).ravel() 即按列 g 外层、
    // deg 内层展开，故 pit_vec[g*6 + (deg-1)]。
    let mut pit_vec = vec![0.0; 30];
    for deg in 1..=6usize {
        let denom_d = 2.0 * (2.0 * deg as f64 + 1.0);
        let scale = (w16_sq_sum / (2.0 * deg as f64 + 1.0) + 0.1).sqrt();
        for g in 0..5 {
            let mut acc = 0.0;
            for i in 0..n {
                let inv_s = 1.0 / s_mat[i][g].max(1e-12);
                let coord = ((p_hi[deg + 1][i][g] - p_hi[deg - 1][i][g])
                    - (p_lo[deg + 1][i][g] - p_lo[deg - 1][i][g]))
                    / denom_d
                    * inv_s;
                acc += w16[i] * coord;
            }
            pit_vec[g * 6 + (deg - 1)] = acc / scale;
        }
    }
    out.extend_from_slice(&pit_vec);
    out
}

/// full residual 的公共核心（fast_full_residual 与 extract_sibling_open 共用，
/// 仅 tau 集合与方差偏移不同）。返回每个 tau 一条 355 维向量。
fn full_residual_parts(
    order: &[u32],
    hazard: &[f64],
    taus: &[f64],
    var_offset: f64,
) -> Vec<Vec<f64>> {
    let n = order.len();
    let ord: Vec<usize> = order
        .iter()
        .map(|&v| (v as usize).min(DIMENSION - 1))
        .collect();
    let hazard_sum: f64 = hazard.iter().sum();
    let mut total = Vec::with_capacity(n);
    let mut cum_chosen = 0.0;
    for &o in &ord {
        total.push((hazard_sum - cum_chosen).max(1e-12));
        cum_chosen += hazard[o];
    }
    let mut m_steps = vec![n; DIMENSION];
    for (i, &o) in ord.iter().enumerate() {
        m_steps[o] = i + 1;
    }

    let mut parts = Vec::with_capacity(taus.len());
    for &tau in taus {
        let w: Vec<f64> = (0..n).map(|i| (-(i as f64) / tau).exp()).collect();
        // A/B/C 长度 n+1：[0, cumsum(...)]
        let mut a_cum = vec![0.0; n + 1];
        let mut b_cum = vec![0.0; n + 1];
        let mut c_cum = vec![0.0; n + 1];
        for i in 0..n {
            let w2 = w[i] * w[i];
            a_cum[i + 1] = a_cum[i] + w[i] / total[i];
            b_cum[i + 1] = b_cum[i] + w2 / total[i];
            c_cum[i + 1] = c_cum[i] + w2 / (total[i] * total[i]);
        }
        let mut num: Vec<f64> = (0..DIMENSION)
            .map(|v| -hazard[v] * a_cum[m_steps[v]])
            .collect();
        for (i, &o) in ord.iter().enumerate() {
            num[o] += w[i];
        }
        let part: Vec<f64> = (0..DIMENSION)
            .map(|v| {
                let var = (hazard[v] * b_cum[m_steps[v]]
                    - (hazard[v] * hazard[v]) * c_cum[m_steps[v]])
                    .max(0.0);
                num[v] / (var + var_offset).sqrt()
            })
            .collect();
        parts.push(part);
    }
    parts
}

/// fast_full_residual（第 868 行）：1065 维（3 个 tau × 355）。
pub(crate) fn fast_full_residual(order: &[u32], hazard: &[f64]) -> Vec<f64> {
    full_residual_parts(order, hazard, &RES_SCALES, 0.1).concat()
}

/// extract_sibling_open（第 888 行）：2105 维 =
/// 3 个 tau × (355+64+36+10) 的早期开局直方图 + 2×355 的 PL 残差。
pub(crate) fn extract_sibling_open(arr: &[u32], hazard: &[f64]) -> Vec<f64> {
    let lp = arr.len().min(360);
    let sub = &arr[..lp];
    let z0: Vec<usize> = sub.iter().map(|&v| zidx(v)).collect();
    let b64: Vec<usize> = z0.iter().map(|&z| (z * 64) / DIMENSION).collect();
    let dec: Vec<usize> = sub.iter().map(|&v| (v / 10) as usize).collect();
    let m10: Vec<usize> = sub.iter().map(|&v| (v % 10) as usize).collect();

    let mut parts: Vec<f64> = Vec::with_capacity(2105);
    for tau in [3.0, 10.0, 35.0] {
        let mut wn: Vec<f64> = (0..lp).map(|i| (-(i as f64) / tau).exp()).collect();
        let sum: f64 = wn.iter().sum();
        if sum != 0.0 {
            for x in &mut wn {
                *x /= sum;
            }
        }
        for (idx, minlength, eps) in [
            (&z0, DIMENSION, 1e-4),
            (&b64, 64, 1e-3),
            (&dec, 36, 1e-3),
            (&m10, 10, 2e-3),
        ] {
            let bc = bincount_weighted(idx, &wn, minlength);
            parts.extend(bc.iter().map(|&c| (c + eps).sqrt()));
        }
    }
    let order = distinct_order(sub);
    for part in full_residual_parts(&order, hazard, &[4.5, 10.0], 0.08) {
        parts.extend_from_slice(&part);
    }
    parts
}

/// extract_windowed_cdf_lex_orders（第 928 行）：长序列分窗平均，
/// 返回 (fc 225, fl 1065, 窗口 order 列表)。
pub(crate) fn extract_windowed_cdf_lex_orders(
    arr: &[u32],
    order: &[u32],
    marg99: &[f64],
    hazard: &[f64],
) -> (Vec<f64>, Vec<f64>, Vec<Vec<u32>>) {
    if arr.len() <= 460 {
        return (
            fast_extract_cdf225(order, marg99, hazard),
            fast_full_residual(order, hazard),
            vec![order.to_vec()],
        );
    }
    // math.floor(len/325 + 0.5)，与上游一致（避开半值舍入差异）。
    let n_win = ((arr.len() as f64 / 325.0 + 0.5).floor() as usize).max(2);
    let chunks = split_chunks(arr, n_win);
    let mut cdfs: Vec<Vec<f64>> = Vec::new();
    let mut lexs: Vec<Vec<f64>> = Vec::new();
    let mut ords_w: Vec<Vec<u32>> = Vec::new();
    for ch in chunks {
        if ch.len() >= 50 {
            let ord_c = distinct_order(ch);
            let m99_c = precompute_cdf_marg99(ch);
            cdfs.push(fast_extract_cdf225(&ord_c, &m99_c, hazard));
            lexs.push(fast_full_residual(&ord_c, hazard));
            ords_w.push(ord_c);
        }
    }
    if cdfs.is_empty() {
        return (
            fast_extract_cdf225(order, marg99, hazard),
            fast_full_residual(order, hazard),
            vec![order.to_vec()],
        );
    }
    (col_mean(&cdfs), col_mean(&lexs), ords_w)
}

/// periodogram16（第 960 行）：16 谐波显式 cos/sin 周期图，归一化功率。
pub(crate) fn periodogram16(zc_scaled: &[f64]) -> Vec<f64> {
    let mut pwr = vec![0.0; 16];
    for (m, p) in pwr.iter_mut().enumerate() {
        let coeff = 2.0 * std::f64::consts::PI * (m + 1) as f64 / 34.0;
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, &z) in zc_scaled.iter().enumerate() {
            let ang = coeff * i as f64;
            re += z * ang.cos();
            im += z * ang.sin();
        }
        *p = re * re + im * im;
    }
    let sum: f64 = pwr.iter().sum();
    pwr.iter().map(|&p| p / (sum + 1e-9)).collect()
}

/// extract_model_free（第 972 行）：返回 (fh 222, fpl 383, fdyn 539, 稀疏事件)。
pub(crate) fn extract_model_free(
    arr: &[u32],
) -> (Vec<f64>, Vec<f64>, Vec<f64>, (Vec<u32>, Vec<f64>)) {
    let t = tables();
    let l = arr.len();
    let lf = l as f64;
    let af: Vec<f64> = arr.iter().map(|&v| v as f64).collect();
    let z0: Vec<usize> = arr.iter().map(|&v| zidx(v)).collect();

    let cnt = bincount_f64(&z0, DIMENSION);
    let ent_tok = {
        let mut acc = 0.0;
        for &c in &cnt {
            let p = c / lf;
            if p > 0.0 {
                acc += p * p.ln();
            }
        }
        -acc / (DIMENSION as f64).ln()
    };

    let bin16 = |z: usize| ((z * 16) / DIMENSION).min(15);
    let b16: Vec<usize> = z0.iter().map(|&z| bin16(z)).collect();
    let h16: Vec<f64> = bincount_f64(&b16, 16)
        .iter()
        .map(|&c| ((c + 0.10) / (lf + 1.6)).sqrt())
        .collect();
    let h_mod10: Vec<f64> = bincount_f64(
        &arr.iter().map(|&v| (v % 10) as usize).collect::<Vec<_>>(),
        10,
    )
    .iter()
    .map(|&c| ((c + 0.10) / (lf + 1.0)).sqrt())
    .collect();
    let h_tens: Vec<f64> = bincount_f64(
        &arr.iter()
            .map(|&v| ((v / 10) % 10) as usize)
            .collect::<Vec<_>>(),
        10,
    )
    .iter()
    .map(|&c| ((c + 0.10) / (lf + 1.0)).sqrt())
    .collect();
    let h_hund: Vec<f64> = bincount_f64(
        &arr.iter().map(|&v| (v / 100) as usize).collect::<Vec<_>>(),
        4,
    )
    .iter()
    .map(|&c| ((c + 0.10) / (lf + 0.4)).sqrt())
    .collect();

    // seg_edges[s] = floor(s*L/4)（s<4），seg_edges[4] = L。
    let seg_edges: Vec<usize> = (0..5)
        .map(|s| {
            if s < 4 {
                (s as f64 * lf / 4.0).floor() as usize
            } else {
                l
            }
        })
        .collect();
    let mut seg_h16: Vec<Vec<f64>> = Vec::with_capacity(4);
    let mut seg_means: Vec<f64> = Vec::with_capacity(4);
    let mut seg_stds: Vec<f64> = Vec::with_capacity(4);
    for s in 0..4 {
        let sub = &z0[seg_edges[s]..seg_edges[s + 1]];
        if !sub.is_empty() {
            let sb16: Vec<usize> = sub.iter().map(|&z| bin16(z)).collect();
            seg_h16.push(
                bincount_f64(&sb16, 16)
                    .iter()
                    .map(|&c| ((c + 0.10) / (sub.len() as f64 + 1.6)).sqrt())
                    .collect(),
            );
            let sub_f: Vec<f64> = sub.iter().map(|&z| z as f64).collect();
            seg_means.push(mean(&sub_f) / DIMENSION as f64);
            seg_stds.push(std_pop(&sub_f) / DIMENSION as f64);
        } else {
            seg_h16.push(vec![0.25; 16]);
            seg_means.push(0.5);
            seg_stds.push(0.28);
        }
    }

    let diffs: Vec<f64> = af.windows(2).map(|w| w[1] - w[0]).collect();
    let adiffs: Vec<f64> = diffs.iter().map(|d| d.abs()).collect();
    let n_step = diffs.len().max(1) as f64;
    let step_signs = [
        diffs.iter().filter(|&&d| d < 0.0).count() as f64 / n_step,
        diffs.iter().filter(|&&d| d == 0.0).count() as f64 / n_step,
        diffs.iter().filter(|&&d| d > 0.0).count() as f64 / n_step,
    ];
    let d_quant = if !adiffs.is_empty() {
        let scaled: Vec<f64> = adiffs.iter().map(|d| d / DIMENSION as f64).collect();
        quantile_linear(&scaled, &[0.1, 0.25, 0.5, 0.75, 0.9, 0.98])
    } else {
        vec![0.0; 6]
    };
    let small_steps: Vec<f64> = [1.0, 2.0, 3.0, 5.0, 10.0, 20.0, 50.0]
        .iter()
        .map(|&k| mean_bool(adiffs.iter().filter(|&&d| d <= k).count(), adiffs.len()))
        .collect();

    let b8: Vec<usize> = z0.iter().map(|&z| ((z * 8) / DIMENSION).min(7)).collect();
    let mut markov8 = vec![0.0; 64];
    for w in b8.windows(2) {
        markov8[w[0] * 8 + w[1]] += 1.0;
    }
    let markov8: Vec<f64> = markov8
        .iter()
        .map(|&c| ((c + 0.10) / (n_step + 6.4)).sqrt())
        .collect();

    let m10: Vec<usize> = arr.iter().map(|&v| (v % 10) as usize).collect();
    let mut mod10_tr = vec![0.0; 100];
    for w in m10.windows(2) {
        mod10_tr[w[0] * 10 + w[1]] += 1.0;
    }
    let mod10_tr: Vec<f64> = mod10_tr
        .iter()
        .map(|&c| ((c + 0.05) / (n_step + 5.0)).sqrt())
        .collect();

    let mean_af = mean(&af);
    let zc: Vec<f64> = af.iter().map(|x| x - mean_af).collect();
    let denom = dot(&zc, &zc) + 1e-9;
    let acf: Vec<f64> = (1..=8usize)
        .map(|lag| {
            if l > lag {
                dot(&zc[..l - lag], &zc[lag..]) / denom
            } else {
                0.0
            }
        })
        .collect();

    // 重复间隔：seen 记录每个值的上一次位置（上游 dict 语义）。
    let mut seen: HashMap<u32, usize> = HashMap::new();
    let mut rep_lags: Vec<usize> = Vec::new();
    let mut first_dup_pos = 1.0;
    let mut found_dup = false;
    for (idx_pos, &val) in arr.iter().enumerate() {
        if let Some(&prev_pos) = seen.get(&val) {
            if !found_dup {
                first_dup_pos = idx_pos as f64 / lf;
                found_dup = true;
            }
            rep_lags.push(idx_pos - prev_pos);
        }
        seen.insert(val, idx_pos);
    }
    let n_uniq = seen.len() as f64;
    let uniq_ratio = n_uniq / lf;
    let expected_uniq =
        DIMENSION as f64 * (1.0 - ((DIMENSION as f64 - 1.0) / DIMENSION as f64).powf(lf));
    let coupon_excess = (n_uniq - expected_uniq) / lf.sqrt().max(1.0);
    let mut lag_hist = vec![0.0; LAG_BINS_EDGE.len() + 1];
    if !rep_lags.is_empty() {
        for &lg in &rep_lags {
            let mut bi = 0usize;
            for &edge in &LAG_BINS_EDGE {
                if lg >= edge {
                    bi += 1;
                } else {
                    break;
                }
            }
            lag_hist[bi] += 1.0;
        }
        let denom_lags = rep_lags.len() as f64;
        for x in &mut lag_hist {
            *x /= denom_lags;
        }
    }

    let u_grid: Vec<f64> = (1..20).map(|i| 0.05 * i as f64).collect();
    let scaled_af: Vec<f64> = af.iter().map(|x| (x - 0.5) / DIMENSION as f64).collect();
    let emp_cdf: Vec<f64> = quantile_linear(&scaled_af, &u_grid)
        .iter()
        .zip(u_grid.iter())
        .map(|(q, u)| q - u)
        .collect();
    let zc_scaled: Vec<f64> = zc.iter().map(|x| x / DIMENSION as f64).collect();
    let spec_bins = periodogram16(&zc_scaled);

    let turn_rate = if diffs.len() >= 2 {
        mean_bool(
            diffs.windows(2).filter(|w| w[0] * w[1] < 0.0).count(),
            diffs.len() - 1,
        )
    } else {
        0.5
    };

    let mut f_h: Vec<f64> = Vec::with_capacity(222);
    f_h.extend_from_slice(&h16);
    f_h.extend_from_slice(&h_mod10);
    f_h.extend_from_slice(&h_tens);
    f_h.extend_from_slice(&h_hund);
    f_h.extend_from_slice(&seg_h16[0]);
    f_h.extend_from_slice(&seg_h16[1]);
    f_h.extend_from_slice(&seg_means);
    f_h.extend_from_slice(&seg_stds);
    f_h.extend_from_slice(&step_signs);
    f_h.extend_from_slice(&d_quant);
    f_h.extend_from_slice(&small_steps);
    f_h.extend_from_slice(&markov8);
    f_h.extend_from_slice(&acf);
    f_h.extend_from_slice(&[
        (lf / 200.0).ln(),
        lf / 400.0,
        uniq_ratio,
        coupon_excess,
        ent_tok,
        first_dup_pos,
        rep_lags.len() as f64 / lf,
        turn_rate,
    ]);
    f_h.extend_from_slice(&lag_hist);
    f_h.extend_from_slice(&emp_cdf);
    f_h.extend_from_slice(&spec_bins);

    // f_pl：Plackett–Luce 顺序特征，383 维。
    let order = distinct_order(arr);
    let m = order.len();
    let mf = m as f64;
    let order_f: Vec<f64> = order.iter().map(|&o| o as f64).collect();
    let mut f_pl = vec![0.0; DIMENSION + 28];
    for (i, &o) in order.iter().enumerate() {
        let w_rank = 1.0 - i as f64 / mf.max(1.0);
        f_pl[o as usize] = w_rank - (0.5 * mf / DIMENSION as f64);
    }
    let unobs = (DIMENSION as f64 - mf) / DIMENSION as f64;
    let pos: Vec<f64> = (0..m).map(|i| i as f64).collect();
    let order_diffs: Vec<i64> = order
        .windows(2)
        .map(|w| w[1] as i64 - w[0] as i64)
        .collect();
    let h_last = if m > 0 { t.h_cum[m - 1] } else { 0.0 };
    let first_o = order_f.first().copied().unwrap_or(0.0);
    let last_o = order_f.last().copied().unwrap_or(0.0);
    let pl_stats: [f64; 16] = [
        mf / DIMENSION as f64,
        unobs,
        ((mf + 1.0) / 200.0).ln(),
        mean(&order_f) / DIMENSION as f64 - 0.5,
        std_pop(&order_f) / DIMENSION as f64,
        first_o / DIMENSION as f64 - 0.5,
        last_o / DIMENSION as f64 - 0.5,
        mean(&order_f[..10.min(m)]) / DIMENSION as f64 - 0.5,
        mean(&order_f[..30.min(m)]) / DIMENSION as f64 - 0.5,
        mean(&order_f[m.saturating_sub(30)..]) / DIMENSION as f64 - 0.5,
        if m >= 3 {
            corrcoef_1d(&pos, &order_f)
        } else {
            0.0
        },
        if m >= 2 {
            mean(
                &order_f
                    .windows(2)
                    .map(|w| (w[1] - w[0]).abs())
                    .collect::<Vec<_>>(),
            ) / DIMENSION as f64
        } else {
            0.0
        },
        if m >= 2 {
            mean_bool(order_diffs.iter().filter(|&&d| d == 1).count(), m - 1)
        } else {
            0.0
        },
        if m >= 2 {
            mean_bool(order_diffs.iter().filter(|&&d| d == -1).count(), m - 1)
        } else {
            0.0
        },
        if m >= 2 {
            mean_bool(order_diffs.iter().filter(|&&d| d.abs() <= 5).count(), m - 1)
        } else {
            0.0
        },
        h_last / 6.5,
    ];
    f_pl[DIMENSION..DIMENSION + 16].copy_from_slice(&pl_stats);
    for q in 0..12usize {
        let lo_q = (q as f64 * mf / 12.0).floor() as usize;
        let hi_q = if q < 11 {
            ((q + 1) as f64 * mf / 12.0).floor() as usize
        } else {
            m
        };
        let sub_o = &order_f[lo_q..hi_q];
        f_pl[DIMENSION + 16 + q] = if !sub_o.is_empty() {
            mean(sub_o) / DIMENSION as f64 - 0.5
        } else {
            0.0
        };
    }

    // f_dyn：转移矩阵抽样 + mod10 转移 + 后半段直方图 + 计数抽样，539 维。
    let b32: Vec<usize> = z0.iter().map(|&z| ((z * 32) / DIMENSION).min(31)).collect();
    let mut tr32 = vec![0.0; 32 * 32];
    for w in b32.windows(2) {
        tr32[w[0] * 32 + w[1]] += 1.0;
    }
    let tr32: Vec<f64> = tr32
        .iter()
        .map(|&c| ((c + 0.02) / (n_step + 32.0 * 32.0 * 0.02)).sqrt())
        .collect();
    let mut tr16_l2 = vec![0.0; 16 * 16];
    if l >= 3 {
        for i in 0..l - 2 {
            tr16_l2[b16[i] * 16 + b16[i + 2]] += 1.0;
        }
    }
    let tr16_l2: Vec<f64> = tr16_l2
        .iter()
        .map(|&c| ((c + 0.05) / (l.saturating_sub(2).max(1) as f64 + 256.0 * 0.05)).sqrt())
        .collect();
    let mut f_dyn: Vec<f64> = Vec::with_capacity(539);
    f_dyn.extend(tr32.iter().step_by(4).copied());
    f_dyn.extend(tr16_l2.iter().step_by(2).copied());
    f_dyn.extend_from_slice(&mod10_tr);
    f_dyn.extend_from_slice(&seg_h16[2]);
    f_dyn.extend_from_slice(&seg_h16[3]);
    f_dyn.extend(
        cnt.iter()
            .step_by(16)
            .map(|&c| ((c + 0.1) / (lf + 35.5)).sqrt()),
    );

    let sparse = extract_sparse_seq_events(arr);
    (f_h, f_pl, f_dyn, sparse)
}

/// extract_freq_and_replag（第 1128 行）：372 维 =
/// 全频直方图 355 + 重数直方图 7 + 漂移/重复标量 5 + 间隔分位数 5。
pub(crate) fn extract_freq_and_replag(arr: &[u32]) -> Vec<f64> {
    let l = arr.len();
    let lf = l as f64;
    let z0: Vec<usize> = arr.iter().map(|&v| zidx(v)).collect();
    let c_all = bincount_f64(&z0, DIMENSION);
    let h_all: Vec<f64> = c_all
        .iter()
        .map(|&c| ((c + 0.10) / (lf + 0.10 * DIMENSION as f64)).sqrt())
        .collect();
    let half = l / 2;
    let c1 = bincount_f64(&z0[..half], DIMENSION);
    let c2 = bincount_f64(&z0[half..], DIMENSION);
    let h1: Vec<f64> = c1
        .iter()
        .map(|&c| ((c + 0.05) / (half.max(1) as f64 + 0.05 * DIMENSION as f64)).sqrt())
        .collect();
    let h2: Vec<f64> = c2
        .iter()
        .map(|&c| ((c + 0.05) / ((l - half).max(1) as f64 + 0.05 * DIMENSION as f64)).sqrt())
        .collect();
    let h_diff: Vec<f64> = h1.iter().zip(h2.iter()).map(|(a, b)| a - b).collect();
    let drift_l2 = norm(&h_diff);
    let drift_cos = dot(&h1, &h2) / (norm(&h1) * norm(&h2) + 1e-12);
    let mut mult_hist: Vec<f64> = (0..6)
        .map(|k| c_all.iter().filter(|&&c| c == k as f64).count() as f64)
        .collect();
    mult_hist.push(c_all.iter().filter(|&&c| c >= 6.0).count() as f64);
    for x in &mut mult_hist {
        *x /= DIMENSION as f64;
    }

    let mut last_pos: HashMap<u32, usize> = HashMap::new();
    let mut lags: Vec<usize> = Vec::new();
    let mut imm_rep = 0usize;
    for (i, &x) in arr.iter().enumerate() {
        if let Some(&prev) = last_pos.get(&x) {
            let lg = i - prev;
            lags.push(lg);
            if lg <= 3 {
                imm_rep += 1;
            }
        }
        last_pos.insert(x, i);
    }
    let rep_rate = lags.len() as f64 / l.max(1) as f64;
    let mean_lag = if !lags.is_empty() {
        mean(&lags.iter().map(|&x| x as f64).collect::<Vec<_>>()) / lf
    } else {
        1.0
    };
    let q_lag = if !lags.is_empty() {
        let scaled: Vec<f64> = lags.iter().map(|&x| x as f64 / lf).collect();
        quantile_linear(&scaled, &[0.1, 0.25, 0.5, 0.75, 0.9])
    } else {
        vec![1.0; 5]
    };

    let mut out: Vec<f64> = Vec::with_capacity(372);
    out.extend_from_slice(&h_all);
    out.extend_from_slice(&mult_hist);
    out.extend_from_slice(&[
        drift_l2,
        drift_cos,
        rep_rate,
        imm_rep as f64 / l.max(1) as f64,
        mean_lag,
    ]);
    out.extend_from_slice(&q_lag);
    out
}

/// extract_geometry_fast（第 1157 行）：436 维几何/秩/置换模式特征。
pub(crate) fn extract_geometry_fast(arr: &[u32]) -> Vec<f64> {
    let t = tables();
    let n = arr.len();
    if n == 0 {
        // 上游对空输入会报错；返回零向量避免 panic。
        return vec![0.0; 436];
    }
    let nf = n as f64;
    let af: Vec<f64> = arr.iter().map(|&v| v as f64).collect();
    let u: Vec<f64> = af.iter().map(|x| (x - 0.5) / 355.0).collect();
    let x: Vec<f64> = u.iter().map(|&ui| 2.0 * ui - 1.0).collect();

    // 平均并列秩（整数字母表上的精确 O(n) 计算）。
    let z0: Vec<usize> = arr.iter().map(|&v| zidx(v)).collect();
    let cnt = bincount_f64(&z0, DIMENSION);
    let mut avg_rank = vec![0.0; DIMENSION];
    let mut cum = 0.0;
    for v in 0..DIMENSION {
        cum += cnt[v];
        avg_rank[v] = cum - cnt[v] + 0.5 * (cnt[v] + 1.0);
    }
    let r: Vec<f64> = z0.iter().map(|&z| (avg_rank[z] - 0.5) / nf).collect();
    let rx: Vec<f64> = r.iter().map(|&ri| 2.0 * ri - 1.0).collect();

    let mut feats: Vec<f64> = Vec::with_capacity(436);
    let p_leg = leg_poly_matrix(&x, 16);
    feats.extend_from_slice(&col_mean(&p_leg));
    for k in [1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0] {
        let mut cos_sum = 0.0;
        let mut sin_sum = 0.0;
        for &ui in &u {
            let ang = 2.0 * std::f64::consts::PI * k * ui;
            cos_sum += ang.cos();
            sin_sum += ang.sin();
        }
        feats.push(cos_sum / nf);
        feats.push(sin_sum / nf);
    }

    let qs: Vec<f64> = (1..20).map(|i| 0.05 * i as f64).collect();
    let uq = quantile_linear(&u, &qs);
    feats.extend(uq.iter().zip(qs.iter()).map(|(a, b)| a - b));
    feats.extend_from_slice(&[
        mean(&u),
        std_pop(&u),
        uq[14] - uq[4],
        uq[17] - uq[1],
        mean_bool(u.iter().filter(|&&ui| ui < 0.05).count(), n),
        mean_bool(u.iter().filter(|&&ui| ui > 0.95).count(), n),
        mean_bool(u.iter().filter(|&&ui| ui > 0.45 && ui < 0.55).count(), n),
        (nf / 200.0).ln(),
    ]);

    let mean_af = mean(&af);
    let std_af = std_pop(&af);
    let z: Vec<f64> = af.iter().map(|v| (v - mean_af) / (std_af + 1e-9)).collect();
    let mean_r = mean(&r);
    let std_r = std_pop(&r);
    let rz: Vec<f64> = r.iter().map(|v| (v - mean_r) / (std_r + 1e-9)).collect();

    for lag in [1usize, 2, 3, 4, 5, 6, 8, 10, 12, 16, 24, 32] {
        if n > lag {
            let m = (n - lag) as f64;
            let mut s_lr = 0.0;
            let mut s_llr = 0.0;
            let mut s_lrr = 0.0;
            let mut s_llrr = 0.0;
            let mut s_ad = 0.0;
            let mut s_d2 = 0.0;
            let mut s_d3 = 0.0;
            let mut s_sign = 0.0;
            let mut c_small02 = 0usize;
            let mut c_small10 = 0usize;
            let mut s_rlrr = 0.0;
            for i in 0..n - lag {
                let lv = x[i];
                let rv = x[i + lag];
                let dv = u[i + lag] - u[i];
                s_lr += lv * rv;
                s_llr += (lv * lv) * rv;
                s_lrr += lv * (rv * rv);
                s_llrr += (lv * lv) * (rv * rv);
                s_ad += dv.abs();
                s_d2 += dv * dv;
                s_d3 += dv * dv * dv;
                s_sign += sign_np(dv);
                if dv.abs() < 0.02 {
                    c_small02 += 1;
                }
                if dv.abs() < 0.10 {
                    c_small10 += 1;
                }
                s_rlrr += rx[i] * rx[i + lag];
            }
            feats.extend_from_slice(&[
                dot(&z[..n - lag], &z[lag..]) / m,
                dot(&rz[..n - lag], &rz[lag..]) / m,
                s_lr / m,
                s_llr / m,
                s_lrr / m,
                s_llrr / m,
                s_ad / m,
                s_d2 / m,
                s_d3 / m,
                s_sign / m,
                c_small02 as f64 / m,
                c_small10 as f64 / m,
                s_rlrr / m,
            ]);
        } else {
            feats.extend_from_slice(&[0.0; 13]);
        }
    }

    for a in [&x, &rx] {
        for lag in [1usize, 2] {
            if n > lag {
                let m = (n - lag) as f64;
                let mut s_lr = 0.0;
                let mut s_llr = 0.0;
                let mut s_lrr = 0.0;
                let mut s_llrr = 0.0;
                let mut s_ad = 0.0;
                let mut s_d2 = 0.0;
                let mut s_d3 = 0.0;
                let mut s_sign = 0.0;
                let mut c_small = 0usize;
                for i in 0..n - lag {
                    let lv = a[i];
                    let rv = a[i + lag];
                    let dv = rv - lv;
                    s_lr += lv * rv;
                    s_llr += (lv * lv) * rv;
                    s_lrr += lv * (rv * rv);
                    s_llrr += (lv * lv) * (rv * rv);
                    s_ad += dv.abs();
                    s_d2 += dv * dv;
                    s_d3 += dv * dv * dv;
                    s_sign += sign_np(dv);
                    if dv.abs() < 0.1 {
                        c_small += 1;
                    }
                }
                feats.extend_from_slice(&[
                    s_lr / m,
                    s_llr / m,
                    s_lrr / m,
                    s_llrr / m,
                    s_ad / m,
                    s_d2 / m,
                    s_d3 / m,
                    s_sign / m,
                    c_small as f64 / m,
                ]);
            } else {
                feats.extend_from_slice(&[0.0; 9]);
            }
        }
        for blk in split_chunks(a.as_slice(), 4) {
            if blk.len() >= 2 {
                let df: Vec<f64> = blk.windows(2).map(|w| w[1] - w[0]).collect();
                feats.extend_from_slice(&[
                    mean(blk),
                    std_pop(blk),
                    mean(&df.iter().map(|d| d.abs()).collect::<Vec<_>>()),
                    mean_bool(df.iter().filter(|&&d| d > 0.0).count(), df.len()),
                ]);
            } else {
                feats.extend_from_slice(&[0.0; 4]);
            }
        }
        let bins: Vec<usize> = a
            .iter()
            .map(|&ai| (((ai + 1.0) * 2.0).floor() as i64).clamp(0, 3) as usize)
            .collect();
        let mut pair_counts = vec![0.0; 16];
        for w in bins.windows(2) {
            pair_counts[w[0] * 4 + w[1]] += 1.0;
        }
        let denom = n.saturating_sub(1).max(1) as f64;
        feats.extend(pair_counts.iter().map(|&c| c / denom));
    }

    if n >= 4 {
        // 三元置换模式（稳定序：按 (值, 位置) 排序）。
        let n3 = n - 2;
        let mut c3_cnt = [0usize; 27];
        let mut tie3 = 0usize;
        for s in 0..n3 {
            let vals = [arr[s], arr[s + 1], arr[s + 2]];
            if vals[0] == vals[1] || vals[1] == vals[2] || vals[0] == vals[2] {
                tie3 += 1;
            }
            let mut idx3 = [0usize, 1, 2];
            idx3.sort_by_key(|&j| (vals[j], j));
            c3_cnt[idx3[0] * 9 + idx3[1] * 3 + idx3[2]] += 1;
        }
        for p in &t.perms3 {
            feats.push(c3_cnt[p[0] * 9 + p[1] * 3 + p[2]] as f64 / n3 as f64);
        }
        feats.push(tie3 as f64 / n3 as f64);

        let n4 = n - 3;
        let mut c4_cnt = [0usize; 256];
        let mut tie4 = 0usize;
        for s in 0..n4 {
            let vals = [arr[s], arr[s + 1], arr[s + 2], arr[s + 3]];
            if vals[0] == vals[1]
                || vals[0] == vals[2]
                || vals[0] == vals[3]
                || vals[1] == vals[2]
                || vals[1] == vals[3]
                || vals[2] == vals[3]
            {
                tie4 += 1;
            }
            let mut idx4 = [0usize, 1, 2, 3];
            idx4.sort_by_key(|&j| (vals[j], j));
            c4_cnt[idx4[0] * 64 + idx4[1] * 16 + idx4[2] * 4 + idx4[3]] += 1;
        }
        for p in &t.perms4 {
            feats.push(c4_cnt[p[0] * 64 + p[1] * 16 + p[2] * 4 + p[3]] as f64 / n4 as f64);
        }
        feats.push(tie4 as f64 / n4 as f64);
    } else {
        feats.extend_from_slice(&[0.0; 32]);
    }

    let dig_seqs: [Vec<i64>; 2] = [
        arr.iter().map(|&v| (v % 10) as i64).collect(),
        arr.iter().map(|&v| ((v / 10) % 10) as i64).collect(),
    ];
    for dig in &dig_seqs {
        for lag in [1usize, 2, 4, 8] {
            if n > lag {
                // md = ((dig[lag:] - dig[:-lag]) % 10 + 10) % 10，即 rem_euclid。
                let md: Vec<usize> = (0..n - lag)
                    .map(|i| (dig[i + lag] - dig[i]).rem_euclid(10) as usize)
                    .collect();
                let bc = bincount_f64(&md, 10);
                feats.extend(bc.iter().map(|&c| c / md.len() as f64));
            } else {
                feats.extend_from_slice(&[0.1; 10]);
            }
        }
    }

    if n >= 3 {
        let dz: Vec<f64> = z.windows(2).map(|w| w[1] - w[0]).collect();
        let m = (dz.len() - 1) as f64;
        let mut s_prod = 0.0;
        let mut s_absdiff = 0.0;
        let mut c_signdiff = 0usize;
        let mut s_abssum = 0.0;
        let mut s_absdiff2 = 0.0;
        for i in 0..dz.len() - 1 {
            s_prod += dz[i] * dz[i + 1];
            s_absdiff += dz[i].abs() - dz[i + 1].abs();
            if sign_np(dz[i]) != sign_np(dz[i + 1]) {
                c_signdiff += 1;
            }
            s_abssum += (dz[i + 1] + dz[i]).abs();
            s_absdiff2 += (dz[i + 1] - dz[i]).abs();
        }
        feats.extend_from_slice(&[
            s_prod / m,
            s_absdiff / m,
            c_signdiff as f64 / m,
            s_abssum / m,
            s_absdiff2 / m,
        ]);
    } else {
        feats.extend_from_slice(&[0.0; 5]);
    }

    feats
}

/// _rh 助手：sqrt((bincount + 0.5) / sum)，上游 extract_markov1497 内嵌函数。
fn rh_hist(vals: &[usize], sz: usize) -> Vec<f64> {
    let c: Vec<f64> = bincount_f64(vals, sz).iter().map(|&x| x + 0.5).collect();
    let sum: f64 = c.iter().sum();
    c.iter().map(|&x| (x / sum).sqrt()).collect()
}

/// extract_markov1497（第 1317 行）：1497 维 =
/// 355 + 4×16 + 10 + 3×(256+100)。
pub(crate) fn extract_markov1497(arr: &[u32]) -> Vec<f64> {
    let z0: Vec<usize> = arr.iter().map(|&v| zidx(v)).collect();
    let mut pieces: Vec<f64> = Vec::with_capacity(1497);
    pieces.extend_from_slice(&rh_hist(&z0, 355));
    for ch in split_chunks(arr, 4) {
        let vals: Vec<usize> = ch.iter().map(|&v| (zidx(v) * 16) / 355).collect();
        pieces.extend_from_slice(&rh_hist(&vals, 16));
    }
    let digs: Vec<usize> = arr.iter().map(|&v| (v % 10) as usize).collect();
    pieces.extend_from_slice(&rh_hist(&digs, 10));
    let bins: Vec<usize> = z0.iter().map(|&z| (z * 16) / 355).collect();
    for lag in [1usize, 2, 4] {
        if arr.len() > lag {
            let bin_pairs: Vec<usize> = (0..arr.len() - lag)
                .map(|i| 16 * bins[i] + bins[i + lag])
                .collect();
            pieces.extend_from_slice(&rh_hist(&bin_pairs, 256));
            let dig_pairs: Vec<usize> = (0..arr.len() - lag)
                .map(|i| 10 * digs[i] + digs[i + lag])
                .collect();
            pieces.extend_from_slice(&rh_hist(&dig_pairs, 100));
        } else {
            pieces.extend_from_slice(&vec![1.0 / 16.0; 256]);
            pieces.extend_from_slice(&vec![0.1; 100]);
        }
    }
    pieces
}

/// extract_chunk1065（第 1338 行）：三块直方图的正交组合，1065 维。
pub(crate) fn extract_chunk1065(arr: &[u32]) -> Vec<f64> {
    let hs: Vec<Vec<f64>> = split_chunks(arr, 3)
        .iter()
        .map(|ch| {
            let vals: Vec<usize> = ch.iter().map(|&v| zidx(v)).collect();
            rh_hist(&vals, 355)
        })
        .collect();
    let (a, b, c) = (&hs[0], &hs[1], &hs[2]);
    let mut out: Vec<f64> = Vec::with_capacity(1065);
    out.extend((0..355).map(|i| (a[i] + b[i] + c[i]) / 3.0f64.sqrt()));
    out.extend((0..355).map(|i| (a[i] - c[i]) / 2.0f64.sqrt()));
    out.extend((0..355).map(|i| (a[i] - 2.0 * b[i] + c[i]) / 6.0f64.sqrt()));
    out
}

/// AR 预计算状态（上游 precompute_ar_state 第 1347 行的元组）：
/// z0 为 0-based 序列；lag_b / occ_c 为 L×355 的间隔桶与出现次数（封顶 2）；
/// ap_lo / ap_hi 为算术预测区间（长度 L-2，钳制到 0..=355）；
/// (ap_r2, ap_c2) 为算术预测命中的 (行, 列) 坐标。
pub(crate) struct ArState {
    pub(crate) z0: Vec<usize>,
    pub(crate) lag_b: Vec<Vec<i32>>,
    pub(crate) occ_c: Vec<Vec<i32>>,
    pub(crate) ap_lo: Vec<i32>,
    pub(crate) ap_hi: Vec<i32>,
    pub(crate) ap_r2: Vec<usize>,
    pub(crate) ap_c2: Vec<usize>,
}

/// precompute_ar_state（第 1347 行）。
pub(crate) fn precompute_ar_state(arr: &[u32]) -> ArState {
    let t = tables();
    let z0: Vec<usize> = arr.iter().map(|&v| zidx(v)).collect();
    let l = z0.len();

    // occ_before[i][v] = v 在位置 i 之前出现的次数（封顶 2）；
    // last_seen[i][v] = v 在位置 i 之前的最近位置，未出现为 -10000。
    let mut occ_c: Vec<Vec<i32>> = Vec::with_capacity(l);
    let mut lag_b: Vec<Vec<i32>> = Vec::with_capacity(l);
    let mut counts = [0i32; DIMENSION];
    let mut last_seen = [-10000i64; DIMENSION];
    for i in 0..l {
        occ_c.push(counts.iter().map(|&c| c.min(2)).collect());
        lag_b.push(
            (0..DIMENSION)
                .map(|v| {
                    let lag_clipped = (i as i64 - last_seen[v]).clamp(0, 51) as usize;
                    t.lag_bucket_lut[lag_clipped]
                })
                .collect(),
        );
        counts[z0[i]] += 1;
        last_seen[z0[i]] = i as i64;
    }

    // 算术预测：targ[k] = 2*z0[k+1] - z0[k]，预测 z0[k+2] 落在 targ±2 内。
    let mut ap_lo: Vec<i32> = Vec::new();
    let mut ap_hi: Vec<i32> = Vec::new();
    let mut ap_r2: Vec<usize> = Vec::new();
    let mut ap_c2: Vec<usize> = Vec::new();
    if l >= 3 {
        for k in 0..l - 2 {
            let targ = 2 * z0[k + 1] as i64 - z0[k] as i64;
            ap_lo.push((targ - 2).clamp(0, 355) as i32);
            ap_hi.push((targ + 3).clamp(0, 355) as i32);
            for off in -2i64..=2 {
                let col = targ + off;
                if (0..355).contains(&col) {
                    ap_r2.push(k + 2);
                    ap_c2.push(col as usize);
                }
            }
        }
    }

    ArState {
        z0,
        lag_b,
        occ_c,
        ap_lo,
        ap_hi,
        ap_r2,
        ap_c2,
    }
}

/// extract_ar_fisher_from_state（第 1403 行）：1148 维 =
/// token 残差 3×355 + 动力学残差 3×20 + 标量 23。
/// beta0 长度 355，alpha0 长度至少 20（用 [11..20]），m_base 为 355×355。
pub(crate) fn extract_ar_fisher_from_state(
    state: &ArState,
    beta0: &[f64],
    alpha0: &[f64],
    m_base: &[Vec<f64>],
) -> Vec<f64> {
    let t = tables();
    let z0 = &state.z0;
    let l = z0.len();
    if l == 0 {
        // 上游对空序列会索引报错；返回零向量避免 panic。
        return vec![0.0; 1148];
    }
    let a_hi = |idx: usize| alpha0.get(11 + idx).copied().unwrap_or(0.0);
    let lag_w_lut = [0.0, a_hi(0), a_hi(1), a_hi(2), a_hi(3), a_hi(4), a_hi(5)];
    let occ_w_lut = [0.0, a_hi(6), a_hi(6) + a_hi(7)];
    let a_ap = a_hi(8);

    // logits[i][v] = lag_w[lag_b] + occ_w[occ_c]，首行加 beta0，
    // 其余行加 m_base[前一值]，算术预测坐标加 a_ap。
    let mut logits: Vec<Vec<f64>> = Vec::with_capacity(l);
    for i in 0..l {
        let mut row: Vec<f64> = (0..DIMENSION)
            .map(|v| lag_w_lut[state.lag_b[i][v] as usize] + occ_w_lut[state.occ_c[i][v] as usize])
            .collect();
        if i == 0 {
            for (v, cell) in row.iter_mut().enumerate() {
                *cell += beta0.get(v).copied().unwrap_or(0.0);
            }
        } else if let Some(base_row) = m_base.get(z0[i - 1]) {
            for (cell, &b) in row.iter_mut().zip(base_row.iter()) {
                *cell += b;
            }
        }
        logits.push(row);
    }
    if !state.ap_r2.is_empty() && a_ap != 0.0 {
        for (&r, &c) in state.ap_r2.iter().zip(state.ap_c2.iter()) {
            logits[r][c] += a_ap;
        }
    }

    let mut p_mat: Vec<Vec<f64>> = Vec::with_capacity(l);
    let mut p_chosen: Vec<f64> = Vec::with_capacity(l);
    let mut surprisal: Vec<f64> = Vec::with_capacity(l);
    let mut step_ent: Vec<f64> = Vec::with_capacity(l);
    // c_pad[i] 长度 356：[0, cumsum(P[i])]
    let mut c_pad: Vec<Vec<f64>> = Vec::with_capacity(l);
    for i in 0..l {
        let lse = logsumexp(&logits[i]);
        let row: Vec<f64> = logits[i].iter().map(|&x| (x - lse).exp()).collect();
        let pc = row[z0[i]];
        p_chosen.push(pc);
        surprisal.push(-pc.max(1e-12).ln());
        let mut ent_acc = 0.0;
        for &p in &row {
            ent_acc += p * p.max(1e-12).ln();
        }
        step_ent.push(-ent_acc);
        let mut c_row = vec![0.0; DIMENSION + 1];
        for v in 0..DIMENSION {
            c_row[v + 1] = c_row[v] + row[v];
        }
        c_pad.push(c_row);
        p_mat.push(row);
    }

    // _rsum：区间 [lo, hi) 的概率质量（下标钳制到 0..=355，结果不小于 0）。
    let rsum = |row: usize, lo: i64, hi: i64| -> f64 {
        let lo_c = lo.clamp(0, 355) as usize;
        let hi_c = hi.clamp(0, 355) as usize;
        (c_pad[row][hi_c] - c_pad[row][lo_c]).max(0.0)
    };

    let mut obs_d = vec![vec![0.0; 20]; l];
    let mut exp_d = vec![vec![0.0; 20]; l];
    let mut var_d = vec![vec![0.0; 20]; l];

    if l > 1 {
        for i in 1..l {
            let u = z0[i - 1];
            let ui = u as i64;
            for k in 0..11 {
                obs_d[i][k] = t.markov_b(u, z0[i], k);
            }
            exp_d[i][0] = p_mat[i][u];
            exp_d[i][1] = rsum(i, ui - 1, ui) + rsum(i, ui + 1, ui + 2);
            exp_d[i][2] = rsum(i, ui - 2, ui - 1) + rsum(i, ui + 2, ui + 3);
            exp_d[i][3] = rsum(i, ui - 5, ui - 2) + rsum(i, ui + 3, ui + 6);
            exp_d[i][4] = rsum(i, ui - 12, ui - 5) + rsum(i, ui + 6, ui + 13);
            exp_d[i][5] = rsum(i, ui - 30, ui - 12) + rsum(i, ui + 13, ui + 31);
            exp_d[i][6] = dot(&p_mat[i], &t.dist_mat[u]);
            exp_d[i][7] = rsum(i, ui + 1, 355);
            // P @ mod10_eye / div100_eye：按 v%10、v/100 分桶求和
            // （mod10_eye/div100_eye 的行下标为 0-based v）。
            let mut p_m10 = [0.0; 10];
            let mut p_d100 = [0.0; 4];
            for v in 0..DIMENSION {
                p_m10[v % 10] += p_mat[i][v];
                p_d100[v / 100] += p_mat[i][v];
            }
            exp_d[i][8] = p_m10[u % 10];
            exp_d[i][9] = p_m10[(u + 1) % 10];
            exp_d[i][10] = p_d100[u / 100];

            // var 前 11 列：max(em2 - em^2, 0)，em2 仅第 6 列换成 dist_sq 期望。
            let dist_sq_exp = dot(&p_mat[i], &t.dist_sq_mat[u]);
            for k in 0..11 {
                let em = exp_d[i][k];
                let em2 = if k == 6 { dist_sq_exp } else { em };
                var_d[i][k] = (em2 - em * em).max(0.0);
            }
        }
    }

    for i in 0..l {
        let lb_ch = state.lag_b[i][z0[i]];
        let oc_ch = state.occ_c[i][z0[i]];
        for b_id in 1..7i32 {
            obs_d[i][10 + b_id as usize] = if lb_ch == b_id { 1.0 } else { 0.0 };
        }
        obs_d[i][17] = if oc_ch >= 1 { 1.0 } else { 0.0 };
        obs_d[i][18] = if oc_ch >= 2 { 1.0 } else { 0.0 };

        // lag_grid / occ_grid：按桶聚合 P。
        let mut lag_grid = [0.0; 7];
        let mut occ_grid = [0.0; 3];
        for v in 0..DIMENSION {
            lag_grid[state.lag_b[i][v] as usize] += p_mat[i][v];
            occ_grid[state.occ_c[i][v] as usize] += p_mat[i][v];
        }
        for b in 1..7usize {
            exp_d[i][10 + b] = lag_grid[b];
        }
        exp_d[i][17] = occ_grid[1] + occ_grid[2];
        exp_d[i][18] = occ_grid[2];
    }
    if l >= 3 {
        for i in 2..l {
            let lo = state.ap_lo[i - 2];
            let hi = state.ap_hi[i - 2];
            obs_d[i][19] = if (z0[i] as i32) >= lo && (z0[i] as i32) < hi {
                1.0
            } else {
                0.0
            };
            // 注意：上游此处直接用 C_pad 差，不做 max(0) 钳制。
            exp_d[i][19] = c_pad[i][hi as usize] - c_pad[i][lo as usize];
        }
    }
    for i in 0..l {
        for k in 11..20 {
            let eh = exp_d[i][k];
            var_d[i][k] = (eh * (1.0 - eh)).max(0.0);
        }
    }

    let res_d: Vec<Vec<f64>> = (0..l)
        .map(|i| (0..20).map(|k| obs_d[i][k] - exp_d[i][k]).collect())
        .collect();

    let mut out: Vec<f64> = Vec::with_capacity(1148);
    let mut dyn_parts: Vec<Vec<f64>> = Vec::with_capacity(3);
    for tau in [32.0, 128.0, 1e10] {
        let w: Vec<f64> = (0..l).map(|i| (-(i as f64) / tau).exp()).collect();
        let obs_tw = bincount_weighted(z0, &w, DIMENSION);
        let mut exp_tw = vec![0.0; DIMENSION];
        let mut var_tw = vec![0.0; DIMENSION];
        for i in 0..l {
            let w2 = w[i] * w[i];
            for v in 0..DIMENSION {
                exp_tw[v] += w[i] * p_mat[i][v];
                var_tw[v] += w2 * (p_mat[i][v] * (1.0 - p_mat[i][v]));
            }
        }
        out.extend((0..DIMENSION).map(|v| (obs_tw[v] - exp_tw[v]) / (var_tw[v] + 0.10).sqrt()));
        let dyn_part: Vec<f64> = (0..20)
            .map(|k| {
                let mut num = 0.0;
                let mut den = 0.0;
                for i in 0..l {
                    num += w[i] * res_d[i][k];
                    den += (w[i] * w[i]) * var_d[i][k];
                }
                num / (den + 0.05).sqrt()
            })
            .collect();
        dyn_parts.push(dyn_part);
    }
    for part in &dyn_parts {
        out.extend_from_slice(part);
    }

    let u_mid: Vec<f64> = (0..l)
        .map(|i| c_pad[i][z0[i] + 1] - 0.5 * p_chosen[i])
        .collect();
    let x_pit: Vec<f64> = u_mid.iter().map(|&u| 2.0 * u - 1.0).collect();
    let s_mean = mean(&surprisal);
    let s_std = std_pop(&surprisal);
    let s_q = quantile_linear(&surprisal, &[0.1, 0.25, 0.5, 0.75, 0.9]);
    let s_tail: Vec<f64> = [4.5, 5.5, 6.5, 7.5]
        .iter()
        .map(|&thr| mean_bool(surprisal.iter().filter(|&&s| s > thr).count(), l))
        .collect();
    let surp_minus_ent: Vec<f64> = surprisal
        .iter()
        .zip(step_ent.iter())
        .map(|(s, e)| s - e)
        .collect();
    let e_stats = [mean(&step_ent), std_pop(&step_ent), mean(&surp_minus_ent)];
    let pit_leg: [f64; 9] = [
        mean(&x_pit),
        mean(
            &x_pit
                .iter()
                .map(|&x| 0.5 * (3.0 * x * x - 1.0))
                .collect::<Vec<_>>(),
        ),
        mean(
            &x_pit
                .iter()
                .map(|&x| 0.5 * (5.0 * x * x * x - 3.0 * x))
                .collect::<Vec<_>>(),
        ),
        mean(
            &x_pit
                .iter()
                .map(|&x| 0.125 * (35.0 * x.powi(4) - 30.0 * x.powi(2) + 3.0))
                .collect::<Vec<_>>(),
        ),
        mean_bool(u_mid.iter().filter(|&&u| u < 0.05).count(), l),
        mean_bool(u_mid.iter().filter(|&&u| u > 0.95).count(), l),
        if l >= 4 && s_std > 1e-8 {
            corrcoef_1d(&surprisal[..l - 1], &surprisal[1..])
        } else {
            0.0
        },
        if l >= 4 && std_pop(&x_pit) > 1e-8 {
            corrcoef_1d(&x_pit[..l - 1], &x_pit[1..])
        } else {
            0.0
        },
        (l as f64 / 300.0).ln(),
    ];

    out.push(s_mean);
    out.push(s_std);
    out.extend_from_slice(&s_q);
    out.extend_from_slice(&s_tail);
    out.extend_from_slice(&e_stats);
    out.extend_from_slice(&pit_leg);
    out
}
