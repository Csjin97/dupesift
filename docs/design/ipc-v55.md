# IPC 55: comparison evidence and persistent log defaults

> Historical record (IPC 55). The current settings envelope is `DSET` v9; it reads only the released
> v2, v4 and v5 blobs and rejects v3 and v6-v8. Current versions: `crates/dupesift-ipc/src/protocol.rs`.

Source contracts are `crates/dupesift-ipc/src/protocol.rs`, the server RPC dispatch,
and `app/src/lib/ipc/validate.ts`. This bundle has no SQL schema or fingerprint
format change. The protocol mismatch hard gate remains in place.

## Comparison evidence

`comparison_evidence { left_file_id, right_file_id }` returns null or a
`scene_match` pair. Each side contains `file_id`, `timestamp_ms` and opaque
`thumbnail_revision`, in the requested left/right order. Selection follows the
existing matcher's accepted relation: whole full before crop/mirror, near normal
before reflected views and its first accepted crop relation, partial per-query
direction and mirror-candidate gate with the larger query's final relation.
Within that relation, choose by left timestamp, then right timestamp. An accepted
relation that yields no scene pair supplies no evidence; a later relation or the
other partial query never stands in for it.

The query checks current direct pHash relations, review decisions, active
fingerprints and on-disk file revisions. It reuses the partial, whole and near
verification paths without changing their decisions. Exact matches, transitive
links without a direct edge, learned/audio-only relations, missing fingerprints
and changed or missing files have no scene evidence. A null result is not a new
duplicate decision and does not alter best-copy or deletion recommendations.
Evidence compute has its own two-permit pool and never consumes query permits.
A request waits up to 5 seconds for a permit (abandoned when the request is
dropped) and only then answers 429. An aborted request cancels between view
combinations; the DB work lease ends after reading owned inputs, before
computation. Representatives take decode permits before evidence while retaining
the shared total decode cap (including Eco=1): queued evidence keeps waiting, and
a running evidence replay yields its permit to a waiting representative, then
re-queues and completes later. Preemption never surfaces as a failure.

The comparison view uses best-copy and one selected member. Both images and
times change together; superseded requests are aborted and late replies ignored.
No-evidence and failure states label fallback previews as representative images.
Loading uses neutral placeholders, members of one exact group skip the RPC
(mixed clusters still query even with Exact representative trust), and unavailable
matched images show a per-side failure message. Comparison RPCs time out after
15 seconds and leave Retry enabled.

## Thumbnail cache v3

JSON thumbnail requests and `/api/thumbnail/{file_id}` accept optional
`timestamp_ms`. Times must be non-negative integers within JavaScript's safe
integer range. An omitted timestamp requests the indexing capture when cached,
otherwise a representative preview at the earlier of 10% duration and 5000ms. A specified timestamp requests evidence
from the existing canonical sparse decoder, rather than keyframe seek output.
Unavailable samples and decode failures return no image, never a representative
substitute. An evidence URL's optional `rev` must match the current frame revision;
a stale evidence revision is rejected before either image bytes or 304 are returned.
Representative revisions retain their role as source/policy cache hints.

Evidence cache identity combines content identity (or the existing path/metadata
key), evidence purpose, u64 timestamp and version 3. Representative identity is
the approved exception: source identity, representative purpose and the versioned
capture-first, otherwise 10%-duration/5000ms policy, without a timestamp. The same identity drives disk
cache, singleflight, URL revisions and ETags. A future policy change must change
the policy version. Cache hits need no metadata probe. On a miss, known DB
duration selects the representative time; NULL duration is resolved inside the
existing cancellable, concurrency-limited decode path, never replaced with an
unknown-duration 0ms fallback. This exception was approved on 2026-11-21 to
preserve exact-only (no decode) previews without probing during list queries.

Indexing captures populate only the representative slot, keeping list previews warm
after a scan. They never populate evidence slots. Prewarm passes the DB duration
when generating missing representatives, not all evidence timestamps. Different
evidence timestamps remain separate flights; cancellation and foreground
priority are preserved.

Old v2 entries are neither read nor migrated. Background cleanup removes recognized
regular legacy cache files and their PID/sequence temporary files, continuing and
logging individual errors while preserving directories, links and unrelated files.
Sparse replay cost grows with sample position; the small synthetic measurement
is recorded in the step-5 commit rather than presented as a general speedup.

## Log settings: DSET v5

`DaemonSettings.log_level` is optional; null means no saved user choice. DSET v5
stores it. Loading v4, v3 or v2 preserves existing user settings and supplies
null for the new field; unknown envelopes and trailing garbage remain errors.

After startup compatibility approval and settings load, the default level is:
saved user choice, otherwise a valid explicit `RUST_LOG` default, otherwise Info.
Before approval, temporary logging does not mutate the database. Invalid
environment filters produce a warning without exposing their raw contents.
Target/span/field directives remain operator-owned and survive default-level
changes and restarts. Container configuration no longer injects `RUST_LOG=info`.

One daemon async mutex serializes settings load, save and runtime log reload.
HTTP writers await it before blocking DB work; synchronous in-process callers use
the same mutex. Both paths first take the reset work lease, then the mutex: a save
during `ResetAll` is rejected with `RESET_IN_PROGRESS`, and a reset waits for an
in-flight save. The default applies immediately, without an analysis boundary.
The legacy `set_log_level` RPC/action has been removed.
Save/reload errors are reported, with rollback attempted rather than reporting
success for a partially applied choice. The UI uses the serialized settings
queue, not sessionStorage. `log_filter` reports the applied default, environment
default and presence of operator directives separately from the saved choice.
Effective and environment defaults additionally accept `off`; saved choices remain
error/warn/info/debug/trace. Bare environment defaults use tracing's parser
(case-insensitive names, 0 through 5, and off), never operator directives.
