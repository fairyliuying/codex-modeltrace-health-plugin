//! 数值小助手（std 手写，对齐 numpy 默认语义：var/std 为总体口径 ddof=0）。

pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

pub(crate) fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

pub(crate) fn mean(a: &[f64]) -> f64 {
    if a.is_empty() {
        0.0
    } else {
        a.iter().sum::<f64>() / a.len() as f64
    }
}

pub(crate) fn var_pop(a: &[f64]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let m = mean(a);
    a.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / a.len() as f64
}

pub(crate) fn std_pop(a: &[f64]) -> f64 {
    var_pop(a).sqrt()
}

pub(crate) fn logsumexp(a: &[f64]) -> f64 {
    let max = a.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !max.is_finite() {
        return max;
    }
    max + a.iter().map(|x| (x - max).exp()).sum::<f64>().ln()
}

/// 中位数（numpy 语义：偶数个取中间两数均值）。输入会被复制排序。
pub(crate) fn median(a: &[f64]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let mut sorted = a.to_vec();
    sorted.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        0.5 * (sorted[n / 2 - 1] + sorted[n / 2])
    }
}

/// 稳定 argsort（升序；并列保持原序，对齐 numpy mergesort）。
pub(crate) fn argsort_stable(values: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..values.len()).collect();
    idx.sort_by(|&i, &j| {
        values[i]
            .partial_cmp(&values[j])
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    idx
}

/// 矩阵（行主序 Vec<Vec<f64>>）乘向量：mat @ v。
pub(crate) fn mat_vec(mat: &[Vec<f64>], v: &[f64]) -> Vec<f64> {
    mat.iter().map(|row| dot(row, v)).collect()
}

/// X（K×d）乘 W 转置（W 为 r×d）：结果 K×r，即 numpy 的 X @ W.T。
pub(crate) fn mat_mat_t(x: &[Vec<f64>], w: &[Vec<f64>]) -> Vec<Vec<f64>> {
    x.iter()
        .map(|row| w.iter().map(|w_row| dot(row, w_row)).collect())
        .collect()
}

/// 列均值：numpy mean(axis=0)。
pub(crate) fn col_mean(x: &[Vec<f64>]) -> Vec<f64> {
    if x.is_empty() {
        return Vec::new();
    }
    let d = x[0].len();
    let mut out = vec![0.0; d];
    for row in x {
        for (o, v) in out.iter_mut().zip(row.iter()) {
            *o += v;
        }
    }
    let n = x.len() as f64;
    out.iter_mut().for_each(|o| *o /= n);
    out
}
