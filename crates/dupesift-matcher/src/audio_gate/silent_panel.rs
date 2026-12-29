//! Silent videos with activity confined to a central panel can share a backdrop.
//! Compare signed changes inside that panel, allowing cuts, shifts and mirroring.
use super::ViewScene;
use std::collections::HashMap;

use dupesift_core::{Result, types::FileId};
use dupesift_db::{
    Database,
    repo::{FilesRepo, FingerprintsRepo},
};
use dupesift_fingerprint::{
    format::decode_motion,
    inset::{MAX_STEPS, STRIDE},
};

struct Change {
    cells: [i32; 16],
    energy: i64,
}

impl Change {
    fn agrees(&self, other: &Self) -> bool {
        if self.energy < 36 || other.energy < 36 {
            return false;
        }
        [0, 3].into_iter().any(|flip| {
            let dot = self
                .cells
                .iter()
                .enumerate()
                .map(|(i, x)| i64::from(x * other.cells[i ^ flip]))
                .sum::<i64>();
            dot > 0 && 100 * dot * dot >= 81 * self.energy * other.energy
        })
    }
}

struct Panel(Vec<Change>);

impl Panel {
    fn extract(data: &[u8]) -> Option<Self> {
        // Do not extrapolate a truncated first minute to the rest of a movie.
        if !data.len().is_multiple_of(STRIDE) || !(20..MAX_STEPS).contains(&(data.len() / STRIDE)) {
            return None;
        }
        let mut changes = Vec::with_capacity(data.len() / STRIDE);
        for frame in data.chunks_exact(STRIDE) {
            if frame[..64].iter().enumerate().any(|(i, &v)| {
                v.abs_diff(128) > 1 && (!(2..6).contains(&(i / 8)) || !(2..6).contains(&(i % 8)))
            }) {
                return None;
            }
            let cells = std::array::from_fn(|i| i32::from(frame[18 + i / 4 * 8 + i % 4]) - 128);
            let energy = cells.iter().map(|c| i64::from(c * c)).sum();
            changes.push(Change { cells, energy });
        }
        (changes.iter().filter(|c| c.energy >= 36).count() >= 10).then_some(Self(changes))
    }

