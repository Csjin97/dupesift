# Empty-directory hold: user confirmation (IPC 51)

Status: **implemented** (`8de372d`, `1311554`; the current IPC version is in `crates/dupesift-ipc/src/protocol.rs`).
This file is the design record that the code comments in `protocol.rs` and `repo/missing_holds.rs` point to; the
current behaviour is summarised in [ARCHITECTURE.md](../../ARCHITECTURE.md) "데이터 위치·식별·분석 요구". Differences
from the proposal below: a stale request returns `ActionResult { accepted: false, code: "MISSING_HOLD_STALE" }`
(`bridge.rs`), not an `IpcError` code `missing_hold.stale`.

## Problem

`reconcile.rs::MissingProbe` refuses to mark files as removed when their parent directory is listed as empty
(`deferred_empty`). An empty listing cannot be told apart from a half-mounted share, so this guard is correct. But the
hold is invisible: it only writes a redacted log line, the files stay active forever, and their groups keep showing
files that may really be gone. The user has no way to say "yes, that folder really is empty now".

Probe sites (all three must record holds; found with `rg MissingProbe`):

| Site | Caller | Path |
| --- | --- | --- |
| `bridge.rs::reconcile_deleted_under_root` | `scan_exec.rs::run_worker`, `bridge/run_control.rs::enqueue_rescan_mode` | full scan / rescan |
| `watcher.rs::reconcile_watched_roots` | `watcher.rs::run_event_loop` | periodic watcher reconcile |
| `watcher.rs::observed_event_changes` (`MissingProbe::new`) | watcher event batch | file-system events: directory-event branch (`is_missing`) only |

An explicit `Remove` event for an active file (`is_removed_file`) is direct evidence from the OS and keeps today's
behavior: it is removed even when the parent lists empty, and no hold is recorded.

## Design

### DB (baseline `v001.sql`, released and immutable)

```sql
CREATE TABLE missing_holds (
    dir_key        TEXT    PRIMARY KEY,        -- NormalizedPath::compare_key of the empty directory
    dir_path       TEXT    NOT NULL,           -- display path (same exposure as files.path today)
    root_key       TEXT    NOT NULL,           -- scan root compare key
    file_count     INTEGER NOT NULL,           -- active files under dir_key at last observation
    files_digest   BLOB    NOT NULL,           -- BLAKE3 over sorted (file id, size_bytes, mtime_ns)
    revision       INTEGER NOT NULL,           -- +1 whenever files_digest changes
    first_seen_at  INTEGER NOT NULL,           -- first empty observation
    last_seen_at   INTEGER NOT NULL,           -- latest empty observation
    last_online_at INTEGER,                    -- latest observation of the directory as non-empty, if known
    dismissed_rev  INTEGER                     -- "keep" was chosen for this revision
) STRICT;
```

- Written only by the daemon's existing write path in the same transaction that applies the reconcile result; no new
  writer. The probe returns `Vec<EmptyObservation { dir, root }>` instead of the `deferred_empty` bool; callers turn it
  into upserts.
- Auto-clear: a later probe that lists the directory as non-empty, or finds no active files under it, deletes the row.
  `last_online_at` comes from the directory's last non-empty listing (kept in the row only while it exists; when the
  row is first created it is the max `last_seen_at` of the held files).
- Library reset clears the table with the other derived state. Review decisions, delete history, settings and folders
  are untouched.

### IPC 51 (Rust `PROTOCOL_VERSION` and `app/src/daemon.ts` together)

- `Request::ListMissingHolds` → `Response::MissingHolds(Vec<MissingHold>)`; hides rows where
  `dismissed_rev == revision`.
  `MissingHold { dir_key, dir_path, file_count, revision, first_seen_at, last_seen_at, last_online_at }`.
- `Request::ResolveMissingHold { dir_key, revision, action: MissingHoldAction }`,
  `MissingHoldAction = ConfirmRemoved | Keep`.
  - Server re-runs the probe for that directory and recomputes `files_digest` inside the write transaction. If the row is
    gone, the revision differs, or the directory is no longer empty → `IpcError` code `missing_hold.stale` and nothing
    changes (protects against an old screen).
  - `ConfirmRemoved`: enqueue `ChangeKind::Remove` for exactly the held files through the existing removal path (same
    as a normal reconcile removal: `deleted_at`, group regroup). Files on disk are not touched. Delete the row.
  - `Keep`: set `dismissed_rev = revision`. The files stay active; the hold reappears only if the file set changes.
- `ProgressSnapshot` gains `missing_holds: u32` (visible, not dismissed) so the dashboard needs no extra polling.
- HTTP command names `list_missing_holds` (in `SAFE_READ_COMMANDS`) and `resolve_missing_hold` (not retried).

### UI

- Dashboard notice, same pattern as the redownload notice: "확인이 필요한 빈 폴더 N개" when
  `progress.missing_holds > 0`.
- A dialog lists each hold: folder path, files in the library, first empty observation, last time seen with files.
  Buttons per row: "삭제된 것으로 처리" (outline, not red: only library records change, and the files come back on the
  next scan if the folder fills again) and "그대로 두기".
- A stale reply shows "폴더 상태가 바뀌었습니다. 목록을 새로 불러왔습니다." and reloads the list.
- DESIGN.md rules; 1280×800 and 390×844.

## Tests

- DB: table in baseline; library reset clears it.
- Probe: empty dir → observation; non-empty → none; unreadable/unavailable → none (unchanged guard).
- Each of the three sites upserts a hold and auto-clears it when the folder refills.
- Resolve: confirm removes exactly the held files and regroups; keep hides until revision changes; stale revision,
  missing row and refilled folder all return `missing_hold.stale` with no change.
- IPC: protocol version both sides, frontend validator for `MissingHold`, `SAFE_READ_COMMANDS`.
- UI: notice appears from the progress count; dialog actions call the RPC; stale error reloads. e2e mock adds the two
  commands.

## Out of scope

Root-level `Unavailable` observations (whole mount gone) stay log-only: there is nothing for the user to confirm and
auto-removal there is never safe.

## Roles

Codex: DB, probe, three sites, IPC, server handlers and their tests. Antigravity: UI and e2e mock, after the IPC lands
on local `main`. Claude: this design, review, merge decision. Codex cross-reviews the UI's stale-reply handling.
