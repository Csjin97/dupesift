use wide::f64x4;

// 결과는 CPU 기능과 무관하게 같다(컴파일 시점 target_feature 분기 없음). 저장소는 특정 CPU 세대를
// 강제하지 않으므로(오래된 NAS CPU 지원) `count_ones()`가 항상 POPCNT 한 명령이 되지는 않는다.
// 예전 측정(x86-64-v3 빌드)에서는 4개 독립 POPCNT가 손으로 벡터화한 비트 연산보다 빨랐다
// (`cargo bench -p dupesift-fingerprint -- hamming_corpus`, ~1.6 vs ~0.8 Gelem/s). 기본 빌드에서
// 다시 재 볼 가치가 있다.
pub(crate) fn hamming_batch(query: u64, hashes: &[u64], out: &mut Vec<u32>) {
    out.clear();
    out.reserve(hashes.len());
    for &h in hashes {
        out.push((query ^ h).count_ones());
    }
}

fn dct_pass(
    in_: &[f64],
    rows: usize,
    n: usize,
    basis: &[f64],
    basis_stride: usize,
    out_dim: usize,
    out: &mut [f64],
) {
    debug_assert!(
        out_dim.is_multiple_of(4),
        "out_dim must be a multiple of the lane width"
    );
    for r in 0..rows {
        let row = &in_[r * n..r * n + n];
        let dst = &mut out[r * out_dim..r * out_dim + out_dim];
        let mut vb = 0;
        while vb < out_dim {
            let mut acc = f64x4::new([0.0; 4]);
            for (k, &g) in row.iter().enumerate() {
                let bk = &basis[k * basis_stride..];
                let b = f64x4::new([bk[vb], bk[vb + 1], bk[vb + 2], bk[vb + 3]]);
                acc += f64x4::new([g; 4]) * b;
            }
            let a = acc.to_array();
            dst[vb..vb + 4].copy_from_slice(&a);
            vb += 4;
        }
    }
}

pub(crate) fn dct2d_lowblock(
    grid: &[f64],
    n: usize,
    basis: &[f64],
    out_dim: usize,
    tmp: &mut [f64],
    out: &mut [f64],
) {
    dct_pass(grid, n, n, basis, n, out_dim, tmp);
    debug_assert!(out_dim.is_multiple_of(4));
    for u in 0..out_dim {
        let dst = &mut out[u * out_dim..u * out_dim + out_dim];
        let mut vb = 0;
        while vb < out_dim {
            let mut acc = f64x4::new([0.0; 4]);
            for x in 0..n {
                let t = &tmp[x * out_dim..];
                let tv = f64x4::new([t[vb], t[vb + 1], t[vb + 2], t[vb + 3]]);
                acc += f64x4::new([basis[x * n + u]; 4]) * tv;
            }
            let a = acc.to_array();
            dst[vb..vb + 4].copy_from_slice(&a);
            vb += 4;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[test]
    fn hamming_batch_matches_scalar_including_tail() {
        let mut s = 0x0123_4567_89AB_CDEF;
        for len in [0usize, 1, 3, 4, 7, 16, 33] {
            let hashes: Vec<u64> = (0..len).map(|_| splitmix64(&mut s)).collect();
            let query = splitmix64(&mut s);
            let mut out = Vec::new();
            hamming_batch(query, &hashes, &mut out);
            let want: Vec<u32> = hashes.iter().map(|&h| (query ^ h).count_ones()).collect();
            assert_eq!(out, want, "len={len}");
        }
    }
}