    fn shares_run(&self, other: &Self) -> bool {
        // Three active seconds on any one diagonal suffice to abstain. Slow
        // sections need not vote, and no particular cut position is assumed.
        let mut votes = [0_u8; MAX_STEPS * 2];
        for (i, left) in self.0.iter().enumerate() {
            for (j, right) in other.0.iter().enumerate() {
                if left.agrees(right) {
                    let count = &mut votes[MAX_STEPS + i - j];
                    *count += 1;
                    if *count >= 3 {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[derive(Default)]
pub struct SilentPanels(HashMap<FileId, Panel>, HashMap<FileId, Vec<ViewScene>>);

// With at most two silent scenes there is no reliable temporal vote.
// Preserve exact full views and allow reflection of the entire view set.
fn sparse_agrees(a: &ViewScene, b: &ViewScene) -> bool {
    agrees(a, b, 10)
}

// A single scene can explain most of a static clip at arbitrary offsets.
fn repetitive(scenes: &[ViewScene]) -> bool {
    scenes.iter().any(|x| {
        scenes
            .iter()
            .filter(|y| super::hd(x.views[0], y.views[0]) <= super::VOTE_DISTANCE)
            .count()
            * 3
            >= scenes.len() * 2
    })
}

fn strong_scene(x: &ViewScene, y: &ViewScene) -> bool {
    agrees(x, y, 24) || x.views.iter().any(|v| y.views.contains(v))
}

// Allow a crop to match just one view, but require the same offset (within
// one sample) at two separate points unless one scene is already conclusive.
fn shares_short_run(a: &[ViewScene], b: &[ViewScene]) -> bool {
    let mut anchors = Vec::new();
    for x in a {
        for y in b {
            if strong_scene(x, y) {
                return true;
            }
            if super::views_dist(x, y) <= 4 {
                let (t, u) = (x.timestamp_ms, y.timestamp_ms);
                if anchors.iter().any(|&(p, q)| {
                    t - p >= 3000 && u - q >= 3000 && (t - u).abs_diff(p - q) <= 1000
                }) {
                    return true;
                }
                anchors.push((t, u));
            }
        }
    }
    false
}

// A short, weak partial vote should have at least one close scene anywhere.
// Protect exact crop matches as well as any missing view.
pub(super) fn unsupported_short(a: &[ViewScene], b: &[ViewScene]) -> bool {
    [a, b].iter().all(|s| {
        (8..=20).contains(&s.len())
            && s.last().is_some_and(|v| v.timestamp_ms < 20000)
            && s.iter().all(|v| !v.views.contains(&0))
    }) && !a.iter().any(|x| b.iter().any(|y| strong_scene(x, y)))
}

fn agrees(a: &ViewScene, b: &ViewScene, limit: u32) -> bool {
    [0, 3].into_iter().any(|shift| {
        a.views[0] == b.views[shift]
            || a.views
                .iter()
                .enumerate()
                .map(|(i, x)| (x ^ b.views[(i + shift) % 6]).count_ones())
                .sum::<u32>()
                <= limit
    })
}

impl SilentPanels {
    /// Check repetitive short clips with complete views and no supporting audio evidence.
    /// Filter by actual duration: the last scene can precede a long static tail.
    pub fn load_short(&mut self, db: &Database, ids: &[FileId]) -> Result<()> {
        if ids.len() < 2 {
            return Ok(());
        }
        let short: Vec<_> = FilesRepo::new(db.conn())
            .list_active_previews_by_ids(ids)?
            .into_iter()
            .filter(|f| f.duration.is_some_and(|d| d.as_millis() <= 20_000))
            .map(|f| f.id)
            .collect();
        if short.len() < 2 {
            return Ok(());
        }
        let repo = FingerprintsRepo::new(db.conn());
        for chunk in short.chunks(64) {
            for (id, blob) in repo.get_active_partial_by_ids(chunk)? {
                if let Ok(n @ 3..=20) = dupesift_fingerprint::format::tier2_scene_count(&blob)
                    && let Some(frames) = super::decode_view_scenes(&blob)
                    && frames.len() == n
                    && frames.iter().all(|f| !f.views.contains(&0))
                    && repetitive(&frames)
                {
                    self.1.insert(id, frames);
                }
            }
        }
        Ok(())
    }

    /// Only pass IDs with confirmed full-track silence.
    pub fn load(db: &Database, ids: &[FileId]) -> Result<Self> {
        let mut panels = Self::default();
        if ids.len() >= 2 {
            let repo = FingerprintsRepo::new(db.conn());
            for chunk in ids.chunks(64) {
                for (id, blob) in repo.get_active_partial_by_ids(chunk)? {
                    if let Ok(n @ 1..=2) = dupesift_fingerprint::format::tier2_scene_count(&blob)
                        && let Some(frames) = super::decode_view_scenes(&blob)
                        && frames.len() == n
                        && frames.iter().all(|f| !f.views.contains(&0))
                    {
                        panels.1.insert(id, frames);
                    }
                    if let Ok(data) = decode_motion(&blob)
                        && let Some(panel) = Panel::extract(&data)
                    {
                        panels.0.insert(id, panel);
                    }
                }
            }
        }
        Ok(panels)
    }

    #[must_use]
    pub fn rejects(&self, a: FileId, b: FileId) -> bool {
        if let Some((x, y)) = self.1.get(&a).zip(self.1.get(&b)) {
            return match (x.len(), y.len()) {
                (1..=2, 1..=2) => !x.iter().any(|i| y.iter().any(|j| sparse_agrees(i, j))),
                (3.., 3..) => !shares_short_run(x, y),
                _ => false,
            };
        }
        self.0
            .get(&a)
            .zip(self.0.get(&b))
            .is_some_and(|(x, y)| !x.shares_run(y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_static_copies_need_two_aligned_anchors_or_one_exact_view() {
        let scenes = |base: u64| {
            (0..5)
                .map(|i| ViewScene {
                    timestamp_ms: i * 2000,
                    views: [base ^ (1 << i); 6],
                })
                .collect::<Vec<_>>()
        };
        let a = scenes(1 << 32);
        let mut b = scenes(u64::MAX);
        assert!(repetitive(&a));
        let mut varied = a.clone();
        for (i, s) in varied.iter_mut().enumerate() {
            s.views[0] = 0xff << (i * 8);
        }
        assert!(!repetitive(&varied));
        let mut gates = SilentPanels::default();
        let mut rejects = |b: &[ViewScene]| {
            gates.1.insert(FileId(1), a.clone());
            gates.1.insert(FileId(2), b.to_vec());
            gates.rejects(FileId(1), FileId(2))
        };
        assert!(rejects(&b));
        b[0].views[0] = a[0].views[0] ^ (3 << 20);
        assert!(rejects(&b));
        b[3].views[0] = a[3].views[0] ^ (3 << 20);
        assert!(!rejects(&b));
        b[3].timestamp_ms = 2000;
        assert!(rejects(&b));
        b[3].views[0] = u64::MAX;
        b[4].views[3] = a[2].views[1];
        assert!(!rejects(&b));
    }

    #[test]
    fn weak_short_vote_preserves_any_anchor_or_incomplete_views() {
        let a = [ViewScene {
            timestamp_ms: 0,
            views: [1; 6],
        }; 8];
        let mut b = [ViewScene {
            timestamp_ms: 0,
            views: [u64::MAX; 6],
        }; 8];
        assert!(unsupported_short(&a, &b));
        b[7].views[4] = 1;
        assert!(!unsupported_short(&a, &b));
        b[7].views[4] = 0;
        assert!(!unsupported_short(&a, &b));
    }

    #[test]
    fn sparse_preserves_reflection_and_abstains_on_missing_partner() {
        let a = ViewScene {
            timestamp_ms: 0,
            views: [1, 2, 3, 4, 5, 6],
        };
        let mut b = a;
        b.views.rotate_left(3);
        assert!(sparse_agrees(&a, &b));
        b.views = [u64::MAX; 6];
        assert!(!sparse_agrees(&a, &b));
        let mut gates = SilentPanels::default();
        gates.1.insert(FileId(1), vec![a]);
        assert!(!gates.rejects(FileId(1), FileId(2)));
    }

    fn track(column: usize) -> Vec<u8> {
        let mut data = vec![128; 30 * STRIDE];
        for frame in data.chunks_exact_mut(STRIDE) {
            frame[18 + column] = 150;
        }
        data
    }

    #[test]
    fn rejects_only_independent_motion_inside_quiet_borders() {
        let a = Panel::extract(&track(0)).unwrap();
        let b = Panel::extract(&track(1)).unwrap();
        assert!(!a.shares_run(&b));
        assert!(a.shares_run(&Panel::extract(&track(3)).unwrap()));
        let mut clip = track(1);
        clip[10 * STRIDE..18 * STRIDE].copy_from_slice(&track(0)[..8 * STRIDE]);
        assert!(a.shares_run(&Panel::extract(&clip).unwrap()));
        clip[0] = 141;
        assert!(Panel::extract(&clip).is_none());
        assert!(Panel::extract(&vec![128; 30 * STRIDE]).is_none());
        assert!(Panel::extract(&track(0)[1..]).is_none());
    }
}
