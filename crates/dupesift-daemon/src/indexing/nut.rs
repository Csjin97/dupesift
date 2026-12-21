//! Minimal streaming NUT container demuxer for single-process multi-stream FFmpeg pipes.
//!
//! FFmpeg's `nut` muxer (`-f nut pipe:1`) carries multiple uncompressed `rawvideo` streams
//! (stream 0: native-size `gray` for pHash, stream 1: `256x256 rgb24` for the learned model)
//! over a single stdout pipe with negligible overhead (~0.005%) and exact byte preservation,
//! avoiding pipe deadlocks and platform-specific IPC without `unsafe` code.

use std::io::{self, Read};

use dupesift_core::{Error, Result};

const FILE_ID_STRING: &[u8] = b"nut/multimedia container\0";
const STARTCODE_PREFIX: u8 = b'N';
const MAIN_STARTCODE: u64 = 0x4E4D_7A56_1F5F_04AD;
const STREAM_STARTCODE: u64 = 0x4E53_1140_5BF2_F9DB;
const SYNCPOINT_STARTCODE: u64 = 0x4E4B_E4AD_EECA_4569;

const FLAG_EOR: u64 = 1 << 1;
const FLAG_CODED_PTS: u64 = 1 << 3;
const FLAG_STREAM_ID: u64 = 1 << 4;
const FLAG_SIZE_MSB: u64 = 1 << 5;
const FLAG_CHECKSUM: u64 = 1 << 6;
const FLAG_RESERVED: u64 = 1 << 7;
const FLAG_SM_DATA: u64 = 1 << 8;
const FLAG_HEADER_IDX: u64 = 1 << 10;
const FLAG_MATCH_TIME: u64 = 1 << 11;
const FLAG_CODED: u64 = 1 << 12;
const FLAG_INVALID: u64 = 1 << 13;

/// Maximum NUT frame payload accepted in one packet (64 MiB safety cap against corrupt streams).
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Maximum NUT main/stream/syncpoint header size accepted (4 MiB safety cap).
const MAX_MAIN_HEADER_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default)]
struct FrameCode {
    flags: u64,
    stream_id: u64,
    pts_delta: i64,
    size_mul: u64,
    size_lsb: u64,
    reserved_count: u64,
    header_idx: usize,
}

#[derive(Debug, Clone, Copy)]
struct StreamState {
    tb_num: u64,
    tb_den: u64,
    msb_pts_shift: u32,
    last_pts: i64,
}

/// Decoded frame metadata returned by [`NutDemuxer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NutFrameHeader {
    pub(super) stream_id: u32,
    pub(super) pts_ms: u64,
}

/// Streaming reader that demuxes raw frames from a NUT byte stream.
pub(super) struct NutDemuxer<R> {
    reader: R,
    initialized: bool,
    frame_codes: [FrameCode; 256],
    elision_headers: Vec<Vec<u8>>,
    time_bases: Vec<(u64, u64)>,
    streams: Vec<Option<StreamState>>,
}

