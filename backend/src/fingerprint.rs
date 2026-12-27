//! ModelTrace 指纹算法的 Rust 移植（进行中）。
//!
//! 上游算法为 MIT 许可证（见 `vendor/modeltrace/LICENSE`），移植依据为
//! 上游公开源码。归因部分完成前必须用上游 Python 实现做对照测试，
//! 验证候选排名与概率在容差内一致，才可用于正式检测。

/// 从模型回复中提取指纹数字。
///
/// 与上游解析规则对齐：取连续数字串，字母等分隔符切断数字串，
/// 只保留 1..=355 的值。细节（小数、负号等边界）待对照测试时逐项核对。
#[allow(dead_code)]
pub(crate) fn parse_numbers(text: &str) -> Vec<u32> {
    let mut numbers = Vec::new();
    let mut current: Option<u64> = None;
    for ch in text.chars() {
        if let Some(digit) = ch.to_digit(10) {
            current = Some(current.unwrap_or(0).saturating_mul(10) + u64::from(digit));
        } else if let Some(value) = current.take() {
            if (1..=355).contains(&value) {
                numbers.push(value as u32);
            }
        }
    }
    if let Some(value) = current {
        if (1..=355).contains(&value) {
            numbers.push(value as u32);
        }
    }
    numbers
}

/// 单个候选模型的归因结果（骨架类型，字段随算法移植补齐）。
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct CandidateScore {
    pub model_id: String,
    pub probability: f64,
}

/// 对多轮回复做指纹归因。
///
/// # 错误
///
/// 算法移植完成前返回错误，避免骨架阶段给出不可信结论。
#[allow(dead_code)]
pub(crate) fn analyze_outputs(
    _responses: &[String],
) -> Result<Vec<CandidateScore>, String> {
    Err("指纹归因算法移植中，尚未可用于检测".to_owned())
}

#[cfg(test)]
mod tests {
    use super::parse_numbers;

    #[test]
    fn extracts_numbers_in_range() {
        assert_eq!(parse_numbers("12, 355, 356, 0, 7"), vec![12, 355, 7]);
        assert_eq!(parse_numbers("a1b22c333"), vec![1, 22, 333]);
        assert!(parse_numbers("没有数字").is_empty());
    }
}
