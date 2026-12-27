//! v6 特征提取（A 组）移植。
//!
//! 来源：上游 ModelTrace `v6_portable.py`（MIT 许可证）第 410–737 行：
//! - `_hellinger`（410 行）：计数 → Hellinger 变换，输出与输入等长；
//! - `_indep_res2`（415 行）：两组类别独立性残差，输出 `na * nb` 维；
//! - `extract_taboo_fast`（427 行）：输出 323 维
//!   （disc 11×18 + prox 5×18 + win 35）；
//! - `extract_seq_grammar`（540 行）：输出 1401 维；
//! - `extract_sparse_seq_events`（673 行）：稀疏事件（下标, 值），
//!   下标范围 `[0, 178622)`，按下标稳定升序（跨组重复下标保留为多条）。
//!
//! 约定：`arr` 为原值数字序列，元素 ∈ 1..=355（非 0-based），内部按
//! Python 一样自行 `-1` 得到 0-based 下标 `z0`。`indep_res2` 的入参
//! 按任务签名用 `&[f64]` 承载类别编号（须为整数值且落在
//! `[0, na)` / `[0, nb)` 内，与 Python 中整数数组语义一致，内部
//! 截断为 `i32` 后走与内部整数版相同的计算）；`hellinger` 入参为
//! f64 计数。浮点运算顺序尽量与 numpy 一致（求和按下标升序，
//! var/std 为总体口径，本文件未直接用到）。

use super::helpers::dot;
use super::tables::{tables, DIMENSION};

/// numpy `bincount(vals, minlength)` 的 f64 版。
/// 前置条件（与 Python 一致）：`vals` 非负；若最大值 ≥ minlength，
/// 结果按 numpy 语义延长到 `max + 1`。负值在 Python 会报错，
/// 这里按契约外输入忽略，避免插件崩溃（合法输入不受影响）。
fn bincount_f64(vals: &[i32], minlength: usize) -> Vec<f64> {
    let mut out = vec![0.0; minlength];
    for &v in vals {
        if v >= 0 {
            let idx = v as usize;
            if idx >= out.len() {
                out.resize(idx + 1, 0.0);
            }
            out[idx] += 1.0;
        }
    }
    out
}

/// 按 0-based 下标 `z0` 查 i32 LUT（numpy 的 `LUT[z0]`）。
fn lookup_i32(lut: &[i32], z0: &[i32]) -> Vec<i32> {
    z0.iter().map(|&i| lut[i as usize]).collect()
}

/// `_hellinger(counts, alpha)`：`sqrt((counts + alpha) / sum(counts + alpha))`，
/// 运算顺序与 Python 的 `np.sqrt(c * (1.0 / c.sum()))` 一致。
#[allow(dead_code)]
pub(crate) fn hellinger(counts: &[f64], alpha: f64) -> Vec<f64> {
    let c: Vec<f64> = counts.iter().map(|&x| x + alpha).collect();
    let inv_sum = 1.0 / c.iter().sum::<f64>();
    c.iter().map(|&x| (x * inv_sum).sqrt()).collect()
}

/// `_indep_res2` 的整数类别版（内部使用，与 Python 逐行对应）。
/// 前置条件：`a.len() == b.len()`，类别分别落在 `[0, na)` / `[0, nb)`。
fn indep_res2_i32(a: &[i32], b: &[i32], na: usize, nb: usize) -> Vec<f64> {
    let n = a.len();
    if n < 1 {
        return vec![0.0; na * nb];
    }
    let inv_n = 1.0 / n as f64;
    let cnt_a = bincount_f64(a, na);
    let cnt_b = bincount_f64(b, nb);
    let scale_a = 1.0 / (n as f64 + 0.5 * na as f64);
    let scale_b = 1.0 / (n as f64 + 0.5 * nb as f64);
    let pa: Vec<f64> = (0..na).map(|i| (cnt_a[i] + 0.5) * scale_a).collect();
    let pb: Vec<f64> = (0..nb).map(|j| (cnt_b[j] + 0.5) * scale_b).collect();
    let joint: Vec<i32> = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x * nb as i32 + y)
        .collect();
    let obs_counts = bincount_f64(&joint, na * nb);
    let mut out = Vec::with_capacity(na * nb);
    // exp = np.outer(pa, pb).ravel()，行主序：下标 i * nb + j。
    for i in 0..na {
        for j in 0..nb {
            let obs = obs_counts[i * nb + j] * inv_n;
            let exp = pa[i] * pb[j];
            out.push((obs - exp) / (exp * inv_n + 1e-3).sqrt());
        }
    }
    out
}