impl<R: Read> NutDemuxer<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            initialized: false,
            frame_codes: [FrameCode {
                flags: FLAG_INVALID,
                ..FrameCode::default()
            }; 256],
            elision_headers: vec![Vec::new()],
            time_bases: Vec::new(),
            streams: Vec::new(),
        }
    }

    pub(crate) fn into_reader(self) -> R {
        self.reader
    }

    /// Reads the next video/data frame packet into `buf` (cleared and resized to the frame payload).
    /// Returns `Ok(Some(header))` on a frame, or `Ok(None)` on clean EOF.
    #[cfg(test)]
    pub(crate) fn next_frame(&mut self, buf: &mut Vec<u8>) -> Result<Option<NutFrameHeader>> {
        self.next_frame_target(FrameTarget::Single(buf))
    }

    /// Reads the next frame packet directly into the buffer belonging to its stream (`stream0`,
    /// `stream1`, or `other`) so streams with very different frame sizes (e.g. 4K gray vs 256 px
    /// RGB) never share or inflate each other's heap allocations.
    pub(crate) fn next_frame_routed(
        &mut self,
        stream0: &mut Vec<u8>,
        stream1: &mut Vec<u8>,
        other: &mut Vec<u8>,
    ) -> Result<Option<NutFrameHeader>> {
        self.next_frame_target(FrameTarget::Routed {
            stream0,
            stream1,
            other,
        })
    }

    fn next_frame_target(&mut self, mut target: FrameTarget<'_>) -> Result<Option<NutFrameHeader>> {
        if !self.initialized {
            if !self.read_file_id()? {
                return Ok(None);
            }
            self.initialized = true;
        }
        loop {
            let Some(first) = read_u8_opt(&mut self.reader)? else {
                return Ok(None);
            };
            if first == STARTCODE_PREFIX {
                self.read_startcode_packet(first)?;
                continue;
            }
            if let Some(header) = self.read_frame_packet(first, &mut target)? {
                return Ok(Some(header));
            }
        }
    }

    fn read_file_id(&mut self) -> Result<bool> {
        let mut magic = [0u8; FILE_ID_STRING.len()];
        let mut read = 0usize;
        while read < magic.len() {
            match self.reader.read(&mut magic[read..]) {
                Ok(0) if read == 0 => return Ok(false),
                Ok(0) => {
                    return Err(Error::Decode(
                        "nut demux: truncated file header before magic".into(),
                    ));
                }
                Ok(n) => read += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::Io(e)),
            }
        }
        if magic != FILE_ID_STRING {
            return Err(Error::Decode("nut demux: invalid file magic".into()));
        }
        Ok(true)
    }

    fn read_startcode_packet(&mut self, first: u8) -> Result<()> {
        let mut sc_bytes = [0u8; 8];
        sc_bytes[0] = first;
        read_exact_io(&mut self.reader, &mut sc_bytes[1..])?;
        let startcode = u64::from_be_bytes(sc_bytes);
        let forward_ptr = read_v(&mut self.reader)?;
        if forward_ptr > 4096 {
            let mut header_checksum = [0u8; 4];
            read_exact_io(&mut self.reader, &mut header_checksum)?;
        }
        let packet_len = usize::try_from(forward_ptr)
            .map_err(|_| Error::Decode("nut demux: packet forward_ptr overflow".into()))?;
        if packet_len < 4 {
            return Err(Error::Decode(format!(
                "nut demux: packet too short ({packet_len} bytes)"
            )));
        }
        if matches!(
            startcode,
            MAIN_STARTCODE | STREAM_STARTCODE | SYNCPOINT_STARTCODE
        ) {
            if packet_len > MAX_MAIN_HEADER_BYTES {
                return Err(Error::Decode(format!(
                    "nut demux: header packet too large ({packet_len} bytes)"
                )));
            }
            let mut body = vec![0u8; packet_len];
            read_exact_io(&mut self.reader, &mut body)?;
            // Last 4 bytes are the packet checksum.
            let payload = &body[..packet_len - 4];
            match startcode {
                MAIN_STARTCODE => self.parse_main_header(payload)?,
                STREAM_STARTCODE => self.parse_stream_header(payload)?,
                SYNCPOINT_STARTCODE => self.parse_syncpoint(payload)?,
                _ => {}
            }
        } else {
            skip_exact(&mut self.reader, packet_len)?;
        }
        Ok(())
    }

    fn parse_stream_header(&mut self, body: &[u8]) -> Result<()> {
        let mut cursor = body;
        let stream_id = usize::try_from(read_v(&mut cursor)?)
            .map_err(|_| Error::Decode("nut demux: stream_id overflow".into()))?;
        let _stream_class = read_v(&mut cursor)?;
        let _fourcc = read_vb(&mut cursor)?;
        let tb_idx = usize::try_from(read_v(&mut cursor)?)
            .map_err(|_| Error::Decode("nut demux: time_base_id overflow".into()))?;
        let msb_pts_shift = u32::try_from(read_v(&mut cursor)?)
            .map_err(|_| Error::Decode("nut demux: msb_pts_shift overflow".into()))?;
        let (tb_num, tb_den) =
            self.time_bases.get(tb_idx).copied().ok_or_else(|| {
                Error::Decode(format!("nut demux: invalid time_base_id {tb_idx}"))
            })?;
        if stream_id >= 64 {
            return Ok(());
        }
        if self.streams.len() <= stream_id {
            self.streams.resize(stream_id + 1, None);
        }
        // Preserve existing last_pts if FFmpeg repeats stream headers mid-stream.
        let prev_pts = self.streams[stream_id].map_or(0, |s| s.last_pts);
        self.streams[stream_id] = Some(StreamState {
            tb_num,
            tb_den,
            msb_pts_shift,
            last_pts: prev_pts,
        });
        Ok(())
    }

    fn parse_syncpoint(&mut self, body: &[u8]) -> Result<()> {
        if self.time_bases.is_empty() {
            return Ok(());
        }
        let mut cursor = body;
        let global_key_pts = read_v(&mut cursor)?;
        let tb_count = self.time_bases.len() as u64;
        let tb_idx = usize::try_from(global_key_pts % tb_count)
            .map_err(|_| Error::Decode("nut demux: syncpoint time_base_id overflow".into()))?;
        let raw_pts = i64::try_from(global_key_pts / tb_count)
            .map_err(|_| Error::Decode("nut demux: syncpoint pts overflow".into()))?;
        let Some(&(src_num, src_den)) = self.time_bases.get(tb_idx) else {
            return Ok(());
        };
        for st in self.streams.iter_mut().flatten() {
            st.last_pts = rescale_ts(raw_pts, src_num, src_den, st.tb_num, st.tb_den);
        }
        Ok(())
    }

    fn parse_main_header(&mut self, body: &[u8]) -> Result<()> {
        let mut cursor = body;
        let version = read_v(&mut cursor)?;
        if !(3..=4).contains(&version) {
            return Err(Error::Decode(format!(
                "nut demux: unsupported NUT version {version}"
            )));
        }
        if version > 3 {
            let _minor = read_v(&mut cursor)?;
        }
        let _stream_count = read_v(&mut cursor)?;
        let _max_distance = read_v(&mut cursor)?;
        let time_base_count = usize::try_from(read_v(&mut cursor)?)
            .map_err(|_| Error::Decode("nut demux: time_base_count overflow".into()))?;
        let mut time_bases = Vec::with_capacity(time_base_count.min(64));
        for _ in 0..time_base_count {
            let num = read_v(&mut cursor)?;
            let den = read_v(&mut cursor)?;
            time_bases.push((num, den));
        }
        self.time_bases = time_bases;
        self.frame_codes = parse_frame_code_table(&mut cursor)?;

        let mut elision = vec![Vec::new()];
        if !cursor.is_empty() {
            let header_count = read_v(&mut cursor)?;
            let header_count = usize::try_from(header_count)
                .map_err(|_| Error::Decode("nut demux: header_count overflow".into()))?;
            for _ in 1..header_count {
                elision.push(read_vb(&mut cursor)?);
            }
        }
        self.elision_headers = elision;
        Ok(())
    }

    fn read_frame_packet(
        &mut self,
        frame_code: u8,
        target: &mut FrameTarget<'_>,
    ) -> Result<Option<NutFrameHeader>> {
        let fc = self.frame_codes[usize::from(frame_code)];
        let mut flags = fc.flags;
        if flags & FLAG_CODED != 0 {
            flags ^= read_v(&mut self.reader)?;
        }
        if flags & FLAG_INVALID != 0 {
            return Err(Error::Decode(format!(
                "nut demux: invalid frame_code {frame_code:#x}"
            )));
        }
        let stream_id = if flags & FLAG_STREAM_ID != 0 {
            read_v(&mut self.reader)?
        } else {
            fc.stream_id
        };
        let coded_pts = if flags & FLAG_CODED_PTS != 0 {
            Some(read_v(&mut self.reader)?)
        } else {
            None
        };
        let size = if flags & FLAG_SIZE_MSB != 0 {
            let msb = read_v(&mut self.reader)?;
            msb.checked_mul(fc.size_mul)
                .and_then(|v| v.checked_add(fc.size_lsb))
                .ok_or_else(|| Error::Decode("nut demux: frame size overflow".into()))?
        } else {
            fc.size_lsb
        };
        if flags & FLAG_MATCH_TIME != 0 {
            let _match_time = read_v(&mut self.reader)?;
        }
        let header_idx = if flags & FLAG_HEADER_IDX != 0 {
            usize::try_from(read_v(&mut self.reader)?)
                .map_err(|_| Error::Decode("nut demux: frame header_idx overflow".into()))?
        } else {
            fc.header_idx
        };
        let reserved_count = if flags & FLAG_RESERVED != 0 {
            read_v(&mut self.reader)?
        } else {
            fc.reserved_count
        };
        for _ in 0..reserved_count {
            let _ = read_v(&mut self.reader)?;
        }
        if flags & FLAG_CHECKSUM != 0 {
            let mut checksum = [0u8; 4];
            read_exact_io(&mut self.reader, &mut checksum)?;
        }

        // Per NUT spec / FFmpeg nutdec: frames larger than 4096 bytes never use header elision,
        // and the coded size includes the elided header bytes.
        let header_idx = if size > 4096 { 0 } else { header_idx };

        let mut payload_len = usize::try_from(size)
            .map_err(|_| Error::Decode("nut demux: frame payload size overflow".into()))?;
        if flags & FLAG_SM_DATA != 0 {
            let mut counted = CountingReader::new(&mut self.reader);
            skip_sm_data(&mut counted)?;
            skip_sm_data(&mut counted)?;
            payload_len = payload_len.checked_sub(counted.bytes_read).ok_or_else(|| {
                Error::Decode("nut demux: sm_data exceeded declared frame size".into())
            })?;
        }

        if flags & FLAG_EOR != 0 {
            if payload_len > 0 {
                skip_exact(&mut self.reader, payload_len)?;
            }
            return Ok(None);
        }

        let prefix = self
            .elision_headers
            .get(header_idx)
            .ok_or_else(|| Error::Decode(format!("nut demux: invalid header_idx {header_idx}")))?;
        let wire_len = payload_len.checked_sub(prefix.len()).ok_or_else(|| {
            Error::Decode("nut demux: elided header longer than coded frame size".into())
        })?;
        let total = payload_len;
        if total > MAX_FRAME_BYTES {
            return Err(Error::Decode(format!(
                "nut demux: frame size {total} exceeds limit {MAX_FRAME_BYTES}"
            )));
        }
        let stream_id = u32::try_from(stream_id)
            .map_err(|_| Error::Decode("nut demux: stream_id overflow".into()))?;
        let pts_ms = if let Some(Some(st)) = self.streams.get_mut(stream_id as usize) {
            let pts = decode_nut_pts(coded_pts, st.last_pts, fc.pts_delta, st.msb_pts_shift);
            st.last_pts = pts;
            pts_to_ms(pts, st.tb_num, st.tb_den)
        } else {
            0
        };
        let buf = target.buf_for(stream_id);
        buf.clear();
        if buf.capacity() < total {
            buf.reserve_exact(total);
        }
        buf.extend_from_slice(prefix);
        let start = buf.len();
        buf.resize(total, 0);
        if wire_len > 0 {
            read_exact_io(&mut self.reader, &mut buf[start..])?;
        }
        Ok(Some(NutFrameHeader { stream_id, pts_ms }))
    }
}

