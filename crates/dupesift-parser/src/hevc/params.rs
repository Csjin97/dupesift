use dupesift_core::{Error, Result};

use crate::hevc_bitstream::{BitReader, rbsp_from_ebsp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
    pub is_10bit_420: bool,
    pub chroma_format_idc: u32,
    pub pic_width: u32,
    pub pic_height: u32,
    pub conf_win_left: u32,
    pub conf_win_right: u32,
    pub conf_win_top: u32,
    pub conf_win_bottom: u32,
}

impl Sps {
    #[must_use]
    pub fn sub_width_c(&self) -> u32 {
        match self.chroma_format_idc {
            1 | 2 => 2,
            _ => 1,
        }
    }

    #[must_use]
    pub fn sub_height_c(&self) -> u32 {
        if self.chroma_format_idc == 1 { 2 } else { 1 }
    }

    #[must_use]
    pub fn cropped_width(&self) -> u32 {
        self.pic_width
            .saturating_sub(self.sub_width_c() * (self.conf_win_left + self.conf_win_right))
    }

    #[must_use]
    pub fn cropped_height(&self) -> u32 {
        self.pic_height
            .saturating_sub(self.sub_height_c() * (self.conf_win_top + self.conf_win_bottom))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HevcDecoderConfig {
    pub nal_length_size: usize,
    pub sps: Sps,
}

pub fn parse_hvcc(data: &[u8]) -> Result<HevcDecoderConfig> {
    if data.len() < 23 {
        return Err(Error::Parse(format!(
            "hevc hvcC: record is {} bytes, need at least 23",
            data.len()
        )));
    }
    if data[0] != 1 {
        return Err(Error::Parse(format!(
            "hevc hvcC: unsupported configurationVersion {}",
            data[0]
        )));
    }
    let nal_length_size = usize::from(data[21] & 0x03) + 1;
    let num_arrays = data[22];

    let mut sps_rbsp: Option<Vec<u8>> = None;

    let mut pos = 23usize;
    for _ in 0..num_arrays {
        if pos + 3 > data.len() {
            return Err(Error::Parse("hevc hvcC: truncated NAL array header".into()));
        }
        let nal_type = data[pos] & 0x3F;
        let num_nalus = (usize::from(data[pos + 1]) << 8) | usize::from(data[pos + 2]);
        pos += 3;

        for _ in 0..num_nalus {
            if pos + 2 > data.len() {
                return Err(Error::Parse("hevc hvcC: truncated NAL length".into()));
            }
            let nal_len = (usize::from(data[pos]) << 8) | usize::from(data[pos + 1]);
            pos += 2;
            let nal_end = pos + nal_len;
            if nal_end > data.len() {
                return Err(Error::Parse("hevc hvcC: NAL extends past record".into()));
            }
            let nal = &data[pos..nal_end];
            pos = nal_end;

            if nal.len() >= 2 {
                let payload_rbsp = rbsp_from_ebsp(&nal[2..]);
                match nal_type {
                    33 if sps_rbsp.is_none() => sps_rbsp = Some(payload_rbsp),
                    _ => {}
                }
            }
        }
    }

    let sps_rbsp = sps_rbsp
        .ok_or_else(|| Error::Unsupported("hevc hvcC: no SPS in configuration record".into()))?;

    let sps = parse_sps(&mut BitReader::new(&sps_rbsp))?;

    Ok(HevcDecoderConfig {
        nal_length_size,
        sps,
    })
}

const MAX_LUMA_SAMPLES: u64 = 35_651_584;

#[allow(clippy::too_many_lines, clippy::similar_names)]
pub fn parse_sps(r: &mut BitReader) -> Result<Sps> {
    let _sps_video_parameter_set_id = r.read_bits(4)?;
    let sps_max_sub_layers_minus1 = r.read_bits(3)?;
    let _sps_temporal_id_nesting_flag = r.read_bit()?;

    profile_tier_level(r, sps_max_sub_layers_minus1)?;

    let _sps_id = r.ue()?;
    let chroma_format_idc = r.ue()?;
    if chroma_format_idc == 3 {
        r.read_flag()?;
    }

    let pic_width = r.ue()?;
    let pic_height = r.ue()?;

    let (conf_win_left, conf_win_right, conf_win_top, conf_win_bottom) = if r.read_flag()? {
        (r.ue()?, r.ue()?, r.ue()?, r.ue()?)
    } else {
        (0, 0, 0, 0)
    };

    let luma_minus_eight = r.ue()?;
    let chroma_minus_eight = r.ue()?;
    let log2_max_poc_lsb = r.ue()? + 4;

    let sub_layer_ordering_present = r.read_flag()?;
    let first = if sub_layer_ordering_present {
        0
    } else {
        sps_max_sub_layers_minus1
    };
    for _ in first..=sps_max_sub_layers_minus1 {
        let _max_dec_pic_buffering_minus1 = r.ue()?;
        let _max_num_reorder_pics = r.ue()?;
        let _max_latency_increase_plus1 = r.ue()?;
    }

    let log2_min_cb_size = r.ue()? + 3;
    let log2_ctb_size = log2_min_cb_size + r.ue()?;
    let log2_min_tb_size = r.ue()? + 2;
    let log2_max_tb_size = log2_min_tb_size + r.ue()?;
    let _max_transform_hierarchy_depth_inter = r.ue()?;
    let _max_transform_hierarchy_depth_intra = r.ue()?;

    if pic_width == 0 || pic_height == 0 {
        return Err(Error::Parse(format!(
            "hevc sps: zero dimension {pic_width}x{pic_height}"
        )));
    }
    if u64::from(pic_width)
        .checked_mul(u64::from(pic_height))
        .is_none_or(|s| s > MAX_LUMA_SAMPLES)
    {
        return Err(Error::Unsupported(format!(
            "hevc sps: dimensions {pic_width}x{pic_height} exceed the parser limit"
        )));
    }
    if !(4..=6).contains(&log2_ctb_size) {
        return Err(Error::Parse(format!(
            "hevc sps: log2_ctb_size {log2_ctb_size} out of range [4,6]"
        )));
    }
    if !(3..=6).contains(&log2_min_cb_size) || log2_min_cb_size > log2_ctb_size {
        return Err(Error::Parse(format!(
            "hevc sps: log2_min_cb_size {log2_min_cb_size} invalid (ctb {log2_ctb_size})"
        )));
    }
    if !(2..=5).contains(&log2_min_tb_size) {
        return Err(Error::Parse(format!(
            "hevc sps: log2_min_tb_size {log2_min_tb_size} out of range [2,5]"
        )));
    }
    if !(2..=5).contains(&log2_max_tb_size)
        || log2_max_tb_size < log2_min_tb_size
        || log2_max_tb_size > log2_ctb_size
    {
        return Err(Error::Parse(format!(
            "hevc sps: log2_max_tb_size {log2_max_tb_size} invalid \
             (min {log2_min_tb_size}, ctb {log2_ctb_size})"
        )));
    }

    let scaling_list_enabled = r.read_flag()?;
    if scaling_list_enabled && r.read_flag()? {
        skip_scaling_list_data(r)?;
    }
    let _amp_enabled = r.read_flag()?;
    let _sao_enabled = r.read_flag()?;
    if r.read_flag()? {
        r.skip_bits(4 + 4)?;
        r.ue()?;
        r.ue()?;
        r.read_flag()?;
    }
    let num_short_term_rps = r.ue()?;
    if num_short_term_rps > 64 {
        return Err(Error::Parse(
            "hevc sps: too many short term reference sets".into(),
        ));
    }
    let mut num_delta_pocs = vec![0u32; num_short_term_rps as usize];
    for idx in 0..num_short_term_rps {
        num_delta_pocs[idx as usize] =
            parse_short_term_rps(r, idx, num_short_term_rps, &num_delta_pocs)?;
    }
    let long_term_ref_pics_present = r.read_flag()?;
    if long_term_ref_pics_present {
        let num_long_term = r.ue()?;
        for _ in 0..num_long_term {
            r.read_bits(log2_max_poc_lsb)?;
            r.read_bit()?;
        }
    }
    let _sps_temporal_mvp_enabled = r.read_flag()?;
    let _strong_intra_smoothing_enabled = r.read_flag()?;

    Ok(Sps {
        is_10bit_420: chroma_format_idc == 1 && luma_minus_eight == 2 && chroma_minus_eight == 2,
        chroma_format_idc,
        pic_width,
        pic_height,
        conf_win_left,
        conf_win_right,
        conf_win_top,
        conf_win_bottom,
    })
}

fn profile_tier_level(r: &mut BitReader, max_sub_layers_minus1: u32) -> Result<()> {
    r.skip_bits(2 + 1 + 5 + 32 + 4 + 44 + 8)?;

    if max_sub_layers_minus1 > 0 {
        let n = max_sub_layers_minus1 as usize;
        let mut profile_present = [false; 8];
        let mut level_present = [false; 8];
        for i in 0..n {
            profile_present[i] = r.read_flag()?;
            level_present[i] = r.read_flag()?;
        }
        for _ in n..8 {
            r.skip_bits(2)?;
        }
        for i in 0..n {
            if profile_present[i] {
                r.skip_bits(2 + 1 + 5 + 32 + 4 + 44)?;
            }
            if level_present[i] {
                r.skip_bits(8)?;
            }
        }
    }
    Ok(())
}

fn parse_short_term_rps(r: &mut BitReader, idx: u32, num_rps: u32, prev: &[u32]) -> Result<u32> {
    if idx != 0 && r.read_flag()? {
        let delta_idx = if idx == num_rps { r.ue()? + 1 } else { 1 };
        r.read_bit()?;
        r.ue()?;
        let ref_idx = idx
            .checked_sub(delta_idx)
            .ok_or_else(|| Error::Parse("hevc rps: index underflow".into()))?;
        let ref_count = *prev
            .get(ref_idx as usize)
            .ok_or_else(|| Error::Parse("hevc rps: index out of range".into()))?;
        let mut count = 0;
        for _ in 0..=ref_count {
            let used = r.read_flag()?;
            let use_delta = if used { true } else { r.read_flag()? };
            if used || use_delta {
                count += 1;
            }
        }
        Ok(count)
    } else {
        let negative = r.ue()?;
        let positive = r.ue()?;
        for _ in 0..negative {
            r.ue()?;
            r.read_bit()?;
        }
        for _ in 0..positive {
            r.ue()?;
            r.read_bit()?;
        }
        Ok(negative + positive)
    }
}

fn skip_scaling_list_data(r: &mut BitReader) -> Result<()> {
    for size_id in 0..4 {
        let step = if size_id == 3 { 3 } else { 1 };
        let mut matrix_id = 0;
        while matrix_id < 6 {
            if r.read_flag()? {
                let coef_num = 64.min(1 << (4 + (size_id << 1)));
                if size_id > 1 {
                    r.se()?;
                }
                for _ in 0..coef_num {
                    r.se()?;
                }
            } else {
                r.ue()?;
            }
            matrix_id += step;
        }
    }
    Ok(())
}
