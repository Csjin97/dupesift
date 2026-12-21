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

pub fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .expect("path has file name")
        .to_string_lossy()
        .into_owned()
}
