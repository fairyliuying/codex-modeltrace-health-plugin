#!/usr/bin/env python3
"""生成 Rust 移植的对照测试向量。

用上游 ModelTrace Python 实现（MIT）对固定输入计算期望输出，
写入 backend/tests/fixtures/parity_vectors.json。Rust 侧测试必须在
容差内复现这些结果（候选排名一致，概率绝对误差 < 1e-6 量级）。

用法：
    MODELTRACE_SRC=~/workspace/ModelTrace python3 scripts/gen_parity_vectors.py

上游源码只用于生成期望值，不随插件分发。
"""

from __future__ import annotations

import json
import os
import random
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = Path(os.environ.get("MODELTRACE_SRC", "~/workspace/ModelTrace")).expanduser()
sys.path.insert(0, str(SRC))

import fingerprint as fp  # noqa: E402

BANK = json.loads((ROOT / "vendor/modeltrace/data/unified_bank.json").read_text())
SOURCE = json.loads((ROOT / "vendor/modeltrace/SOURCE.json").read_text())


def sample_from_counts(model_id: str, length: int, rng: random.Random) -> list[int]:
    model = next(m for m in BANK["models"] if m["id"] == model_id)
    counts = model["counts"]
    population = list(range(1, len(counts) + 1))
    return rng.choices(population, weights=counts, k=length)


def to_text(numbers: list[int]) -> str:
    return ", ".join(str(n) for n in numbers)


def run_case(name: str, sequences: list[list[int]]) -> dict:
    outputs = [
        {"text": to_text(seq), "expected_count": len(seq)} for seq in sequences
    ]
    result = fp.analyze_global_outputs(outputs, BANK)
    return {
        "name": name,
        "sequences": sequences,
        "expected": {
            "prediction": result["prediction"],
            "probability": result["probability"],
            "inLibraryProbability": result["in_library_probability"],
            "decision": result["decision"],
            "acceptedModel": result["accepted_model"],
            "unknownProbability": result["unknown_probability"],
            "runnerUpCandidate": result["runner_up_candidate"],
            "familyPrediction": result["family_prediction"],
            "familyProbability": result["family_probability"],
            "usedOutputs": result["used_outputs"],
            "results": [
                {
                    "model": item["model"],
                    "probability": item["probability"],
                    "inLibraryProbability": item["in_library_probability"],
                    "score": item["score"],
                    "profileSimilarity": item["profile_similarity"],
                }
                for item in result["results"]
            ],
        },
    }


def main() -> None:
    cases = []

    rng = random.Random(42)
    cases.append(
        run_case(
            "uniform_random_3",
            [[rng.randint(1, 355) for _ in range(325)] for _ in range(3)],
        )
    )

    rng = random.Random(7)
    cases.append(
        run_case(
            "sampled_gpt54_3",
            [sample_from_counts("gpt-5.4", 325, rng) for _ in range(3)],
        )
    )

    claude = next(m["id"] for m in BANK["models"] if m["family"] == "claude")
    rng = random.Random(11)
    cases.append(run_case("sampled_claude_1", [sample_from_counts(claude, 320, rng)]))

    rng = random.Random(99)
    cases.append(
        run_case(
            "skewed_low_3",
            [
                [int(355 * rng.random() ** 2) + 1 for _ in range(330)]
                for _ in range(3)
            ],
        )
    )

    rng = random.Random(123)
    cases.append(
        run_case(
            "sampled_gpt54_1",
            [sample_from_counts("gpt-5.4", 308, rng)],
        )
    )

    # 真实参考回复（上游 data/*_reference.jsonl），给出可接受的归因案例。
    for name, filename in [
        ("reference_gpt54_3", "gpt_reference.jsonl"),
        ("reference_claude_3", "claude_reference.jsonl"),
    ]:
        rows = [
            json.loads(line)
            for line in (SRC / "data" / filename).read_text().splitlines()
            if line.strip()
        ]
        first_model = rows[0]["model_id"]
        sequences = [
            fp.parse_numbers(row["text"])
            for row in rows
            if row["model_id"] == first_model and row.get("strict_valid")
        ][:3]
        cases.append(run_case(name, sequences))

    parse_cases = [
        "12, 355, 356, 0, 7",
        "a1b22c333",
        "1 2 3 abc 10 20 30 40",
        "前言 5 6 7 正文：100, 200, 300, 50, 60",
        "没有数字",
        "355",
        "1.5, 2.75, 100",
        "-5, -10, 42",
    ]
    parse_vectors = [
        {"text": text, "expected": fp.parse_numbers(text)} for text in parse_cases
    ]

    fixture = {
        "bankSourceCommit": SOURCE["commit"],
        "bankSchema": BANK["schema"],
        "cases": cases,
        "parseCases": parse_vectors,
    }
    out = ROOT / "backend/tests/fixtures/parity_vectors.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(fixture, ensure_ascii=False, indent=1))
    print(f"wrote {out} ({out.stat().st_size} bytes)")
    for case in cases:
        exp = case["expected"]
        print(
            case["name"],
            "->",
            exp["prediction"],
            f"p={exp['probability']:.4f}",
            f"unknown={exp['unknownProbability']:.4f}",
            exp["decision"],
        )


if __name__ == "__main__":
    main()