fn decode_nut_pts(
    coded_pts: Option<u64>,
    last_pts: i64,
    pts_delta: i64,
    msb_pts_shift: u32,
) -> i64 {
    let Some(coded) = coded_pts else {
        return last_pts.wrapping_add(pts_delta);
    };
    let threshold = 1u64.checked_shl(msb_pts_shift).unwrap_or(0);
    if threshold > 0 && coded < threshold {
        #[allow(clippy::cast_possible_wrap)]
        let mask = (threshold - 1) as i64;
        let delta = last_pts.wrapping_sub(mask / 2);
        #[allow(clippy::cast_possible_wrap)]
        let lsb = coded as i64;
        (lsb.wrapping_sub(delta) & mask).wrapping_add(delta)
    } else {
        #[allow(clippy::cast_possible_wrap)]
        let full = coded.wrapping_sub(threshold) as i64;
        full
    }
}

fn rescale_ts(pts: i64, src_num: u64, src_den: u64, dst_num: u64, dst_den: u64) -> i64 {
    let denom = i128::from(src_den).saturating_mul(i128::from(dst_num));
    if denom == 0 {
        return 0;
    }
    let numer = i128::from(pts)
        .saturating_mul(i128::from(src_num))
        .saturating_mul(i128::from(dst_den));
    i64::try_from(numer.div_euclid(denom)).unwrap_or(0)
}

