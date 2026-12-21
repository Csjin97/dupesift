//! 통합 테스트가 함께 쓰는 합성 지문 헬퍼.
//! 같은 구현이 테스트 파일마다 복제돼 있던 것을 모았다.
//! 테스트 바이너리마다 전체가 포함되므로 미사용 경고를 끈다.
#![allow(dead_code)]

use dupesift_core::types::{Blake3Hash, Codec, FileId, NormalizedPath, Resolution, VideoDuration};
use dupesift_db::Database;
use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, NewFile, SimilarityEdgesRepo, TrustLevel};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

pub fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub fn fresh_db() -> Database {
    dupesift_db::open_in_memory().expect("open in-memory db")
}

pub fn sorted_pair(a: FileId, b: FileId) -> Vec<i64> {
    let mut v = vec![a.0, b.0];
    v.sort_unstable();
    v
}

pub fn canonical_pair(a: FileId, b: FileId) -> (FileId, FileId) {
    if a.0 <= b.0 { (a, b) } else { (b, a) }
}

pub fn persisted_edge(
    db: &Database,
    clip: FileId,
    source: FileId,
) -> dupesift_db::repo::SimilarityEdge {
    let want = canonical_pair(clip, source);
    SimilarityEdgesRepo::new(db.conn())
        .list_by_trust(TrustLevel::Possible)
        .expect("list possible edges")
        .into_iter()
        .find(|e| canonical_pair(e.file_a, e.file_b) == want)
        .unwrap_or_else(|| panic!("no persisted POSSIBLE edge for clip⊂source pair {want:?}"))
}

pub fn flip_low_bits(h: u64, n: u32) -> u64 {
    if n == 0 {
        return h;
    }
    let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
    h ^ mask
}

pub fn source_seq(seed: u64, n: usize) -> Tier2Fingerprint {
    let mut state = seed;
    let scenes = (0..n)
        .map(|i| SceneHash {
            timestamp_ms: i as u64 * 1000,
            phash: splitmix64(&mut state) | 1,
        })
        .collect();
    Tier2Fingerprint { scenes }
}

pub fn clip_of(
    source: &Tier2Fingerprint,
    start: usize,
    len: usize,
    perturb: u32,
) -> Tier2Fingerprint {
    let scenes = source.scenes[start..start + len]
        .iter()
        .enumerate()
        .map(|(i, s)| SceneHash {
            timestamp_ms: i as u64 * 1000,
            phash: flip_low_bits(s.phash, perturb),
        })
        .collect();
    Tier2Fingerprint { scenes }
}

pub fn source_embedding(
    seed: u64,
    n: usize,
    at: usize,
    clip: &Tier2Fingerprint,
) -> Tier2Fingerprint {
    let mut src = source_seq(seed, n);
    for (k, s) in clip.scenes.iter().enumerate() {
        src.scenes[at + k] = SceneHash {
            timestamp_ms: (at + k) as u64 * 1000,
            phash: s.phash,
        };
    }
    src
}

/// trust 등급이 일치하는 그룹의 멤버 구성을 정렬해 뽑는다.
///
/// 같은 이름으로 서로 다른 trust와 gid 범위를 훑던 두 사본을 합쳤다.
/// 무엇을 훑는지가 호출부에 드러나도록 둘 다 인자로 받는다.
pub fn members_snapshot(db: &Database, trust: TrustLevel, max_gid: i64) -> Vec<Vec<i64>> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut snapshots = Vec::new();
    for gid in 1..=max_gid {
        if let Some(group) = repo.get(gid).expect("get group")
            && group.trust_level == trust
        {
            let mut members: Vec<i64> = repo
                .list_members(gid)
                .expect("members")
                .into_iter()
                .map(|f| f.0)
                .collect();
            members.sort_unstable();
            snapshots.push(members);
        }
    }
    snapshots.sort();
    snapshots
}

/// 시드 파일의 기준 시각. 테스트 파일마다 같은 값을 각자 두고 있던 것을 모았다.
pub const T0: i64 = 1_700_000_000;
pub const MTIME: i64 = 1_700_000_000_000_000_000;

/// 테스트용 `files` 행을 만든다.
///
/// 파일마다 `seed_file`이 8가지 구현·4가지 시그니처로 갈라져 있었다. 어떤 필드를
/// 채우느냐만 달랐으므로, 설정하는 것만 이름으로 밝히는 빌더로 합쳤다.
/// 지정하지 않은 필드는 `None`이며 크기·시각은 아래 기본값을 쓴다.
pub struct FileSeed<'a> {
    path: &'a str,
    size_bytes: i64,
    content_hash: Option<Blake3Hash>,
    codec: Option<Codec>,
    duration: Option<VideoDuration>,
    fps_x1000: Option<i32>,
    resolution: Option<Resolution>,
    bitrate_bps: Option<i64>,
    container: Option<String>,
    encoder_tags: Option<String>,
}

impl<'a> FileSeed<'a> {
    #[must_use]
    pub fn new(path: &'a str) -> Self {
        Self {
            path,
            size_bytes: 1024,
            content_hash: None,
            codec: None,
            duration: None,
            fps_x1000: None,
            resolution: None,
            bitrate_bps: None,
            container: None,
            encoder_tags: None,
        }
    }

    #[must_use]
    pub fn size(mut self, bytes: i64) -> Self {
        self.size_bytes = bytes;
        self
    }

    #[must_use]
    pub fn hash(mut self, hash: Blake3Hash) -> Self {
        self.content_hash = Some(hash);
        self
    }

    #[must_use]
    pub fn codec(mut self, codec: Codec) -> Self {
        self.codec = Some(codec);
        self
    }

    #[must_use]
    pub fn h264(self) -> Self {
        self.codec(Codec::H264)
    }

    #[must_use]
    pub fn duration_ms(mut self, ms: u64) -> Self {
        self.duration = Some(VideoDuration::from_millis(ms));
        self
    }

    #[must_use]
    pub fn fps(mut self, fps: u32) -> Self {
        self.fps_x1000 = Some(i32::try_from(fps * 1000).expect("fps fits i32"));
        self
    }

    #[must_use]
    pub fn resolution(mut self, resolution: Resolution) -> Self {
        self.resolution = Some(resolution);
        self
    }

    #[must_use]
    pub fn bitrate(mut self, bps: i64) -> Self {
        self.bitrate_bps = Some(bps);
        self
    }

    #[must_use]
    pub fn container(mut self, container: impl Into<String>) -> Self {
        self.container = Some(container.into());
        self
    }

    #[must_use]
    pub fn encoder_tags(mut self, tags: impl Into<String>) -> Self {
        self.encoder_tags = Some(tags.into());
        self
    }

    /// `files` 행을 넣고 id를 돌려준다.
    pub fn insert(self, db: &Database) -> FileId {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(self.path),
                size_bytes: self.size_bytes,
                mtime_ns: MTIME,
                content_hash: self.content_hash,
                codec: self.codec,
                duration: self.duration,
                fps_x1000: self.fps_x1000,
                resolution: self.resolution,
                bitrate_bps: self.bitrate_bps,
                container: self.container,
                encoder_tags: self.encoder_tags,
                first_seen_at: T0,
                last_seen_at: T0,
                ..Default::default()
            })
            .expect("insert file")
    }
}
