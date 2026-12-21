use crate::common;
use common::fixture;

use std::io::BufReader;
use std::path::PathBuf;

use dupesift_core::Error;

use dupesift_parser::ContainerKind;
use dupesift_parser::mp4::{probe_mp4, read_mp4_tolerant};

fn box_header(size: u32, fourcc: &[u8]) -> Vec<u8> {
    let mut v = size.to_be_bytes().to_vec();
    v.extend_from_slice(fourcc);
    v
}

fn with_overshoot_garbage(base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    v.extend_from_slice(&box_header(500_000_000, b"junk"));
    v
}

fn write_mp4(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.mp4");
    std::fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn raw_read(bytes: &[u8]) -> Result<mp4parse::MediaContext, mp4parse::Error> {
    mp4parse::read_mp4(&mut BufReader::new(std::io::Cursor::new(bytes.to_vec())))
}

#[test]
fn t1_overshoot_garbage_all_four_parsers_recover() {
    let base = std::fs::read(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    let craft = with_overshoot_garbage(&base);

    assert!(
        raw_read(&craft).is_err(),
        "crafted overshoot fixture must reproduce the raw mp4parse failure"
    );

    let (_dir, path) = write_mp4(&craft);

    assert!(
        read_mp4_tolerant(&path).is_ok(),
        "read_mp4_tolerant must recover the clip past trailing garbage"
    );

    probe_mp4(&path, ContainerKind::Mp4).expect("probe_mp4 recovers metadata");
}

#[test]
fn t5_garbage_before_moov_stays_error() {
    let base = std::fs::read(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    let mut craft = base[..32].to_vec();
    craft.extend_from_slice(&box_header(500_000_000, b"junk"));
    craft.extend_from_slice(&base[32..]);

    let (_dir, path) = write_mp4(&craft);

    let err = read_mp4_tolerant(&path).expect_err("trimmed-away moov must not parse");
    assert!(
        matches!(err, Error::Parse(_)),
        "expected Parse, got {err:?}"
    );
    assert!(probe_mp4(&path, ContainerKind::Mp4).is_err());
}

#[test]
fn t6_fit_declaring_trailing_garbage_returns_original_error() {
    let base = std::fs::read(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    let body = [0u8; 40];
    let mut craft = base.clone();
    craft.extend_from_slice(&box_header(8 + u32::try_from(body.len()).unwrap(), b"moov"));
    craft.extend_from_slice(&body);

    let raw_err = raw_read(&craft).expect_err("malformed fit-declaring moov must fail raw");

    let (_dir, path) = write_mp4(&craft);
    let err = read_mp4_tolerant(&path).expect_err("fit-declaring garbage is not trimmed");
    assert_eq!(
        format!("{err:?}"),
        format!("{:?}", Error::Parse(format!("mp4parse: {raw_err}"))),
        "fit-declaring residual must surface the ORIGINAL error unchanged"
    );
}

#[test]
fn t7_legit_fitting_trailing_box_is_not_trimmed() {
    let mut craft = std::fs::read(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    let pad = [0u8; 8];
    craft.extend_from_slice(&box_header(8 + u32::try_from(pad.len()).unwrap(), b"free"));
    craft.extend_from_slice(&pad);

    let raw = raw_read(&craft).expect("mp4parse tolerates a fitting trailing free box");
    let (_dir, path) = write_mp4(&craft);
    let tol = read_mp4_tolerant(&path).expect("tolerant reader is a no-op on a valid file");
    assert_eq!(
        tol.tracks.len(),
        raw.tracks.len(),
        "no-op: tolerant parse must equal raw parse for a legit fitting tail"
    );
}

#[test]
fn t8_never_masks_original_error_with_trim_derived_one() {
    let base = std::fs::read(fixture("black_320x180_30fps_1s.mp4")).unwrap();
    let mut craft = base[..32].to_vec();
    craft.extend_from_slice(&box_header(500_000_000, b"junk"));
    craft.extend_from_slice(&base[32..]);

    let raw_err = raw_read(&craft).expect_err("crafted file must fail raw");
    let raw_msg = format!("{raw_err}");

    let (_dir, path) = write_mp4(&craft);
    let err = read_mp4_tolerant(&path).expect_err("must stay an error");
    let Error::Parse(msg) = &err else {
        panic!("expected Parse, got {err:?}");
    };
    assert_eq!(msg, &format!("mp4parse: {raw_msg}"));
    assert!(
        !msg.contains("MoovMissing"),
        "helper masked the original error with the trim-derived retry error: {msg}"
    );
}
