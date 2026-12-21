use std::collections::BTreeSet;

#[must_use]
pub fn default_video_extensions() -> BTreeSet<String> {
    [
        "mp4", "mkv", "m4v", "mov", "avi", "webm", "ts", "m2ts", "mts", "flv", "wmv", "mpg",
        "mpeg", "ogv", "3gp",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub extensions: BTreeSet<String>,
    pub exclude_dirs: BTreeSet<String>,
}

#[must_use]
pub fn default_excluded_dirs() -> BTreeSet<String> {
    [
        "$recycle.bin",
        ".recycle.bin",
        "system volume information",
        "$winreagent",
        "$windows.~bt",
        "$windows.~ws",
        "recovery",
        "config.msi",
        "node_modules",
        "@eadir",
        ".trash-1000",
        ".stversions",
        ".git",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            extensions: default_video_extensions(),
            exclude_dirs: default_excluded_dirs(),
        }
    }
}

impl ScanOptions {
    #[must_use]
    pub fn with_extensions<I, S>(mut self, exts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.extensions = exts
            .into_iter()
            .map(|e| e.as_ref().trim_start_matches('.').to_ascii_lowercase())
            .collect();
        self
    }

    #[must_use]
    pub fn accepts_extension(&self, ext: &str) -> bool {
        self.extensions
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    }

    #[must_use]
    pub fn is_excluded_dir_name(&self, name: &str) -> bool {
        self.exclude_dirs
            .iter()
            .any(|excluded| name.eq_ignore_ascii_case(excluded))
            || name
                .get(.."found.".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("found."))
            || name
                .get(..".dupesift-delete-".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(".dupesift-delete-"))
    }

    #[must_use]
    pub fn with_excludes<I, S>(mut self, rules: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for rule in rules {
            let r = rule.as_ref().trim().to_ascii_lowercase();
            if !r.is_empty() {
                self.exclude_dirs.insert(r);
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_includes_primary_native_codecs() {
        let opts = ScanOptions::default();
        assert!(opts.accepts_extension("mp4"));
        assert!(opts.accepts_extension("mkv"));
    }

    #[test]
    fn with_extensions_strips_leading_dot_and_matches_without_call_site_allocation() {
        let opts = ScanOptions::default().with_extensions([".MP4", "WEIRD"]);
        assert!(opts.accepts_extension("mp4"));
        assert!(opts.accepts_extension("MP4"));
        assert!(opts.accepts_extension("weird"));
        assert!(!opts.accepts_extension("mkv"));
    }

    #[test]
    fn excluded_directory_matching_is_ascii_case_insensitive() {
        let opts = ScanOptions::default();
        assert!(opts.is_excluded_dir_name("NODE_MODULES"));
        assert!(opts.is_excluded_dir_name("Found.001"));
        assert!(opts.is_excluded_dir_name("@eaDir"));
        assert!(opts.is_excluded_dir_name(".Trash-1000"));
        assert!(opts.is_excluded_dir_name(".dupesift-delete-123"));
        assert!(opts.is_excluded_dir_name(".DUPESIFT-DELETE-ABC"));
        assert!(!opts.is_excluded_dir_name("videos"));
    }
}
