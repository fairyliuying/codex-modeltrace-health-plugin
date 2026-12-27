//! 静态查找表（移植自上游 v6_portable.py 的 _build_static_tables /
//! _build_static_seq_luts，MIT）。进程内只构建一次。

use std::sync::OnceLock;

pub(crate) const VALUE_MIN: u32 = 1;
pub(crate) const VALUE_MAX: u32 = 355;
pub(crate) const DIMENSION: usize = 355;

pub(crate) fn stable_cdf_cols() -> Vec<usize> {
    (0..64).chain(86..154).chain(195..225).collect()
}

pub(crate) fn subliminal_cols() -> Vec<usize> {
    let ranges = [
        0..12,
        22..44,
        54..64,
        86..96,
        96..104,
        113..125,
        125..133,
        142..154,
        195..225,
    ];
    ranges
        .into_iter()
        .flat_map(|r| r.collect::<Vec<_>>())
        .collect()
}

pub(crate) fn macro_cols() -> Vec<usize> {
    let sub = subliminal_cols();
    (0..225).filter(|c| !sub.contains(c)).collect()
}

/// Legendre 多项式矩阵：返回 [len(x)][max_deg]，列为 P_1(x)..P_max_deg(x)。
pub(crate) fn leg_poly_matrix(x: &[f64], max_deg: usize) -> Vec<Vec<f64>> {
    let n = x.len();
    let mut out = vec![vec![0.0; max_deg]; n];
    if max_deg >= 1 {
        for i in 0..n {
            out[i][0] = x[i];
        }
    }
    let mut p_km1 = vec![1.0; n];
    let mut p_k = x.to_vec();
    for k in 1..max_deg {
        let kf = k as f64;
        let mut p_kp1 = vec![0.0; n];
        for i in 0..n {
            p_kp1[i] = ((2.0 * kf + 1.0) * x[i] * p_k[i] - kf * p_km1[i]) / (kf + 1.0);
            out[i][k] = p_kp1[i];
        }
        p_km1 = p_k;
        p_k = p_kp1;
    }
    out
}

fn digit_fourier_basis(digits: &[i64]) -> Vec<Vec<f64>> {
    digits
        .iter()
        .map(|&d| {
            let df = d as f64;
            let mut row = Vec::with_capacity(9);
            for k in 1..=5 {
                row.push((2.0 * std::f64::consts::PI * k as f64 * df / 10.0).cos());
            }
            for k in 1..=4 {
                row.push((2.0 * std::f64::consts::PI * k as f64 * df / 10.0).sin());
            }
            row
        })
        .collect()
}

fn concat_cols(parts: &[Vec<Vec<f64>>]) -> Vec<Vec<f64>> {
    let n = parts[0].len();
    (0..n)
        .map(|i| parts.iter().flat_map(|p| p[i].iter().copied()).collect())
        .collect()
}

fn argsort_key(keys: &[i64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by_key(|&i| keys[i]);
    idx
}

fn invert_perm(p: &[usize]) -> Vec<usize> {
    let mut inv = vec![0usize; p.len()];
    for (i, &v) in p.iter().enumerate() {
        inv[v] = i;
    }
    inv
}

pub(crate) struct StaticTables {
    pub res_basis: Vec<Vec<f64>>,  // 355×32
    pub marg_basis: Vec<Vec<f64>>, // 355×29
    pub cdf_perms: [Vec<usize>; 3],
    pub inv_cdf_perms: [Vec<usize>; 3],
    pub jump_order: Vec<Vec<usize>>, // 355×355
    pub inv_jump: Vec<Vec<usize>>,   // 355×355
    /// Markov 基张量展平：markov_b[((u*355)+v)*11 + k]
    pub markov_b: Vec<f64>,
    pub dist_mat: Vec<Vec<f64>>,
    pub dist_sq_mat: Vec<Vec<f64>>,
    pub lag_bucket_lut: [i32; 52],
    pub h_cum: Vec<f64>, // 355
    pub perms3: [[usize; 3]; 6],
    pub perms4: [[usize; 4]; 24],
    // 序列 LUT（下标为 value-1）
    pub is_prime: Vec<f64>,
    pub hund: Vec<i32>,
    pub ten: Vec<i32>,
    pub unit: Vec<i32>,
    pub dlen: Vec<i32>,
    pub dsum: Vec<i32>,
    pub is_repdigit: Vec<f64>,
    pub is_palin: Vec<f64>,
    pub is_asc: Vec<f64>,
    pub is_desc: Vec<f64>,
    /// 步长分桶 LUT，下标为 delta+354（delta ∈ [-354, 354]）
    pub step_lut: Vec<i32>,
    pub prox_lo: [Vec<i32>; 5],
    pub prox_hi: [Vec<i32>; 5],
}

impl StaticTables {
    pub(crate) fn markov_b(&self, u: usize, v: usize, k: usize) -> f64 {
        self.markov_b[((u * DIMENSION) + v) * 11 + k]
    }
}

pub(crate) fn tables() -> &'static StaticTables {
    static TABLES: OnceLock<StaticTables> = OnceLock::new();
    TABLES.get_or_init(build)
}