fn pts_to_ms(pts: i64, tb_num: u64, tb_den: u64) -> u64 {
    if pts <= 0 || tb_den == 0 {
        return 0;
    }
    let num = u128::from(pts.unsigned_abs()) * u128::from(tb_num) * 1000;
    let den = u128::from(tb_den);
    u64::try_from((num + den / 2) / den).unwrap_or(u64::MAX)
}

enum FrameTarget<'a> {
    #[cfg(test)]
    Single(&'a mut Vec<u8>),
    Routed {
        stream0: &'a mut Vec<u8>,
        stream1: &'a mut Vec<u8>,
        other: &'a mut Vec<u8>,
    },
}

impl FrameTarget<'_> {
    fn buf_for(&mut self, stream_id: u32) -> &mut Vec<u8> {
        match self {
            #[cfg(test)]
            Self::Single(buf) => buf,
            Self::Routed {
                stream0,
                stream1,
                other,
            } => match stream_id {
                0 => stream0,
                1 => stream1,
                _ => other,
            },
        }
    }
}

struct CountingReader<'a, R> {
    inner: &'a mut R,
    bytes_read: usize,
}

impl<'a, R> CountingReader<'a, R> {
    fn new(inner: &'a mut R) -> Self {
        Self {
            inner,
            bytes_read: 0,
        }
    }
}

