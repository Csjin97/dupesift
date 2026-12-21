#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq)]
struct PressureSample {
    avg10: f64,
    avg60: f64,
    avg300: f64,
    total: u64,
}

#[cfg(any(target_os = "linux", test))]
fn parse_pressure(input: &str) -> Option<PressureSample> {
    let mut avg10 = None;
    let mut avg60 = None;
    let mut avg300 = None;
    let mut total = None;
    for line in input.lines() {
        let line = line.trim();
        if !line.starts_with("some ") && !line.starts_with("full ") {
            continue;
        }
        for field in line.split_whitespace().skip(1) {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            match key {
                "avg10" => avg10 = value.parse().ok(),
                "avg60" => avg60 = value.parse().ok(),
                "avg300" => avg300 = value.parse().ok(),
                "total" => total = value.parse().ok(),
                _ => {}
            }
        }
        if avg10.is_some() && avg60.is_some() && avg300.is_some() && total.is_some() {
            return Some(PressureSample {
                avg10: avg10?,
                avg60: avg60?,
                avg300: avg300?,
                total: total?,
            });
        }
    }
    None
}

#[derive(Default)]
pub(crate) struct Logger {
    #[cfg(target_os = "linux")]
    last_sample: Option<std::time::Instant>,
}

impl Logger {
    pub(crate) fn log_due(&mut self) {
        #[cfg(not(target_os = "linux"))]
        let _ = self;

        #[cfg(target_os = "linux")]
        {
            use std::path::Path;
            use std::time::Duration;

            const SAMPLE_INTERVAL: Duration = Duration::from_secs(10);
            if self
                .last_sample
                .is_some_and(|last| last.elapsed() < SAMPLE_INTERVAL)
            {
                return;
            }
            self.last_sample = Some(std::time::Instant::now());
            let root = Path::new("/proc/pressure");
            for resource in ["cpu", "io", "memory"] {
                let Some(sample) = read_sample(root, resource) else {
                    continue;
                };
                tracing::debug!(
                    resource,
                    avg10 = sample.avg10,
                    avg60 = sample.avg60,
                    avg300 = sample.avg300,
                    total = sample.total,
                    "linux pressure sample"
                );
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn read_sample(root: &std::path::Path, resource: &str) -> Option<PressureSample> {
    std::fs::read_to_string(root.join(resource))
        .ok()
        .and_then(|text| parse_pressure(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_linux_pressure_line() {
        let sample = parse_pressure(
            "some avg10=1.25 avg60=2.50 avg300=3.75 total=42\n\
             full avg10=0.25 avg60=0.50 avg300=0.75 total=7\n",
        )
        .unwrap();
        assert_eq!(
            sample,
            PressureSample {
                avg10: 1.25,
                avg60: 2.5,
                avg300: 3.75,
                total: 42
            }
        );
    }

    #[test]
    fn incomplete_pressure_is_ignored() {
        assert!(parse_pressure("some avg10=1.00 total=8\n").is_none());
        assert!(parse_pressure("not pressure\n").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_synthetic_pressure_files_on_linux() {
        let dir = tempfile::tempdir().unwrap();
        let text = "some avg10=0.10 avg60=0.20 avg300=0.30 total=4\n";
        std::fs::write(dir.path().join("cpu"), text).unwrap();
        assert_eq!(read_sample(dir.path(), "cpu").unwrap().total, 4);
        assert!(read_sample(dir.path(), "io").is_none());
    }
}
