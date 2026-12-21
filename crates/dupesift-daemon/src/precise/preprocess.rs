//! Frame preprocessing for precise-scan models, matching the research extractor
//! (`git show d6d6b905:scripts/research/extract_learned_descriptors.py`, removed once its inputs were gone):
//! FFmpeg `fps=1,scale=<size>:<size>` to `rgb24` (aspect not kept), then `x / 255`, per-channel
//! mean/std normalization, and HWC→CHW (or NHWC) float32 layout per [`InputSpec`]. The pHash for
//! static-frame reuse uses the product's pHash on the luma of the same frame.

use dupesift_fingerprint::GrayFrame;

#[cfg(test)]
use super::model::INPUT_SIZE;
use super::model::{InputLayout, InputSpec};

pub const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
pub const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];
/// Pixels of one default precise-scan input plane.
#[cfg(test)]
pub(crate) const PLANE: usize = INPUT_SIZE as usize * INPUT_SIZE as usize;
/// Bytes of one default precise-scan `rgb24` frame from the decoder.
#[cfg(test)]
pub(crate) const RGB_FRAME_BYTES: usize = PLANE * 3;
/// Floats of one default precise-scan CHW input tensor.
#[cfg(test)]
pub(crate) const CHW_FLOATS: usize = PLANE * 3;

/// Writes the normalized tensor of one interleaved RGB frame into `out` according to `spec`.
pub fn rgb_to_tensor(rgb: &[u8], out: &mut [f32], spec: &InputSpec) {
    let plane = spec.plane();
    assert_eq!(rgb.len(), spec.rgb_frame_bytes(), "rgb24 frame size");
    assert_eq!(out.len(), spec.tensor_floats(), "input tensor size");
    // (x / 255 - mean) / std == x * a + b with a = 1 / (255 std), b = -mean / std.
    let scale: [f32; 3] = std::array::from_fn(|c| 1.0 / (255.0 * spec.std[c]));
    let offset: [f32; 3] = std::array::from_fn(|c| -spec.mean[c] / spec.std[c]);
    // Preserve fused rounding even on targets that emulate mul_add in software.
    let normalized: [[f32; 256]; 3] = std::array::from_fn(|c| {
        let mut values = [0.0; 256];
        for x in u8::MIN..=u8::MAX {
            values[usize::from(x)] = f32::from(x).mul_add(scale[c], offset[c]);
        }
        values
    });
    match spec.layout {
        InputLayout::Nchw => {
            let (r, rest) = out.split_at_mut(plane);
            let (g, b) = rest.split_at_mut(plane);
            for (i, px) in rgb.chunks_exact(3).enumerate() {
                r[i] = normalized[0][usize::from(px[0])];
                g[i] = normalized[1][usize::from(px[1])];
                b[i] = normalized[2][usize::from(px[2])];
            }
        }
        InputLayout::Nhwc => {
            for (dst, px) in out.chunks_exact_mut(3).zip(rgb.chunks_exact(3)) {
                dst[0] = normalized[0][usize::from(px[0])];
                dst[1] = normalized[1][usize::from(px[1])];
                dst[2] = normalized[2][usize::from(px[2])];
            }
        }
    }
}

/// Writes the normalized CHW tensor of one default precise-scan RGB frame into `out` (`CHW_FLOATS` long).
#[cfg(test)]
fn rgb_to_chw(rgb: &[u8], out: &mut [f32]) {
    let spec = InputSpec {
        name: super::model::INPUT_NAME.to_owned(),
        size: INPUT_SIZE,
        layout: InputLayout::Nchw,
        mean: IMAGENET_MEAN,
        std: IMAGENET_STD,
    };
    rgb_to_tensor(rgb, out, &spec);
}

/// pHash of a `size x size` frame's luma (BT.601 integer weights), writing the luma plane into
/// `luma` (`size * size` long) so streaming callers can reuse one buffer across frames.
#[must_use]
pub fn frame_phash_with_size(rgb: &[u8], luma: &mut [u8], size: u32) -> u64 {
    let plane = size as usize * size as usize;
    assert_eq!(rgb.len(), plane * 3, "rgb24 frame size");
    assert_eq!(luma.len(), plane, "luma plane size");
    for (dst, px) in luma.iter_mut().zip(rgb.chunks_exact(3)) {
        let y = 77 * u32::from(px[0]) + 150 * u32::from(px[1]) + 29 * u32::from(px[2]);
        *dst = u8::try_from(y >> 8).unwrap_or(u8::MAX);
    }
    dupesift_fingerprint::tier1::phash_frames(&[GrayFrame {
        width: size,
        height: size,
        pixels: luma,
    }])
}