impl<R: Read> Read for CountingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes_read = self.bytes_read.saturating_add(n);
        Ok(n)
    }
}

/// Parses the 256-entry NUT `frame_code` table from a main header body cursor.
fn parse_frame_code_table(cursor: &mut &[u8]) -> Result<[FrameCode; 256]> {
    let mut table = [FrameCode {
        flags: FLAG_INVALID,
        ..FrameCode::default()
    }; 256];
    let mut tmp_pts = 0i64;
    let mut tmp_mul = 1u64;
    let mut tmp_stream = 0u64;
    let mut tmp_head_idx = 0usize;
    let mut idx = 0usize;
    while idx < 256 {
        let tmp_flags = read_v(cursor)?;
        let tmp_fields = read_v(cursor)?;
        if tmp_fields > 0 {
            tmp_pts = read_s(cursor)?;
        }
        if tmp_fields > 1 {
            tmp_mul = read_v(cursor)?;
        }
        if tmp_fields > 2 {
            tmp_stream = read_v(cursor)?;
        }
        let tmp_size = if tmp_fields > 3 { read_v(cursor)? } else { 0 };
        let tmp_res = if tmp_fields > 4 { read_v(cursor)? } else { 0 };
        let count = if tmp_fields > 5 {
            read_v(cursor)?
        } else {
            tmp_mul.saturating_sub(tmp_size)
        };
        if tmp_fields > 6 {
            let _tmp_match = read_s(cursor)?;
        }
        if tmp_fields > 7 {
            tmp_head_idx = usize::try_from(read_v(cursor)?)
                .map_err(|_| Error::Decode("nut demux: header_idx overflow".into()))?;
        }
        for _ in 8..tmp_fields {
            let _ = read_v(cursor)?;
        }
        let count = usize::try_from(count)
            .map_err(|_| Error::Decode("nut demux: frame_code count overflow".into()))?;
        let mut j = 0usize;
        while j < count && idx < 256 {
            if idx == usize::from(STARTCODE_PREFIX) {
                table[idx] = FrameCode {
                    flags: FLAG_INVALID,
                    ..FrameCode::default()
                };
                idx += 1;
                continue;
            }
            table[idx] = FrameCode {
                flags: tmp_flags,
                stream_id: tmp_stream,
                pts_delta: tmp_pts,
                size_mul: tmp_mul,
                size_lsb: tmp_size.saturating_add(j as u64),
                reserved_count: tmp_res,
                header_idx: tmp_head_idx,
            };
            idx += 1;
            j += 1;
        }
    }
    Ok(table)
}

/// Skips one NUT `side_data` or `meta_data` block (NUT v4 `sm_data` format).
fn skip_sm_data<R: Read>(r: &mut R) -> Result<()> {
    let count = read_v(r)?;
    for _ in 0..count {
        let _name = read_vb(r)?;
        let value = read_s(r)?;
        if value == -1 {
            let _str_val = read_vb(r)?;
        } else if value == -2 {
            let _type_name = read_vb(r)?;
            let _bin_val = read_vb(r)?;
        } else if value == -3 {
            let _signed_val = read_s(r)?;
        } else if value <= -4 {
            // -4: timestamp (read_v), < -4: rational denominator (read_v)
            let _val = read_v(r)?;
        }
    }
    Ok(())
}

