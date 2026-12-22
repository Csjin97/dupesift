//! Active libraries must use one sampling profile; old envelopes remain decodable for tools.
use dupesift_core::{Error, Result};
use dupesift_db::map_err;
use dupesift_db::repo::SystemMetadataRepo;
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use rusqlite::Connection;

pub const PROFILE_KEY: &str = "fingerprint_format";
pub const PLAN_PREFIX: &str = "plan-fp-rebuild-";

fn is_old(version: u32) -> Result<bool> {
    if version == 0 || version > u32::from(FORMAT_VERSION) {
        return Err(Error::Unsupported(
            "Library fingerprint profile is unsupported by this build".into(),
        ));
    }
    Ok(version < u32::from(FORMAT_VERSION))
}

/// Read-only inspection, also used before accepting migrate and by the standalone daemon.
pub fn requires_rebuild(conn: &Connection) -> Result<bool> {
    let mut old = false;
    if dupesift_db::table_exists(conn, "system_metadata")?
        && let Some(value) = SystemMetadataRepo::new(conn).get(PROFILE_KEY)?
    {
        old |= is_old(
            value
                .parse()
                .map_err(|_| Error::Database("Invalid fingerprint profile marker".into()))?,
        )?;
    }
    // Blobs are deduplicated and garbage-collected with their refs, so one pass over each table
    // covers every tier1/tier2/partial header and per-file format version.
    if dupesift_db::table_exists(conn, "fingerprint_refs")? {
        let mut stmt = conn
            .prepare("SELECT DISTINCT format_version FROM fingerprint_refs")
            .map_err(map_err)?;
        for version in stmt
            .query_map([], |r| r.get::<_, u32>(0))
            .map_err(map_err)?
        {
            old |= is_old(version.map_err(map_err)?)?;
        }
    }
    if dupesift_db::table_exists(conn, "fingerprint_blobs")? {
        let mut stmt = conn
            .prepare("SELECT substr(data,1,6) FROM fingerprint_blobs")
            .map_err(map_err)?;
        for header in stmt
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(map_err)?
        {
            old |= is_old(u32::from(
                format::peek_header(&header.map_err(map_err)?)?.version,
            ))?;
        }
    }
    Ok(old)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile};

    #[test]
    fn older_formats_require_explicit_rebuild_from_marker_refs_or_blob() {
        for prev in [1u8, 2u8, 3u8, 4u8, 5u8] {
            let prev_str = prev.to_string();
            let db = dupesift_db::open_in_memory().unwrap();
            SystemMetadataRepo::new(db.conn())
                .set(PROFILE_KEY, &prev_str)
                .unwrap();
            assert!(
                requires_rebuild(db.conn()).unwrap(),
                "format {prev} marker must trigger rebuild"
            );
            assert_eq!(
                SystemMetadataRepo::new(db.conn())
                    .get(PROFILE_KEY)
                    .unwrap()
                    .as_deref(),
                Some(prev_str.as_str()),
                "inspection must be read-only"
            );
            for old_blob in [false, true] {
                let db = dupesift_db::open_in_memory().unwrap();
                let id = FilesRepo::new(db.conn())
                    .insert(&NewFile {
                        path: dupesift_core::NormalizedPath::new("/synthetic/old-format.mp4"),
                        ..Default::default()
                    })
                    .unwrap();
                let fp = dupesift_fingerprint::build_tier1(
                    dupesift_core::VideoDuration::ZERO,
                    dupesift_core::Codec::H264,
                    &[],
                    &[],
                );
                let mut blob = format::encode_tier1_with_crops(&fp, None).unwrap();
                if old_blob {
                    blob[4] = prev;
                }
                FingerprintsRepo::new(db.conn())
                    .upsert(&Fingerprint {
                        file_id: id,
                        tier1_global: blob,
                        tier2_temporal: None,
                        format_version: if old_blob {
                            u32::from(FORMAT_VERSION)
                        } else {
                            u32::from(prev)
                        },
                        created_at: 0,
                    })
                    .unwrap();
                assert!(
                    requires_rebuild(db.conn()).unwrap(),
                    "prev={prev}, old_blob={old_blob}"
                );
            }
        }
    }

    #[test]
    fn current_format_needs_no_rebuild_and_unknown_versions_are_rejected() {
        let db = dupesift_db::open_in_memory().unwrap();
        assert!(!requires_rebuild(db.conn()).unwrap());
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/current.mp4"),
                ..Default::default()
            })
            .unwrap();
        let tier1 = dupesift_fingerprint::build_tier1(
            dupesift_core::VideoDuration::ZERO,
            dupesift_core::Codec::H264,
            &[],
            &[],
        );
        let mut blob = format::encode_tier1_with_crops(&tier1, None).unwrap();
        let repo = FingerprintsRepo::new(db.conn());
        let upsert = |blob: &[u8]| {
            repo.upsert(&Fingerprint {
                file_id: id,
                tier1_global: blob.to_vec(),
                tier2_temporal: None,
                format_version: u32::from(FORMAT_VERSION),
                created_at: 0,
            })
            .unwrap();
        };
        upsert(&blob);
        SystemMetadataRepo::new(db.conn())
            .set(PROFILE_KEY, &FORMAT_VERSION.to_string())
            .unwrap();
        assert!(!requires_rebuild(db.conn()).unwrap());
        // A blob from a newer build is unsupported, never silently treated as current.
        blob[4] = FORMAT_VERSION + 1;
        upsert(&blob);
        assert!(requires_rebuild(db.conn()).is_err());
    }
}