/// `_indep_res2(a, b, na, nb)`：输出 `na * nb` 维。
/// `a` / `b` 为整数值的类别编号（见文件头说明）。
#[allow(dead_code)]
pub(crate) fn indep_res2(a: &[f64], b: &[f64], na: usize, nb: usize) -> Vec<f64> {
    let a_i32: Vec<i32> = a.iter().map(|&x| x as i32).collect();
    let b_i32: Vec<i32> = b.iter().map(|&x| x as i32).collect();
    indep_res2_i32(&a_i32, &b_i32, na, nb)
}

/// `extract_taboo_fast(arr)`：323 维。
#[allow(dead_code)]
pub(crate) fn extract_taboo_fast(arr: &[u32]) -> Vec<f64> {
    let t = tables();
    let l = arr.len();
    let a32: Vec<i32> = arr.iter().map(|&v| v as i32).collect();
    let z0: Vec<i32> = a32.iter().map(|&v| v - 1).collect();
    let cnt355 = bincount_f64(&z0, DIMENSION);
    // cs355 = [0, cumsum(cnt355)]，长 356。
    let mut cs355 = vec![0.0; DIMENSION + 1];
    for i in 0..DIMENSION {
        cs355[i + 1] = cs355[i] + cnt355[i];
    }
    let denom_pairs = (l as f64 * (l as f64 - 1.0)).max(1.0);

    let dim_i32 = DIMENSION as i32;
    let b32: Vec<i32> = z0.iter().map(|&v| (v * 32) / dim_i32).collect();
    let b16: Vec<i32> = z0.iter().map(|&v| (v * 16) / dim_i32).collect();
    let b8: Vec<i32> = z0.iter().map(|&v| (v * 8) / dim_i32).collect();
    let un = lookup_i32(&t.unit, &z0);
    let te = lookup_i32(&t.ten, &z0);
    let hu = lookup_i32(&t.hund, &z0);
    let dl = lookup_i32(&t.dlen, &z0);
    let m2: Vec<i32> = a32.iter().map(|&v| v & 1).collect();
    let m5: Vec<i32> = a32.iter().map(|&v| v % 5).collect();
    let m8: Vec<i32> = a32.iter().map(|&v| v & 7).collect();

    // P_mat：11 行离散划分，顺序与 Python 一致。
    let p_mat: [Vec<i32>; 11] = [z0, b32, b16, b8, un, te, hu, dl, m2, m5, m8];
    let widths: [usize; 11] = [DIMENSION, 32, 16, 8, 10, 10, 4, 3, 2, 5, 8];

    // e0_disc[p] = sum_c cnt_c * (cnt_c - 1) / denom_pairs；
    // 第 0 行 Python 用 np.dot(cnt355, cnt355 - 1.0)，与逐项求和同序。
    let mut e0_disc = vec![0.0; 11];
    for p in 0..11 {
        let c = if p == 0 {
            cnt355.clone()
        } else {
            bincount_f64(&p_mat[p], widths[p])
        };
        let c_minus_1: Vec<f64> = c.iter().map(|&x| x - 1.0).collect();
        e0_disc[p] = dot(&c, &c_minus_1) / denom_pairs;
    }
    let vb_disc: Vec<f64> = e0_disc.iter().map(|&e| (e * (1.0 - e)).max(1e-4)).collect();

    // e0_prox[ri] = max((dot(cnt355, cs355[PROX_HI] - cs355[PROX_LO]) - L)
    //                   / denom_pairs, 0)
    let mut e0_prox = vec![0.0; 5];
    for ri in 0..5 {
        let window: Vec<f64> = (0..DIMENSION)
            .map(|i| cs355[t.prox_hi[ri][i] as usize] - cs355[t.prox_lo[ri][i] as usize])
            .collect();
        e0_prox[ri] = ((dot(&cnt355, &window) - l as f64) / denom_pairs).max(0.0);
    }
    let vb_prox: Vec<f64> = e0_prox.iter().map(|&e| (e * (1.0 - e)).max(1e-4)).collect();

    // max_k = min(36, L - 1)，L = 0 时为 -1（Python 语义）。
    let max_k: i32 = 36.min(l as i32 - 1);
    let mut disc_out = vec![vec![0.0; 18]; 11];
    let mut prox_out = vec![vec![0.0; 18]; 5];
    let mut win_out = vec![0.0; 35];

    if max_k >= 1 {
        let mk = max_k as usize;
        // eq_back[p][i][j]：P_mat[p][i] 是否等于 lag j+1 处的
        // P_mat[p][i-j-1]；越界处 Python 填充 -1（P 值均 ≥ 0，永不相等）。
        let mut eq_back: Vec<Vec<Vec<bool>>> = vec![vec![vec![false; mk]; l]; 11];
        for p in 0..11 {
            for i in 0..l {
                for j in 0..mk {
                    if i > j {
                        eq_back[p][i][j] = p_mat[p][i] == p_mat[p][i - j - 1];
                    }
                }
            }
        }
        // cnt_d_all[p][j] = count_nonzero(eq_back[p, :, j])。
        let mut cnt_d_all = vec![vec![0.0; mk]; 11];
        for p in 0..11 {
            for i in 0..l {
                for j in 0..mk {
                    if eq_back[p][i][j] {
                        cnt_d_all[p][j] += 1.0;
                    }
                }
            }
        }

        // prox_bool[ri][i][j]：|a[i] - a[i-j-1]| <= rad[ri]；
        // 越界处 Python 填充 -10000，差的绝对值远大于半径，恒为假。
        let rads: [i32; 5] = [1, 2, 5, 12, 25];
        let mut prox_bool: Vec<Vec<Vec<bool>>> = vec![vec![vec![false; mk]; l]; 5];
        for i in 0..l {
            for j in 0..mk {
                if i > j {
                    let ad = (a32[i] - a32[i - j - 1]).abs();
                    for ri in 0..5 {
                        prox_bool[ri][i][j] = ad <= rads[ri];
                    }
                }
            }
        }
        let mut cnt_p_all = vec![vec![0.0; mk]; 5];
        for ri in 0..5 {
            for i in 0..l {
                for j in 0..mk {
                    if prox_bool[ri][i][j] {
                        cnt_p_all[ri][j] += 1.0;
                    }
                }
            }
        }

        let k16 = 16.min(mk);
        for j in 0..k16 {
            // nks = L - (j + 1)，inv_nks = 1.0 / nks。
            let inv_nks = 1.0 / (l - (j + 1)) as f64;
            for p in 0..11 {
                disc_out[p][j] =
                    (cnt_d_all[p][j] * inv_nks - e0_disc[p]) / (vb_disc[p] * inv_nks + 2e-4).sqrt();
            }
            for ri in 0..5 {
                prox_out[ri][j] = (cnt_p_all[ri][j] * inv_nks - e0_prox[ri])
                    / (vb_prox[ri] * inv_nks + 2e-4).sqrt();
            }
        }

        if max_k >= 17 {
            let k_hi1 = 24.min(mk);
            // inv_b1 = 1.0 / sum_{k=17..=k_hi1} (L - k)（整数求和后取倒数）。
            let sum_b1: i64 = (17..=k_hi1 as i64).map(|k| l as i64 - k).sum();
            let inv_b1 = 1.0 / sum_b1 as f64;
            for p in 0..11 {
                let s: f64 = cnt_d_all[p][16..k_hi1].iter().sum();
                disc_out[p][16] = (s * inv_b1 - e0_disc[p]) / (vb_disc[p] * inv_b1 + 2e-4).sqrt();
            }
            for ri in 0..5 {
                let s: f64 = cnt_p_all[ri][16..k_hi1].iter().sum();
                prox_out[ri][16] =
                    (s * inv_b1 - e0_prox[ri]) / (vb_prox[ri] * inv_b1 + 2e-4).sqrt();
            }
        }
        if max_k >= 25 {
            let sum_b2: i64 = (25..=max_k as i64).map(|k| l as i64 - k).sum();
            let inv_b2 = 1.0 / sum_b2 as f64;
            for p in 0..11 {
                let s: f64 = cnt_d_all[p][24..mk].iter().sum();
                disc_out[p][17] = (s * inv_b2 - e0_disc[p]) / (vb_disc[p] * inv_b2 + 2e-4).sqrt();
            }
            for ri in 0..5 {
                let s: f64 = cnt_p_all[ri][24..mk].iter().sum();
                prox_out[ri][17] =
                    (s * inv_b2 - e0_prox[ri]) / (vb_prox[ri] * inv_b2 + 2e-4).sqrt();
            }
        }

        let max_w = 20.min(mk);
        if max_w >= 3 {
            // W7 的 7 行来源（与 Python 堆叠顺序一致）：
            // eq[0], prox[1], prox[2], prox[3], eq[4], eq[5], eq[2]，
            // lag 维截断到 max_w；cum_any 为沿 lag 的累积 OR
            // （np.maximum.accumulate）。
            let mut cum_any: Vec<Vec<Vec<bool>>> = vec![vec![vec![false; max_w]; l]; 7];
            for r in 0..7 {
                let src: &Vec<Vec<bool>> = match r {
                    0 => &eq_back[0],
                    1 => &prox_bool[1],
                    2 => &prox_bool[2],
                    3 => &prox_bool[3],
                    4 => &eq_back[4],
                    5 => &eq_back[5],
                    _ => &eq_back[2],
                };
                for i in 0..l {
                    let mut acc = false;
                    for j in 0..max_w {
                        acc = acc || src[i][j];
                        cum_any[r][i][j] = acc;
                    }
                }
            }
            let base_es: [f64; 7] = [
                e0_disc[0], e0_prox[1], e0_prox[2], e0_prox[3], e0_disc[4], e0_disc[5], e0_disc[2],
            ];
            // one_minus_e = 1.0 - clip(base_es, 0.0, 0.999)。
            let one_minus_e: Vec<f64> =
                base_es.iter().map(|&e| 1.0 - e.clamp(0.0, 0.999)).collect();
            let mut pos_w = 0usize;
            for w in [3usize, 5, 8, 12, 20] {
                if l > w {
                    // L > W 蕴含 max_w >= W，故 cum_any 下标 W-1 合法。
                    let nw = (l - w) as f64;
                    for r in 0..7 {
                        let hits = (w..l).filter(|&i| cum_any[r][i][w - 1]).count();
                        let obs_w = hits as f64 / nw;
                        let ew = 1.0 - one_minus_e[r].powi(w as i32);
                        let vw = (ew * (1.0 - ew)).max(1e-4);
                        win_out[pos_w + r] = (obs_w - ew) / (vw / nw + 5e-4).sqrt();
                    }
                }
                pos_w += 7;
            }
        }
    }

    // concatenate((disc_out.ravel(), prox_out.ravel(), win_out))：323 维。
    let mut out = Vec::with_capacity(323);
    for row in &disc_out {
        out.extend_from_slice(row);
    }
    for row in &prox_out {
        out.extend_from_slice(row);
    }
    out.extend_from_slice(&win_out);
    out
}