fn read_u8_opt<R: Read>(r: &mut R) -> Result<Option<u8>> {
    let mut b = [0u8; 1];
    loop {
        match r.read(&mut b) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(b[0])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::Io(e)),
        }
    }
}

fn read_exact_io<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<()> {
    r.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Error::Decode("nut demux: unexpected EOF inside packet".into())
        } else {
            Error::Io(e)
        }
    })
}

fn read_v<R: Read>(r: &mut R) -> Result<u64> {
    let mut val = 0u64;
    for _ in 0..10 {
        let b = read_u8_opt(r)?
            .ok_or_else(|| Error::Decode("nut demux: unexpected EOF in varint".into()))?;
        val = (val << 7) | u64::from(b & 0x7F);
        if b & 0x80 == 0 {
            return Ok(val);
        }
    }
    Err(Error::Decode("nut demux: varint exceeds 64 bits".into()))
}

fn read_s<R: Read>(r: &mut R) -> Result<i64> {
    let t = read_v(r)?.wrapping_add(1);
    let mag = i64::try_from(t >> 1).unwrap_or(i64::MAX);
    Ok(if t & 1 != 0 { -mag } else { mag })
}

fn read_vb<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let len = usize::try_from(read_v(r)?)
        .map_err(|_| Error::Decode("nut demux: byte string length overflow".into()))?;
    if len > MAX_MAIN_HEADER_BYTES {
        return Err(Error::Decode(format!(
            "nut demux: byte string length {len} exceeds limit"
        )));
    }
    let mut out = vec![0u8; len];
    read_exact_io(r, &mut out)?;
    Ok(out)
}

