//! 스캐너 통합 테스트가 함께 쓰는 헬퍼.
//! 테스트 바이너리마다 전체가 포함되므로 미사용 경고를 끈다.
#![allow(dead_code)]

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

pub fn touch(path: &Path, body: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    let mut f = File::create(path).expect("create file");
    f.write_all(body).expect("write body");
    f.sync_all().expect("sync");
}

/// 경로 문자열에서 파일 이름만 꺼낸다.
/// `NormalizedPath`를 쓰던 쪽은 `as_str()`로 넘긴다.
pub fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .expect("path has file name")
        .to_string_lossy()
        .into_owned()
}
