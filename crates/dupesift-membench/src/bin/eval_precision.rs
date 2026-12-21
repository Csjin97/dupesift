//! 인덱싱된 DB의 중복 그룹을 합성 코퍼스 manifest와 비교한다.
//! 사용법: `eval_precision <db_path> <manifest.tsv>`

use std::path::Path;
use std::process::ExitCode;

use dupesift_db::open_file;
use dupesift_membench::eval::{load_db, parse_manifest, score_with_snapshot};

fn run(db_path: &Path, manifest_path: &Path) -> Result<bool, String> {
    let text = std::fs::read_to_string(manifest_path).map_err(|e| e.to_string())?;
    let entries = parse_manifest(&text)?;
    let db = open_file(db_path).map_err(|e| e.to_string())?;
    let snapshot = load_db(&db)?;
    let indexed: Vec<String> = snapshot.names.values().cloned().collect();
    let report = score_with_snapshot(
        &entries,
        &indexed,
        &snapshot.predicted,
        &snapshot.metadata,
        &snapshot.binary_id,
    );
    print!("{report}");
    Ok(report.is_clean())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let (Some(db), Some(manifest)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: eval_precision <db_path> <manifest.tsv>");
        return ExitCode::FAILURE;
    };
    match run(Path::new(db), Path::new(manifest)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("eval_precision failed: {e}");
            ExitCode::FAILURE
        }
    }
}