fn skip_exact<R: Read>(r: &mut R, mut len: usize) -> Result<()> {
    let mut scratch = [0u8; 4096];
    while len > 0 {
        let take = len.min(scratch.len());
        read_exact_io(r, &mut scratch[..take])?;
        len -= take;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn empty_stream_returns_none() {
        let mut demux = NutDemuxer::new(io::Cursor::new(Vec::<u8>::new()));
        let mut buf = Vec::new();
        assert_eq!(demux.next_frame(&mut buf).unwrap(), None);
    }

    #[test]
    fn invalid_magic_returns_decode_error() {
        let mut demux = NutDemuxer::new(io::Cursor::new(b"not a nut container header!!".to_vec()));
        let mut buf = Vec::new();
        assert!(matches!(demux.next_frame(&mut buf), Err(Error::Decode(_))));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn demuxes_ffmpeg_dual_rawvideo_streams_byte_identically_on_non_aligned_width() {
        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("odd_width.mp4");
        assert!(
            Command::new(bins.ffmpeg())
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=162x90:rate=25:duration=6",
                    "-c:v",
                    "mpeg4",
                    "-pix_fmt",
                    "yuv420p",
                    "-g",
                    "25",
                    "-y",
                ])
                .arg(&video)
                .status()
                .unwrap()
                .success()
        );

        let gray_ref = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-skip_frame",
                "noref",
                "-threads:v",
                "2",
                "-i",
            ])
            .arg(&video)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-vf",
                "select='isnan(prev_selected_t)+gte(t,prev_selected_t+2.500)',setparams=color_primaries=unknown:color_trc=unknown,format=gray",
                "-filter_threads",
                "1",
                "-threads:v",
                "1",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(gray_ref.status.success());

        let rgb_ref = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-skip_frame",
                "noref",
                "-threads:v",
                "2",
                "-i",
            ])
            .arg(&video)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-vf",
                "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=256:256",
                "-filter_threads",
                "1",
                "-threads:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(rgb_ref.status.success());

        let nut_out = Command::new(bins.ffmpeg())
            .args([
                "-nostdin",
                "-v",
                "error",
                "-skip_frame",
                "noref",
                "-threads:v",
                "2",
                "-i",
            ])
            .arg(&video)
            .args([
                "-filter_complex",
                "[0:v:0]split=2[g][r];\
                 [g]select='isnan(prev_selected_t)+gte(t,prev_selected_t+2.500)',setparams=color_primaries=unknown:color_trc=unknown,format=gray[gout];\
                 [r]fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=256:256[rout]",
                "-filter_threads",
                "1",
                "-map",
                "[gout]",
                "-map",
                "[rout]",
                "-an",
                "-sn",
                "-dn",
                "-c:v:0",
                "rawvideo",
                "-pix_fmt:v:0",
                "gray",
                "-fps_mode:v:0",
                "passthrough",
                "-c:v:1",
                "rawvideo",
                "-pix_fmt:v:1",
                "rgb24",
                "-threads:v",
                "1",
                "-f",
                "nut",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(nut_out.status.success());

        let mut demux = NutDemuxer::new(io::Cursor::new(nut_out.stdout));
        let mut gray_got = Vec::new();
        let mut rgb_got = Vec::new();
        let mut frame = Vec::new();
        while let Some(header) = demux.next_frame(&mut frame).unwrap() {
            match header.stream_id {
                0 => gray_got.extend_from_slice(&frame),
                1 => rgb_got.extend_from_slice(&frame),
                other => panic!("unexpected stream_id {other}"),
            }
        }
        assert!(!gray_ref.stdout.is_empty());
        assert!(!rgb_ref.stdout.is_empty());
        assert_eq!(
            gray_got, gray_ref.stdout,
            "gray stream must be bit-identical"
        );
        assert_eq!(rgb_got, rgb_ref.stdout, "rgb stream must be bit-identical");
    }

    #[test]
    fn elision_header_is_included_in_coded_size_and_disabled_above_4096() {
        let mut demux = NutDemuxer::new(io::Cursor::new(Vec::<u8>::new()));
        demux.initialized = true;
        demux.elision_headers = vec![Vec::new(), vec![0xAA, 0xBB]];
        // Frame code 0: flags = FLAG_SIZE_MSB (0x20), size_mul = 1, size_lsb = 0, header_idx = 1.
        demux.frame_codes[0] = FrameCode {
            flags: FLAG_SIZE_MSB,
            stream_id: 0,
            pts_delta: 0,
            size_mul: 1,
            size_lsb: 0,
            header_idx: 1,
            reserved_count: 0,
        };

        // Case 1: coded size = 5 (<= 4096) with 2-byte elided header -> 3 wire bytes + 2 prefix = 5 bytes.
        let mut small = vec![0x00, 0x05, 0x11, 0x22, 0x33];
        // Case 2: coded size = 4097 (> 4096) -> header_idx forced to 0 -> 4097 wire bytes.
        small.push(0x00);
        // VU encoded 4097 = (32 << 7) | 1 -> [0x80 | 32, 0x01] = [0xA0, 0x01].
        small.push(0xA0);
        small.push(0x01);
        small.extend(std::iter::repeat_n(0xCC, 4097));

        demux.reader = io::Cursor::new(small);
        let mut frame = Vec::new();
        assert_eq!(demux.next_frame(&mut frame).unwrap().unwrap().stream_id, 0);
        assert_eq!(frame, vec![0xAA, 0xBB, 0x11, 0x22, 0x33]);

        assert_eq!(demux.next_frame(&mut frame).unwrap().unwrap().stream_id, 0);
        assert_eq!(frame.len(), 4097);
        assert!(frame.iter().all(|&b| b == 0xCC));
    }

    #[test]
    fn nut_pts_decoding_handles_delta_lsb_wrap_full_pts_and_rescale() {
        // Delta coding (coded_pts = None).
        assert_eq!(decode_nut_pts(None, 100, 50, 7), 150);
        // Full PTS (coded >= 1 << 7 = 128).
        assert_eq!(decode_nut_pts(Some(128 + 5000), 0, 0, 7), 5000);
        // LSB-only wraparound across 128 boundary (last_pts = 120, next = 135 -> lsb = 7).
        assert_eq!(decode_nut_pts(Some(7), 120, 0, 7), 135);
        // Syncpoint rescale 1/1 -> 1/51200 and ms conversion.
        assert_eq!(rescale_ts(3, 1, 1, 1, 51_200), 153_600);
        assert_eq!(pts_to_ms(16_384, 1, 15_360), 1_067);
        assert_eq!(pts_to_ms(30_002_010, 1, 30_000), 1_000_067);
    }
}