/// `extract_seq_grammar(arr)`：1401 维。
#[allow(dead_code)]
pub(crate) fn extract_seq_grammar(arr: &[u32]) -> Vec<f64> {
    let t = tables();
    let l = arr.len();
    let a32: Vec<i32> = arr.iter().map(|&v| v as i32).collect();
    let z0: Vec<i32> = a32.iter().map(|&v| v - 1).collect();
    let dim_i32 = DIMENSION as i32;
    let b16: Vec<i32> = z0.iter().map(|&v| (v * 16) / dim_i32).collect();
    let un = lookup_i32(&t.unit, &z0);
    let te = lookup_i32(&t.ten, &z0);
    let hu = lookup_i32(&t.hund, &z0);
    let dl = lookup_i32(&t.dlen, &z0);
    let ds: Vec<i32> = lookup_i32(&t.dsum, &z0).iter().map(|&v| v - 1).collect();

    let mut parts: Vec<f64> = Vec::with_capacity(1401);

    // b16 / un 的 lag-1、lag-2 独立性残差。
    if l > 1 {
        parts.extend(indep_res2_i32(&b16[..l - 1], &b16[1..], 16, 16));
    } else {
        parts.extend(vec![0.0; 256]);
    }
    if l > 2 {
        parts.extend(indep_res2_i32(&b16[..l - 2], &b16[2..], 16, 16));
    } else {
        parts.extend(vec![0.0; 256]);
    }
    if l > 1 {
        parts.extend(indep_res2_i32(&un[..l - 1], &un[1..], 10, 10));
    } else {
        parts.extend(vec![0.0; 100]);
    }
    if l > 2 {
        parts.extend(indep_res2_i32(&un[..l - 2], &un[2..], 10, 10));
    } else {
        parts.extend(vec![0.0; 100]);
    }

    let c_dl = bincount_f64(&dl, 3);
    let mut cnt_dl3 = vec![0.0; 27];
    let mut cnt_hu3 = vec![0.0; 64];
    if l >= 3 {
        parts.extend(indep_res2_i32(&dl[..l - 1], &dl[1..], 3, 3));
        // p_dl = (c_dl + 0.5) * (1.0 / (L + 1.5))；
        // e_dl3 = outer 三重积 ravel，下标 (i*3 + j)*3 + k，
        // 乘法顺序 (p_i * p_j) * p_k 与 numpy 广播一致。
        let scale_dl = 1.0 / (l as f64 + 1.5);
        let p_dl: Vec<f64> = c_dl.iter().map(|&c| (c + 0.5) * scale_dl).collect();
        let dl3: Vec<i32> = (0..l - 2)
            .map(|i| (dl[i] * 3 + dl[i + 1]) * 3 + dl[i + 2])
            .collect();
        cnt_dl3 = bincount_f64(&dl3, 27);
        let inv_l2 = 1.0 / (l - 2) as f64;
        for i in 0..3 {
            for j in 0..3 {
                for k in 0..3 {
                    let e = p_dl[i] * p_dl[j] * p_dl[k];
                    let cnt = cnt_dl3[(i * 3 + j) * 3 + k];
                    parts.push((cnt * inv_l2 - e) / (e * inv_l2 + 1e-3).sqrt());
                }
            }
        }

        parts.extend(indep_res2_i32(&hu[..l - 1], &hu[1..], 4, 4));
        parts.extend(indep_res2_i32(&hu[..l - 2], &hu[2..], 4, 4));
        let scale_hu = 1.0 / (l as f64 + 2.0);
        let p_hu: Vec<f64> = bincount_f64(&hu, 4)
            .iter()
            .map(|&c| (c + 0.5) * scale_hu)
            .collect();
        let hu3: Vec<i32> = (0..l - 2)
            .map(|i| (hu[i] * 4 + hu[i + 1]) * 4 + hu[i + 2])
            .collect();
        cnt_hu3 = bincount_f64(&hu3, 64);
        for i in 0..4 {
            for j in 0..4 {
                for k in 0..4 {
                    let e = p_hu[i] * p_hu[j] * p_hu[k];
                    let cnt = cnt_hu3[(i * 4 + j) * 4 + k];
                    parts.push((cnt * inv_l2 - e) / (e * inv_l2 + 1e-3).sqrt());
                }
            }
        }
    } else {
        parts.extend(vec![0.0; 132]);
    }

    // te_ge / un_ge：仅 a32 >= 10 的位置。
    let mut te_ge: Vec<i32> = Vec::new();
    let mut un_ge: Vec<i32> = Vec::new();
    for i in 0..l {
        if a32[i] >= 10 {
            te_ge.push(te[i]);
            un_ge.push(un[i]);
        }
    }
    let n_ge10 = te_ge.len();
    if n_ge10 >= 5 {
        parts.extend(indep_res2_i32(&te_ge, &un_ge, 10, 10));
    } else {
        parts.extend(vec![0.0; 100]);
    }

    let m5: Vec<i32> = a32.iter().map(|&v| v % 5).collect();
    if l >= 3 {
        parts.extend(indep_res2_i32(&m5[..l - 1], &m5[1..], 5, 5));
        parts.extend(hellinger(&bincount_f64(&ds, 20), 0.15));
    } else {
        parts.extend(vec![0.0; 45]);
    }

    // A9：9 行 0/1 特征。
    let m2_i: Vec<i32> = a32.iter().map(|&v| v & 1).collect();
    let mut a9: Vec<Vec<f64>> = vec![vec![0.0; l]; 9];
    for i in 0..l {
        let is_m5 = m5[i] == 0;
        a9[0][i] = m2_i[i] as f64;
        a9[1][i] = if is_m5 { 1.0 } else { 0.0 };
        a9[2][i] = if un[i] == 0 { 1.0 } else { 0.0 };
        a9[3][i] = if m2_i[i] == 1 && !is_m5 { 1.0 } else { 0.0 };
        a9[4][i] = t.is_prime[z0[i] as usize];
        a9[5][i] = t.is_repdigit[z0[i] as usize];
        a9[6][i] = t.is_palin[z0[i] as usize];
        a9[7][i] = t.is_asc[z0[i] as usize];
        a9[8][i] = t.is_desc[z0[i] as usize];
    }
    // mvs = A9.mean(axis=1)；L = 0 时 numpy 给出 NaN，此处保持一致。
    let mvs: Vec<f64> = a9
        .iter()
        .map(|row| {
            if l == 0 {
                f64::NAN
            } else {
                row.iter().sum::<f64>() / l as f64
            }
        })
        .collect();
    let acs: Vec<f64> = if l >= 2 {
        (0..9)
            .map(|r| {
                // c1s = mean(A9[:, :-1] * A9[:, 1:]) - mvs^2。
                let prod_sum: f64 = (0..l - 1).map(|i| a9[r][i] * a9[r][i + 1]).sum();
                let c1s = prod_sum / (l - 1) as f64 - mvs[r] * mvs[r];
                let denom = ((mvs[r] * (1.0 - mvs[r])).max(1e-3) / (l - 1) as f64 + 1e-3).sqrt();
                c1s / denom
            })
            .collect()
    } else {
        vec![0.0; 9]
    };
    // lex18[0::2] = mvs，lex18[1::2] = acs。
    for r in 0..9 {
        parts.push(mvs[r]);
        parts.push(acs[r]);
    }

    // lex_tail：全奇 / 全偶（按位数取实际存在的数位）等 6 个比例。
    let inv_l = 1.0 / l.max(1) as f64;
    let mut cnt_all_odd = 0usize;
    let mut cnt_all_even = 0usize;
    let mut cnt_un_eq_te = 0usize;
    let mut cnt_ge100_digit_eq = 0usize;
    let mut cnt_mod25 = 0usize;
    let mut cnt_mod12 = 0usize;
    for i in 0..l {
        let u_odd = un[i] & 1;
        let t_odd = te[i] & 1;
        let h_odd = hu[i] & 1;
        let (all_odd, all_even) = if a32[i] >= 100 {
            (
                u_odd & t_odd & h_odd,
                (1 - u_odd) & (1 - t_odd) & (1 - h_odd),
            )
        } else if a32[i] >= 10 {
            (u_odd & t_odd, (1 - u_odd) & (1 - t_odd))
        } else {
            (u_odd, 1 - u_odd)
        };
        if all_odd != 0 {
            cnt_all_odd += 1;
        }
        if all_even != 0 {
            cnt_all_even += 1;
        }
        if un[i] == te[i] {
            cnt_un_eq_te += 1;
        }
        if a32[i] >= 100 && (hu[i] == te[i] || te[i] == un[i] || hu[i] == un[i]) {
            cnt_ge100_digit_eq += 1;
        }
        if a32[i] % 25 == 0 {
            cnt_mod25 += 1;
        }
        if a32[i] % 12 == 0 {
            cnt_mod12 += 1;
        }
    }
    parts.push(cnt_all_odd as f64 * inv_l);
    parts.push(cnt_all_even as f64 * inv_l);
    parts.push(if l > 0 {
        cnt_un_eq_te as f64 * inv_l
    } else {
        0.0
    });
    parts.push(cnt_ge100_digit_eq as f64 * inv_l);
    parts.push(cnt_mod25 as f64 * inv_l);
    parts.push(cnt_mod12 as f64 * inv_l);

    parts.extend(hellinger(&c_dl, 0.25));
    if l >= 4 {
        let dl2: Vec<i32> = (0..l - 1).map(|i| dl[i] * 3 + dl[i + 1]).collect();
        let dl4: Vec<i32> = (0..l - 3)
            .map(|i| ((dl[i] * 3 + dl[i + 1]) * 3 + dl[i + 2]) * 3 + dl[i + 3])
            .collect();
        parts.extend(hellinger(&bincount_f64(&dl2, 9), 0.20));
        parts.extend(hellinger(&cnt_dl3, 0.12));
        parts.extend(hellinger(&bincount_f64(&dl4, 81), 0.06));
    } else {
        parts.extend(vec![0.0; 117]);
    }

    if l >= 3 {
        let hu_lag1: Vec<i32> = (0..l - 1).map(|i| hu[i] * 4 + hu[i + 1]).collect();
        let hu_lag2: Vec<i32> = (0..l - 2).map(|i| hu[i] * 4 + hu[i + 2]).collect();
        parts.extend(hellinger(&bincount_f64(&hu_lag1, 16), 0.15));
        parts.extend(hellinger(&bincount_f64(&hu_lag2, 16), 0.15));
        parts.extend(hellinger(&cnt_hu3, 0.08));
    } else {
        parts.extend(vec![0.0; 96]);
    }

    if n_ge10 >= 5 {
        let te_un: Vec<i32> = te_ge
            .iter()
            .zip(un_ge.iter())
            .map(|(&a, &b)| a * 10 + b)
            .collect();
        parts.extend(hellinger(&bincount_f64(&te_un, 100), 0.08));
    } else {
        parts.extend(vec![0.1; 100]);
    }

    if l >= 4 {
        let m2_3: Vec<i32> = (0..l - 2)
            .map(|i| (m2_i[i] * 2 + m2_i[i + 1]) * 2 + m2_i[i + 2])
            .collect();
        let m2_4: Vec<i32> = (0..l - 3)
            .map(|i| ((m2_i[i] * 2 + m2_i[i + 1]) * 2 + m2_i[i + 2]) * 2 + m2_i[i + 3])
            .collect();
        // ds_diff = clip(ds[1:] - ds[:-1] + 12, 0, 23)。
        let ds_diff: Vec<i32> = (0..l - 1)
            .map(|i| (ds[i + 1] - ds[i] + 12).clamp(0, 23))
            .collect();
        parts.extend(hellinger(&bincount_f64(&m2_3, 8), 0.20));
        parts.extend(hellinger(&bincount_f64(&m2_4, 16), 0.15));
        let mod3: Vec<i32> = a32.iter().map(|&v| v % 3).collect();
        parts.extend(indep_res2_i32(&mod3[..l - 1], &mod3[1..], 3, 3));
        let and3: Vec<i32> = a32.iter().map(|&v| v & 3).collect();
        // Python 取 [:15]，丢弃最后一个分量。
        parts.extend_from_slice(&indep_res2_i32(&and3[..l - 1], &and3[1..], 4, 4)[..15]);
        parts.extend(hellinger(&bincount_f64(&ds_diff, 24), 0.15));
    } else {
        parts.extend(vec![0.0; 72]);
    }

    parts
}