/// pHash of a default (`INPUT_SIZE x INPUT_SIZE`) frame's luma.
#[cfg(test)]
#[must_use]
fn frame_phash_into(rgb: &[u8], luma: &mut [u8]) -> u64 {
    frame_phash_with_size(rgb, luma, INPUT_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::precise::model::ModelManifest;

    fn frame_phash(rgb: &[u8]) -> u64 {
        let mut luma = vec![0u8; PLANE];
        frame_phash_into(rgb, &mut luma)
    }

    fn solid(r: u8, g: u8, b: u8) -> Vec<u8> {
        [r, g, b].repeat(PLANE)
    }

    #[test]
    fn normalization_matches_the_research_formula_per_channel() {
        let rgb = solid(255, 128, 0);
        let mut out = vec![0.0; CHW_FLOATS];
        rgb_to_chw(&rgb, &mut out);
        let expect = |x: f32, c: usize| (x / 255.0 - IMAGENET_MEAN[c]) / IMAGENET_STD[c];
        for (plane, value) in [(0, 255.0), (1, 128.0), (2, 0.0)] {
            let got = out[plane * PLANE + 1234];
            assert!(
                (got - expect(value, plane)).abs() < 1e-5,
                "plane {plane}: {got} vs {}",
                expect(value, plane)
            );
        }
    }

    #[test]
    fn layout_is_planar_chw() {
        let mut rgb = solid(0, 0, 0);
        // Pixel 1 (row 0, column 1) is pure green.
        rgb[3..6].copy_from_slice(&[0, 255, 0]);
        let mut out = vec![0.0; CHW_FLOATS];
        rgb_to_chw(&rgb, &mut out);
        let zero_g = (0.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
        assert!((out[PLANE + 1] - (1.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1]).abs() < 1e-5);
        assert!((out[PLANE] - zero_g).abs() < 1e-5);
        assert!((out[1] - (0.0 - IMAGENET_MEAN[0]) / IMAGENET_STD[0]).abs() < 1e-5);
    }

    #[test]
    fn default_manifest_preprocessing_is_bit_identical_to_legacy_formula() {
        let mut rgb = vec![0u8; RGB_FRAME_BYTES];
        for (i, byte) in rgb.iter_mut().enumerate() {
            *byte = u8::try_from((i * 37 + 13) % 256).unwrap();
        }
        // Reference legacy implementation (before manifest parameterization).
        let mut legacy = vec![0.0f32; CHW_FLOATS];
        let scale: [f32; 3] = std::array::from_fn(|c| 1.0 / (255.0 * IMAGENET_STD[c]));
        let offset: [f32; 3] = std::array::from_fn(|c| -IMAGENET_MEAN[c] / IMAGENET_STD[c]);
        let (r, rest) = legacy.split_at_mut(PLANE);
        let (g, b) = rest.split_at_mut(PLANE);
        for (i, px) in rgb.chunks_exact(3).enumerate() {
            r[i] = f32::from(px[0]).mul_add(scale[0], offset[0]);
            g[i] = f32::from(px[1]).mul_add(scale[1], offset[1]);
            b[i] = f32::from(px[2]).mul_add(scale[2], offset[2]);
        }

        let manifest = ModelManifest::default_contract();
        let mut from_manifest = vec![0.0f32; manifest.input.tensor_floats()];
        rgb_to_tensor(&rgb, &mut from_manifest, &manifest.input);
        assert_eq!(
            from_manifest
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            legacy.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "default manifest preprocessing must be bit-for-bit identical"
        );
    }

    #[test]
    fn nhwc_layout_and_custom_size_normalize_per_pixel() {
        let spec = InputSpec {
            name: "images".into(),
            size: 2,
            layout: InputLayout::Nhwc,
            mean: [0.5, 0.5, 0.5],
            std: [0.5, 0.5, 0.5],
        };
        let rgb = [0u8, 255, 128, 255, 0, 255, 0, 0, 0, 255, 255, 255];
        let mut out = vec![0.0f32; spec.tensor_floats()];
        rgb_to_tensor(&rgb, &mut out, &spec);
        assert!((out[0] - (-1.0)).abs() < 1e-5);
        assert!((out[1] - 1.0).abs() < 1e-5);
        assert!((out[3] - 1.0).abs() < 1e-5);
        assert!((out[4] - (-1.0)).abs() < 1e-5);
        assert!((out[11] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn equal_frames_share_a_phash_and_different_frames_do_not() {
        let mut gradient = vec![0u8; RGB_FRAME_BYTES];
        for (i, px) in gradient.chunks_exact_mut(3).enumerate() {
            let x =
                u8::try_from(i % INPUT_SIZE as usize * 255 / (INPUT_SIZE as usize - 1)).unwrap();
            px.copy_from_slice(&[x, x, x]);
        }
        let mut flipped = gradient.clone();
        for row in flipped.chunks_exact_mut(INPUT_SIZE as usize * 3) {
            let mirrored: Vec<u8> = row.chunks_exact(3).rev().flatten().copied().collect();
            row.copy_from_slice(&mirrored);
        }
        assert_eq!(frame_phash(&gradient), frame_phash(&gradient.clone()));
        assert_ne!(frame_phash(&gradient), frame_phash(&flipped));
    }

    #[test]
    fn reused_luma_buffer_matches_fresh_frame_phash() {
        let mut frame_a = vec![0u8; RGB_FRAME_BYTES];
        let mut frame_b = vec![0u8; RGB_FRAME_BYTES];
        for (i, (a, b)) in frame_a
            .chunks_exact_mut(3)
            .zip(frame_b.chunks_exact_mut(3))
            .enumerate()
        {
            let x =
                u8::try_from(i % INPUT_SIZE as usize * 255 / (INPUT_SIZE as usize - 1)).unwrap();
            let y =
                u8::try_from(i / INPUT_SIZE as usize * 255 / (INPUT_SIZE as usize - 1)).unwrap();
            a.copy_from_slice(&[x, y, x ^ y]);
            b.copy_from_slice(&[255 - y, x, y]);
        }
        // Start with non-zero garbage so any unwritten pixel would perturb the hash.
        let mut luma = vec![0xA5; PLANE];
        assert_eq!(frame_phash_into(&frame_a, &mut luma), frame_phash(&frame_a));
        assert_eq!(frame_phash_into(&frame_b, &mut luma), frame_phash(&frame_b));
        assert_eq!(frame_phash_into(&frame_a, &mut luma), frame_phash(&frame_a));
    }
}
