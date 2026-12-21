use std::io::{self, Read};
use std::sync::atomic::AtomicBool;

pub trait ReadThrottle: Sync {
    fn charge_read(&self, bytes: u64, cancelled: &dyn Fn() -> bool);
}

#[derive(Clone, Copy, Default)]
pub struct Cancel<'a> {
    pub pause: Option<&'a AtomicBool>,
    pub removal: Option<&'a AtomicBool>,

    pub read_throttle: Option<&'a dyn ReadThrottle>,
}

impl Cancel<'_> {
    #[must_use]
    pub fn fired(&self) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        self.pause.is_some_and(|c| c.load(Relaxed)) || self.removal.is_some_and(|c| c.load(Relaxed))
    }
}

pub struct ReadPacer<'a> {
    throttle: Option<&'a dyn ReadThrottle>,
    size_bytes: u64,
    duration_ms: u64,
    charged: u64,
}

impl<'a> ReadPacer<'a> {
    #[must_use]
    pub fn new(throttle: Option<&'a dyn ReadThrottle>, size_bytes: u64, duration_ms: u64) -> Self {
        Self {
            throttle,
            size_bytes,
            duration_ms,
            charged: 0,
        }
    }

    pub fn advance(&mut self, position_ms: u64, cancelled: &dyn Fn() -> bool) {
        if self.duration_ms == 0 {
            return;
        }
        let position = u128::from(position_ms.min(self.duration_ms));
        let target = u128::from(self.size_bytes) * position / u128::from(self.duration_ms);
        self.charge_to(u64::try_from(target).unwrap_or(self.size_bytes), cancelled);
    }

    pub fn finish(&mut self, cancelled: &dyn Fn() -> bool) {
        self.charge_to(self.size_bytes, cancelled);
    }

    fn charge_to(&mut self, target: u64, cancelled: &dyn Fn() -> bool) {
        let Some(throttle) = self.throttle else {
            return;
        };
        if target > self.charged {
            let bytes = target - self.charged;
            self.charged = target;
            throttle.charge_read(bytes, cancelled);
        }
    }

    #[must_use]
    pub fn charged(&self) -> u64 {
        self.charged
    }
}

pub const CANCEL_READ_MARKER: io::ErrorKind = io::ErrorKind::Other;

pub struct CancelRead<'a, R> {
    inner: R,
    cancel: Cancel<'a>,
}

impl<'a, R> CancelRead<'a, R> {
    pub fn new(inner: R, cancel: Cancel<'a>) -> Self {
        Self { inner, cancel }
    }
}

impl<R: Read> Read for CancelRead<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.fired() {
            return Err(io::Error::new(
                CANCEL_READ_MARKER,
                "in-process parse cancelled",
            ));
        }
        let n = self.inner.read(buf)?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn fired() -> Cancel<'static> {
        static FLAG: AtomicBool = AtomicBool::new(true);
        FLAG.store(true, Ordering::Relaxed);
        Cancel {
            pause: Some(&FLAG),
            removal: None,
            read_throttle: None,
        }
    }

    #[test]
    fn pre_fired_cancel_reads_zero_bytes() {
        let mut src = std::io::repeat(0u8).take(1024 * 1024);
        let mut reader = CancelRead::new(&mut src, fired());
        let mut buf = [0u8; 4096];
        let err = reader
            .read(&mut buf)
            .expect_err("pre-fired cancel must error");
        assert_eq!(err.kind(), CANCEL_READ_MARKER);
    }

    #[test]
    fn never_fired_cancel_delegates_every_byte() {
        let data = vec![7u8; 4096];
        let mut src = std::io::Cursor::new(data.clone());
        let mut reader = CancelRead::new(&mut src, Cancel::default());
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
    }

    #[derive(Default)]
    struct Recorder(std::sync::Mutex<Vec<u64>>);

    impl ReadThrottle for Recorder {
        fn charge_read(&self, bytes: u64, _cancelled: &dyn Fn() -> bool) {
            self.0.lock().unwrap().push(bytes);
        }
    }

    #[test]
    fn pacer_charges_the_file_once_in_proportion_to_the_read_position() {
        let recorder = Recorder::default();
        let mut pacer = ReadPacer::new(Some(&recorder), 1_000, 10_000);
        pacer.advance(1_000, &|| false);
        pacer.advance(5_000, &|| false);
        pacer.advance(3_000, &|| false);
        pacer.advance(20_000, &|| false);
        pacer.finish(&|| false);
        assert_eq!(*recorder.0.lock().unwrap(), vec![100, 400, 500]);
        assert_eq!(pacer.charged(), 1_000);

        let recorder = Recorder::default();
        let mut pacer = ReadPacer::new(Some(&recorder), 1_000, 0);
        pacer.advance(5_000, &|| false);
        pacer.finish(&|| false);
        assert_eq!(*recorder.0.lock().unwrap(), vec![1_000]);
        let mut pacer = ReadPacer::new(None, 1_000, 10_000);
        pacer.advance(5_000, &|| false);
        pacer.finish(&|| false);
        assert_eq!(pacer.charged(), 0);
    }

    #[test]
    fn mid_stream_fire_short_circuits_remaining_reads() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        FLAG.store(false, Ordering::Relaxed);
        let cancel = Cancel {
            pause: Some(&FLAG),
            removal: None,
            read_throttle: None,
        };
        let data = vec![9u8; 4096];
        let mut src = std::io::Cursor::new(data);
        let mut reader = CancelRead::new(&mut src, cancel);

        let mut buf = [0u8; 100];
        let n = reader.read(&mut buf).unwrap();
        assert_eq!(n, 100, "first read must succeed before cancel fires");

        FLAG.store(true, Ordering::Relaxed);
        let err = reader
            .read(&mut buf)
            .expect_err("read after cancel fires must error, not return more bytes");
        assert_eq!(err.kind(), CANCEL_READ_MARKER);
    }
}