/// numpy `unique(vals, return_counts=True)`：下标升序、计数为 f64。
fn unique_counts(vals: &[i32]) -> (Vec<u32>, Vec<f64>) {
    let mut sorted = vals.to_vec();
    sorted.sort_unstable();
    let mut idx: Vec<u32> = Vec::new();
    let mut cnts: Vec<f64> = Vec::new();
    for &v in &sorted {
        if idx.last() == Some(&(v as u32)) {
            if let Some(last) = cnts.last_mut() {
                *last += 1.0;
            }
        } else {
            idx.push(v as u32);
            cnts.push(1.0);
        }
    }
    (idx, cnts)
}

/// `extract_sparse_seq_events(arr)`：稀疏事件（下标, 值），
/// 下标 ∈ `[0, 178622)`；L < 2 时为空。
#[allow(dead_code)]
pub(crate) fn extract_sparse_seq_events(arr: &[u32]) -> (Vec<u32>, Vec<f64>) {
    let t = tables();
    let l = arr.len();
    if l < 2 {
        return (Vec::new(), Vec::new());
    }
    let a32: Vec<i32> = arr.iter().map(|&v| v as i32).collect();
    let z0: Vec<i32> = a32.iter().map(|&v| v - 1).collect();
    let dim_i32 = DIMENSION as i32;
    let b32: Vec<i32> = z0.iter().map(|&v| (v * 32) / dim_i32).collect();

    // ev1_list 三组 lag-1 事件，每组 L-1 个。
    let mut ev1: [Vec<i32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for i in 0..l - 1 {
        ev1[0].push(z0[i] * dim_i32 + z0[i + 1]);
        ev1[1].push(126025 + b32[i] * dim_i32 + z0[i + 1]);
        ev1[2].push(137385 + z0[i] * 32 + b32[i + 1]);
    }
    if l < 4 {
        let mut all: Vec<i32> = Vec::with_capacity(3 * (l - 1));
        for group in &ev1 {
            all.extend_from_slice(group);
        }
        let (u_idx, cnts) = unique_counts(&all);
        let denom = (l - 1) as f64;
        let vals: Vec<f64> = cnts.iter().map(|&c| c / denom).collect();
        return (u_idx, vals);
    }

    let b16: Vec<i32> = z0.iter().map(|&v| (v * 16) / dim_i32).collect();
    let b8: Vec<i32> = z0.iter().map(|&v| (v * 8) / dim_i32).collect();
    let un = lookup_i32(&t.unit, &z0);
    let te = lookup_i32(&t.ten, &z0);
    let dl = lookup_i32(&t.dlen, &z0);

    // g_l1：7 组 lag-1 事件（前三组即 ev1_list）。
    let mut g_l1: Vec<i32> = Vec::with_capacity(7 * (l - 1));
    for group in &ev1 {
        g_l1.extend_from_slice(group);
    }
    for i in 0..l - 1 {
        g_l1.push(171465 + b32[i] * 32 + b32[i + 1]);
    }
    for i in 0..l - 1 {
        let d1 = a32[i + 1] - a32[i];
        g_l1.push(173769 + d1 + 354);
    }
    for i in 0..l - 1 {
        let d1 = a32[i + 1] - a32[i];
        g_l1.push(175187 + b32[i] * 28 + t.step_lut[(d1 + 354) as usize]);
    }
    for i in 0..l - 1 {
        g_l1.push(177595 + (te[i] * 10 + un[i]) * 10 + te[i + 1]);
    }

    // g_l2：7 组 lag-2 事件，每组 L-2 个。
    let mut g_l2: Vec<i32> = Vec::with_capacity(7 * (l - 2));
    for i in 0..l - 2 {
        g_l2.push(148745 + b32[i] * dim_i32 + z0[i + 2]);
    }
    for i in 0..l - 2 {
        g_l2.push(160105 + z0[i] * 32 + b32[i + 2]);
    }
    for i in 0..l - 2 {
        g_l2.push(172489 + b32[i] * 32 + b32[i + 2]);
    }
    for i in 0..l - 2 {
        let d2 = a32[i + 2] - a32[i];
        g_l2.push(174478 + d2 + 354);
    }
    for i in 0..l - 2 {
        g_l2.push(176083 + (b8[i] * 8 + b8[i + 1]) * 8 + b8[i + 2]);
    }
    for i in 0..l - 2 {
        g_l2.push(176595 + (un[i] * 10 + un[i + 1]) * 10 + un[i + 2]);
    }
    for i in 0..l - 2 {
        g_l2.push(178595 + (dl[i] * 3 + dl[i + 1]) * 3 + dl[i + 2]);
    }

    // g_l3：lag-3 b16 事件，L-3 个。
    let mut g_l3: Vec<i32> = Vec::with_capacity(l - 3);
    for i in 0..l - 3 {
        g_l3.push(173513 + b16[i] * 16 + b16[i + 3]);
    }

    // 三组各自 unique 后拼接（跨组重复下标保留多条），
    // 再按下标稳定 argsort（mergesort）：并列保持组序 g_l1 < g_l2 < g_l3。
    let (u1, c1) = unique_counts(&g_l1);
    let (u2, c2) = unique_counts(&g_l2);
    let (u3, c3) = unique_counts(&g_l3);

    let mut u_all: Vec<u32> = Vec::with_capacity(u1.len() + u2.len() + u3.len());
    u_all.extend_from_slice(&u1);
    u_all.extend_from_slice(&u2);
    u_all.extend_from_slice(&u3);

    let mut v_all: Vec<f64> = Vec::with_capacity(u_all.len());
    let denom1 = (l - 1) as f64;
    let denom2 = (l - 2) as f64;
    let denom3 = (l - 3) as f64;
    v_all.extend(c1.iter().map(|&c| c / denom1));
    v_all.extend(c2.iter().map(|&c| c / denom2));
    v_all.extend(c3.iter().map(|&c| c / denom3));

    // sort_by_key 为稳定排序，对齐 np.argsort(kind="mergesort")。
    let mut order: Vec<usize> = (0..u_all.len()).collect();
    order.sort_by_key(|&i| u_all[i]);
    let u_sorted: Vec<u32> = order.iter().map(|&i| u_all[i]).collect();
    let v_sorted: Vec<f64> = order.iter().map(|&i| v_all[i]).collect();
    (u_sorted, v_sorted)
}
