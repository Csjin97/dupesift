use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_db::repo::{FilesRepo, NearBandPosting, NearIndexRepo, NearQueryKey, NewFile};
use dupesift_db::{Database, open_in_memory};

fn seed_file(db: &Database, path: &str) -> FileId {
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            ..NewFile::default()
        })
        .expect("파일 추가")
}

fn postings(value: u64) -> Vec<NearBandPosting> {
    (0..8)
        .map(|band| NearBandPosting {
            band,
            band_value: value.rotate_right(u32::from(band) * 8) & 0xff,
        })
        .collect()
}

#[test]
fn rebuild_batches_files_and_postings_with_lossless_phashes() {
    let db = open_in_memory().expect("DB 열기");
    let files: Vec<_> = (0..205)
        .map(|index| seed_file(&db, &format!("/v/{index}.mp4")))
        .collect();
    let indexed: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(index, &file_id)| {
            let phash = 0x8000_0000_0000_0000 | u64::try_from(index).unwrap_or(0);
            (file_id, phash, postings(phash))
        })
        .collect();

    let repo = NearIndexRepo::new(db.conn());
    repo.rebuild(&indexed).expect("near 인덱스 배치 구축");

    let loaded = repo.phashes(&files).expect("pHash 조회");
    assert_eq!(loaded.len(), files.len());
    assert_eq!(loaded[0].1, 0x8000_0000_0000_0000);
    assert_eq!(loaded[204].1, 0x8000_0000_0000_00cc);
}

#[test]
fn replace_and_rebuild_remove_stale_postings() {
    let db = open_in_memory().expect("DB 열기");
    let first = seed_file(&db, "/v/first.mp4");
    let second = seed_file(&db, "/v/second.mp4");
    let repo = NearIndexRepo::new(db.conn());
    repo.replace_file(first, 0x11, &postings(0x11))
        .expect("초기 파일 인덱스");

    repo.rebuild(&[(second, 0x22, postings(0x22))])
        .expect("전체 인덱스 교체");
    assert!(repo.phashes(&[first]).expect("이전 pHash 조회").is_empty());
    assert_eq!(
        repo.candidates(&[NearQueryKey {
            query_file_id: first,
            band: 0,
            band_value: 0x22,
        }])
        .expect("후보 조회"),
        vec![(first, second, 0x22)],
    );
}

#[test]
fn candidates_deduplicate_across_batches_and_preserve_query_ids() {
    let db = open_in_memory().expect("DB 열기");
    let first = seed_file(&db, "/v/first.mp4");
    let second = seed_file(&db, "/v/second.mp4");
    let repo = NearIndexRepo::new(db.conn());
    let postings: Vec<_> = (0..401)
        .map(|band_value| NearBandPosting {
            band: 0,
            band_value,
        })
        .collect();
    let phash = 0x8000_0000_0000_0001;
    repo.replace_file(second, phash, &postings)
        .expect("여러 배치에 걸친 posting 저장");
    let mut keys: Vec<_> = [second, first]
        .into_iter()
        .flat_map(|query_file_id| {
            postings.iter().rev().map(move |posting| NearQueryKey {
                query_file_id,
                band: posting.band,
                band_value: posting.band_value,
            })
        })
        .collect();
    keys.push(keys[0]);
    assert_eq!(
        repo.candidates(&keys).expect("후보 조회"),
        vec![(first, second, phash), (second, second, phash)],
    );
    assert!(repo.candidates(&[]).expect("빈 조회").is_empty());
}
