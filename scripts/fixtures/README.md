# Parser fixture generators

Run these PowerShell scripts from any working directory. Output paths resolve
from the script location to `crates/dupesift-parser/tests/fixtures/`.

| Script | Fixture directory | Current consumers |
| --- | --- | --- |
| `gen-allintra-mp4-e2e.ps1` | `allintra-mp4-e2e/` | MP4 header/probe tests |
| `gen-h264-native-e2e.ps1` | `h264-native-e2e/` | MP4 header/probe, hardware parity and daemon tests |
| `gen-hevc-native-e2e.ps1` | `hevc-native-e2e/` | Hardware parity tests |
| `gen-hevc-mp4-e2e.ps1` | `hevc-native-mp4-e2e/` | MP4 header/probe tests |

The `native` filenames are retained because current tests reference these
fixtures; they do not imply that a native codec decoder remains in the product.
Generation requires an FFmpeg build with `libx264` and/or `libx265`, supplied
through each script's `-Ffmpeg` argument. The all-intra script also accepts
`-Ffprobe`. Regeneration overwrites tracked fixture files; it is not part of
routine test execution.