fn build() -> StaticTables {
    let vals: Vec<i64> = (1..=355).collect();
    let coord: Vec<f64> = vals
        .iter()
        .map(|&v| 2.0 * (v as f64 - 0.5) / 355.0 - 1.0)
        .collect();
    let x_grid: Vec<f64> = vals
        .iter()
        .map(|&v| 2.0 * (v as f64 - 1.0) / 354.0 - 1.0)
        .collect();
    let hund_v: Vec<i64> = vals.iter().map(|v| v / 100).collect();
    let ten_v: Vec<i64> = vals.iter().map(|v| (v / 10) % 10).collect();
    let unit_v: Vec<i64> = vals.iter().map(|v| v % 10).collect();

    let eye = |digits: &[i64], width: usize| -> Vec<Vec<f64>> {
        digits
            .iter()
            .map(|&d| {
                let mut row = vec![0.0; width];
                row[d as usize] = 1.0;
                row
            })
            .collect()
    };

    let res_basis = concat_cols(&[
        leg_poly_matrix(&coord, 12),
        eye(&unit_v, 10),
        eye(&ten_v, 10),
    ]);
    let hund_leg_in: Vec<f64> = hund_v.iter().map(|&h| 2.0 * h as f64 / 3.0 - 1.0).collect();
    let marg_basis = concat_cols(&[
        leg_poly_matrix(&x_grid, 8),
        digit_fourier_basis(&unit_v),
        digit_fourier_basis(&ten_v),
        leg_poly_matrix(&hund_leg_in, 3),
    ]);

    let idx: Vec<i64> = (0..355).collect();
    let cdf_perms = [
        (0..355).collect::<Vec<usize>>(),
        argsort_key(
            &vals
                .iter()
                .zip(idx.iter())
                .map(|(v, i)| (v % 10) * 1000 + i)
                .collect::<Vec<_>>(),
        ),
        argsort_key(
            &vals
                .iter()
                .zip(idx.iter())
                .map(|(v, i)| ((v / 10) % 10) * 1000 + i)
                .collect::<Vec<_>>(),
        ),
    ];
    let inv_cdf_perms = [
        invert_perm(&cdf_perms[0]),
        invert_perm(&cdf_perms[1]),
        invert_perm(&cdf_perms[2]),
    ];

    let mut jump_order = vec![vec![0usize; 355]; 355];
    let mut inv_jump = vec![vec![0usize; 355]; 355];
    for pv in 0..355i64 {
        let jo = argsort_key(
            &idx.iter()
                .map(|&i| (i - pv).abs() * 1000 + i)
                .collect::<Vec<_>>(),
        );
        for (pos, &v) in jo.iter().enumerate() {
            jump_order[pv as usize][pos] = v;
            inv_jump[pv as usize][v] = pos;
        }
    }

    let mut markov_b = vec![0.0; 355 * 355 * 11];
    let mut dist_mat = vec![vec![0.0; 355]; 355];
    let mut dist_sq_mat = vec![vec![0.0; 355]; 355];
    for u in 0..355i64 {
        for v in 0..355i64 {
            let d = (v - u).abs();
            let base = ((u as usize * 355) + v as usize) * 11;
            markov_b[base] = if d == 0 { 1.0 } else { 0.0 };
            markov_b[base + 1] = if d == 1 { 1.0 } else { 0.0 };
            markov_b[base + 2] = if d == 2 { 1.0 } else { 0.0 };
            markov_b[base + 3] = if (3..=5).contains(&d) { 1.0 } else { 0.0 };
            markov_b[base + 4] = if (6..=12).contains(&d) { 1.0 } else { 0.0 };
            markov_b[base + 5] = if (13..=30).contains(&d) { 1.0 } else { 0.0 };
            markov_b[base + 6] = d as f64 / 355.0;
            markov_b[base + 7] = if v > u { 1.0 } else { 0.0 };
            markov_b[base + 8] = if v % 10 == u % 10 { 1.0 } else { 0.0 };
            markov_b[base + 9] = if v % 10 == (u + 1) % 10 { 1.0 } else { 0.0 };
            markov_b[base + 10] = if v / 100 == u / 100 { 1.0 } else { 0.0 };
            let dist = d as f64 / 355.0;
            dist_mat[u as usize][v as usize] = dist;
            dist_sq_mat[u as usize][v as usize] = dist * dist;
        }
    }

    let mut lag_bucket_lut = [0i32; 52];
    lag_bucket_lut[2] = 1;
    lag_bucket_lut[3] = 2;
    lag_bucket_lut[4..7].fill(3);
    lag_bucket_lut[7..13].fill(4);
    lag_bucket_lut[13..25].fill(5);
    lag_bucket_lut[25..51].fill(6);

    let mut h_cum = Vec::with_capacity(355);
    let mut acc = 0.0;
    for denom in (1..=355).rev() {
        acc += 1.0 / denom as f64;
        h_cum.push(acc);
    }

    let perms3 = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut perms4 = [[0usize; 4]; 24];
    {
        let mut n = 0;
        for a in 0..4 {
            for b in 0..4 {
                for c in 0..4 {
                    for d in 0..4 {
                        let p = [a, b, c, d];
                        let mut seen = [false; 4];
                        let mut ok = true;
                        for &x in &p {
                            if seen[x] {
                                ok = false;
                            }
                            seen[x] = true;
                        }
                        if ok {
                            perms4[n] = p;
                            n += 1;
                        }
                    }
                }
            }
        }
    }

    // 序列 LUT
    let mut is_prime = vec![1.0; DIMENSION];
    is_prime[0] = 0.0;
    for v in 2..=355i64 {
        let r = (v as f64).sqrt() as i64;
        for d in 2..=r {
            if v % d == 0 {
                is_prime[(v - 1) as usize] = 0.0;
                break;
            }
        }
    }
    let hund: Vec<i32> = vals.iter().map(|v| (v / 100) as i32).collect();
    let ten: Vec<i32> = vals.iter().map(|v| ((v / 10) % 10) as i32).collect();
    let unit: Vec<i32> = vals.iter().map(|v| (v % 10) as i32).collect();
    let dlen: Vec<i32> = vals
        .iter()
        .map(|&v| (v >= 10) as i32 + (v >= 100) as i32)
        .collect();
    let dsum: Vec<i32> = (0..355).map(|i| hund[i] + ten[i] + unit[i]).collect();

    let mut is_repdigit = vec![0.0; DIMENSION];
    let mut is_palin = vec![0.0; DIMENSION];
    let mut is_asc = vec![0.0; DIMENSION];
    let mut is_desc = vec![0.0; DIMENSION];
    for (i, &v) in vals.iter().enumerate() {
        let s: Vec<char> = v.to_string().chars().collect();
        if s.len() >= 2 && s.iter().all(|&c| c == s[0]) {
            is_repdigit[i] = 1.0;
        }
        if s.len() >= 2 && s.iter().eq(s.iter().rev()) {
            is_palin[i] = 1.0;
        }
        if s.len() >= 2 && s.windows(2).all(|w| w[0] < w[1]) {
            is_asc[i] = 1.0;
        }
        if s.len() >= 2 && s.windows(2).all(|w| w[0] > w[1]) {
            is_desc[i] = 1.0;
        }
    }

    let step_edges: [i64; 27] = [
        -200, -135, -90, -60, -40, -26, -17, -11, -7, -4, -3, -2, -1, 0, 1, 2, 3, 5, 8, 12, 18, 27,
        41, 61, 91, 136, 201,
    ];
    // np.searchsorted(edges, deltas, side="right")
    let step_lut: Vec<i32> = (-354..=354i64)
        .map(|delta| step_edges.iter().filter(|&&e| e <= delta).count() as i32)
        .collect();

    let rads = [1i32, 2, 5, 12, 25];
    let prox_lo: [Vec<i32>; 5] = rads.map(|rad| (0..355i32).map(|u| (u - rad).max(0)).collect());
    let prox_hi: [Vec<i32>; 5] =
        rads.map(|rad| (0..355i32).map(|u| (u + rad + 1).min(355)).collect());

    StaticTables {
        res_basis,
        marg_basis,
        cdf_perms,
        inv_cdf_perms,
        jump_order,
        inv_jump,
        markov_b,
        dist_mat,
        dist_sq_mat,
        lag_bucket_lut,
        h_cum,
        perms3,
        perms4,
        is_prime,
        hund,
        ten,
        unit,
        dlen,
        dsum,
        is_repdigit,
        is_palin,
        is_asc,
        is_desc,
        step_lut,
        prox_lo,
        prox_hi,
    }
}
