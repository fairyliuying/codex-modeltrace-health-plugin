//! 与上游 Python 实现的对照测试。
//!
//! 期望值由 scripts/gen_parity_vectors.py 用上游 ModelTrace（MIT）生成，
//! 存于 tests/fixtures/parity_vectors.json。断言：预测/决策/家族/亚军与
//! 候选排名精确一致；概率类数值绝对误差 ≤ 1e-6。

use codex_modeltrace_health_plugin::fingerprint::{analyze_sequences, parse_numbers};
use serde_json::Value;
use std::time::Instant;

const TOLERANCE: f64 = 1e-6;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/parity_vectors.json"))
        .expect("对照向量 JSON 应可解析")
}

fn check_close(case: &str, field: &str, actual: f64, expected: f64, max_error: &mut f64) {
    let error = (actual - expected).abs();
    if error > *max_error {
        *max_error = error;
    }
    assert!(
        error <= TOLERANCE,
        "{case} {field}: actual={actual} expected={expected} error={error:e}"
    );
}

#[test]
fn parse_cases_match() {
    let fixture = fixture();
    for case in fixture["parseCases"].as_array().expect("parseCases") {
        let text = case["text"].as_str().expect("text");
        let expected: Vec<u32> = case["expected"]
            .as_array()
            .expect("expected")
            .iter()
            .map(|v| v.as_u64().expect("number") as u32)
            .collect();
        assert_eq!(parse_numbers(text), expected, "parse case: {text:?}");
    }
}

#[test]
fn attribution_cases_match() {
    let fixture = fixture();
    let mut max_error = 0.0f64;
    for case in fixture["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let sequences: Vec<Vec<u32>> = case["sequences"]
            .as_array()
            .expect("sequences")
            .iter()
            .map(|seq| {
                seq.as_array()
                    .expect("sequence")
                    .iter()
                    .map(|v| v.as_u64().expect("number") as u32)
                    .collect()
            })
            .collect();
        let expected = &case["expected"];

        let started = Instant::now();
        let result =
            analyze_sequences(&sequences).unwrap_or_else(|e| panic!("{name} 分析失败: {e}"));
        let elapsed = started.elapsed();
        eprintln!(
            "{name}: {} 序列分析耗时 {:?}（含首次解码时偏高）",
            sequences.len(),
            elapsed
        );

        assert_eq!(
            result.prediction,
            expected["prediction"].as_str().expect("prediction"),
            "{name} prediction"
        );
        assert_eq!(
            result.decision,
            expected["decision"].as_str().expect("decision"),
            "{name} decision"
        );
        assert_eq!(
            result.accepted_model.as_deref(),
            expected["acceptedModel"].as_str(),
            "{name} acceptedModel"
        );
        assert_eq!(
            result.runner_up_candidate.as_deref(),
            expected["runnerUpCandidate"].as_str(),
            "{name} runnerUpCandidate"
        );
        assert_eq!(
            result.family_prediction,
            expected["familyPrediction"]
                .as_str()
                .expect("familyPrediction"),
            "{name} familyPrediction"
        );
        assert_eq!(
            result.used_outputs as u64,
            expected["usedOutputs"].as_u64().expect("usedOutputs"),
            "{name} usedOutputs"
        );

        check_close(
            name,
            "probability",
            result.probability,
            expected["probability"].as_f64().expect("probability"),
            &mut max_error,
        );
        check_close(
            name,
            "inLibraryProbability",
            result.in_library_probability,
            expected["inLibraryProbability"]
                .as_f64()
                .expect("inLibraryProbability"),
            &mut max_error,
        );
        check_close(
            name,
            "unknownProbability",
            result.unknown_probability,
            expected["unknownProbability"]
                .as_f64()
                .expect("unknownProbability"),
            &mut max_error,
        );
        check_close(
            name,
            "familyProbability",
            result.family_probability,
            expected["familyProbability"]
                .as_f64()
                .expect("familyProbability"),
            &mut max_error,
        );

        let expected_results = expected["results"].as_array().expect("results");
        assert_eq!(
            result.results.len(),
            expected_results.len(),
            "{name} results 数量"
        );
        for (actual, exp) in result.results.iter().zip(expected_results.iter()) {
            let model = exp["model"].as_str().expect("model");
            assert_eq!(actual.model_id, model, "{name} 排名顺序");
            check_close(
                name,
                &format!("{model} probability"),
                actual.probability,
                exp["probability"].as_f64().expect("probability"),
                &mut max_error,
            );
            check_close(
                name,
                &format!("{model} inLibraryProbability"),
                actual.in_library_probability,
                exp["inLibraryProbability"]
                    .as_f64()
                    .expect("inLibraryProbability"),
                &mut max_error,
            );
            check_close(
                name,
                &format!("{model} score"),
                actual.score,
                exp["score"].as_f64().expect("score"),
                &mut max_error,
            );
            check_close(
                name,
                &format!("{model} profileSimilarity"),
                actual.profile_similarity,
                exp["profileSimilarity"]
                    .as_f64()
                    .expect("profileSimilarity"),
                &mut max_error,
            );
        }
    }
    eprintln!("全部案例最大绝对误差: {max_error:e}");
}
