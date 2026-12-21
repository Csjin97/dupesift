//! 인덱싱된 제품 DB(dupesift.db)와 실영상 데이터셋(VCSL 또는 FIVR) 정답을 비교 채점한다.
//!
//! 사용법:
//!   eval_real <db_path> <ground_truth.json> [flags]
//!
//! 플래그:
//!   --dataset <vcsl|fivr>  데이터셋 유형 수동 지정 (기본값: GT 파일에서 자동 감지)
//!   --rescue <path>        SSCD rescue JSON (C3 = C2 OR rescue)
//!   --json                 JSON 형식으로 출력
//!   --out-json <path>      결과 JSON을 파일로 저장

#![allow(clippy::doc_markdown)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;

use dupesift_db::open_file;
use dupesift_membench::eval::Kind;
use dupesift_membench::eval::load_db_with_stem;
use dupesift_membench::eval::prediction_pairs;
use dupesift_membench::eval::real::{
    DatasetKind, evaluate_fivr, evaluate_vcsl, load_rescue_file, normalize_ground_truth,
    require_ground_truth_sources,
};

#[derive(Default)]
struct Opts {
    db_path: PathBuf,
    gt_path: PathBuf,
    dataset: Option<DatasetKind>,
    rescue_path: Option<PathBuf>,
    json: bool,
    out_json: Option<PathBuf>,
}

fn parse_args() -> Result<Opts, String> {
    let mut args = std::env::args().skip(1);
    let mut positional = Vec::new();
    let mut opts = Opts::default();

    while let Some(arg) = args.next() {
        if arg == "--json" {
            opts.json = true;
        } else if arg == "--dataset" {
            let val = args.next().ok_or("--dataset 뒤에 값이 필요합니다")?;
            opts.dataset = Some(DatasetKind::from_str(&val)?);
        } else if arg == "--rescue" {
            let val = args.next().ok_or("--rescue 뒤에 경로가 필요합니다")?;
            opts.rescue_path = Some(PathBuf::from(val));
        } else if arg == "--out-json" {
            let val = args.next().ok_or("--out-json 뒤에 경로가 필요합니다")?;
            opts.out_json = Some(PathBuf::from(val));
        } else if arg.starts_with("--") {
            return Err(format!("알 수 없는 플래그: {arg}"));
        } else {
            positional.push(arg);
        }
    }

    if positional.len() < 2 {
        return Err("사용법: eval_real <db_path> <ground_truth.json> [--dataset <vcsl|fivr>] [--rescue <rescue.json>] [--json] [--out-json <path>]".to_string());
    }

    opts.db_path = PathBuf::from(&positional[0]);
    opts.gt_path = PathBuf::from(&positional[1]);
    Ok(opts)
}

fn run(opts: &Opts) -> Result<bool, String> {
    let gt_text = std::fs::read_to_string(&opts.gt_path).map_err(|e| {
        format!(
            "Ground truth 파일 읽기 실패 ({}): {e}",
            opts.gt_path.display()
        )
    })?;
    let gt_val: serde_json::Value = serde_json::from_str(&gt_text).map_err(|e| {
        format!(
            "Ground truth JSON 파싱 실패 ({}): {e}",
            opts.gt_path.display()
        )
    })?;

    let gt = normalize_ground_truth(&gt_val, opts.dataset)?;

    let db = open_file(&opts.db_path)
        .map_err(|e| format!("DB 열기 실패 ({}): {e}", opts.db_path.display()))?;
    let snapshot = load_db_with_stem(&db)?;

    let active_videos: BTreeSet<String> = snapshot.names.values().cloned().collect();
    require_ground_truth_sources(&gt, &active_videos)?;

    let mut pairs = prediction_pairs(&snapshot.predicted);

    if let Some(rescue_path) = &opts.rescue_path {
        let rescue_pairs = load_rescue_file(rescue_path, gt.dataset)?;
        for pair in rescue_pairs {
            pairs.entry(pair).or_insert(Kind::Partial);
        }
    }

    let json_val = match gt.dataset {
        DatasetKind::Vcsl | DatasetKind::Vcdb => {
            let report = evaluate_vcsl(&pairs, &active_videos, &gt);
            if !opts.json {
                print!("{report}");
            }
            serde_json::to_value(&report).map_err(|e| e.to_string())?
        }
        DatasetKind::Fivr => {
            let report = evaluate_fivr(&pairs, &active_videos, &gt);
            if !opts.json {
                print!("{report}");
            }
            serde_json::to_value(&report).map_err(|e| e.to_string())?
        }
    };

    if opts.json {
        let s = serde_json::to_string_pretty(&json_val).map_err(|e| e.to_string())?;
        println!("{s}");
    }

    if let Some(out_path) = &opts.out_json {
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let s = serde_json::to_string_pretty(&json_val).map_err(|e| e.to_string())?;
        std::fs::write(out_path, s)
            .map_err(|e| format!("출력 JSON 쓰기 실패 ({}): {e}", out_path.display()))?;
    }

    Ok(true)
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    match run(&opts) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("eval_real failed: {e}");
            ExitCode::FAILURE
        }
    }
}
