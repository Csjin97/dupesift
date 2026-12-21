use std::hint::black_box;
use std::time::Instant;

use dupesift_matcher::learned::dot_i8;

const DIMS: usize = 512;
const SAMPLES: usize = 7;
const ITERATIONS: usize = 1_000_000;

fn scalar(a: &[i8], b: &[i8]) -> i32 {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| i32::from(x) * i32::from(y))
        .sum()
}

#[cfg(target_arch = "x86_64")]
fn dot_i8_avx2_maddubs(a: &[i8], b: &[i8]) -> i32 {
    if is_x86_feature_detected!("avx2") {
        #[allow(unsafe_code)]
        unsafe {
            dot_i8_avx2_maddubs_impl(a, b)
        }
    } else {
        scalar(a, b)
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(unsafe_code, clippy::cast_ptr_alignment)]
unsafe fn dot_i8_avx2_maddubs_impl(a: &[i8], b: &[i8]) -> i32 {
    use std::arch::x86_64::{
        __m256i, _mm256_add_epi16, _mm256_add_epi32, _mm256_and_si256, _mm256_loadu_si256,
        _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_set1_epi8, _mm256_set1_epi16,
        _mm256_setr_epi8, _mm256_setzero_si256, _mm256_storeu_si256, _mm256_sub_epi16,
        _mm256_xor_si256,
    };

    assert_eq!(a.len(), b.len());
    let sign_offset = _mm256_set1_epi8(-128);
    let even = _mm256_setr_epi8(
        -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0, -1, 0,
        -1, 0, -1, 0, -1, 0,
    );
    let odd = _mm256_xor_si256(even, _mm256_set1_epi8(-1));
    let corr_even = _mm256_and_si256(_mm256_set1_epi8(-128), even);
    let corr_odd = _mm256_and_si256(_mm256_set1_epi8(-128), odd);
    let ones = _mm256_set1_epi16(1);
    let mut acc = _mm256_setzero_si256();
    let mut remaining_a = a;
    let mut remaining_b = b;
    while remaining_a.len() >= 32 {
        let ap = remaining_a.as_ptr().cast::<__m256i>();
        let bp = remaining_b.as_ptr().cast::<__m256i>();
        // SAFETY: unaligned loads read 32 bytes guaranteed by the loop condition.
        unsafe {
            let av = _mm256_xor_si256(_mm256_loadu_si256(ap), sign_offset);
            let bv = _mm256_loadu_si256(bp);
            let products = _mm256_add_epi16(
                _mm256_maddubs_epi16(_mm256_and_si256(av, even), _mm256_and_si256(bv, even)),
                _mm256_maddubs_epi16(_mm256_and_si256(av, odd), _mm256_and_si256(bv, odd)),
            );
            let correction = _mm256_add_epi16(
                _mm256_maddubs_epi16(corr_even, _mm256_and_si256(bv, even)),
                _mm256_maddubs_epi16(corr_odd, _mm256_and_si256(bv, odd)),
            );
            acc = _mm256_add_epi32(
                acc,
                _mm256_madd_epi16(_mm256_sub_epi16(products, correction), ones),
            );
        }
        remaining_a = &remaining_a[32..];
        remaining_b = &remaining_b[32..];
    }
    let mut lanes = [0i32; 8];
    // SAFETY: `acc` and `lanes` both provide 256 bits.
    unsafe { _mm256_storeu_si256(lanes.as_mut_ptr().cast::<__m256i>(), acc) };
    lanes.into_iter().sum::<i32>()
        + remaining_a
            .iter()
            .zip(remaining_b)
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum::<i32>()
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn measure(mut kernel: impl FnMut(&[i8], &[i8]) -> i32, a: &[i8], b: &[i8]) -> f64 {
    let mut timings = Vec::with_capacity(SAMPLES);
    let mut checksum = 0i64;
    let iterations = u32::try_from(ITERATIONS).expect("benchmark iterations fit u32");
    for _ in 0..SAMPLES {
        let started = Instant::now();
        for _ in 0..ITERATIONS {
            checksum += i64::from(black_box(kernel(black_box(a), black_box(b))));
        }
        timings.push(started.elapsed().as_secs_f64() * 1e9 / f64::from(iterations));
    }
    black_box(checksum);
    median(timings)
}

fn print(name: &str, ns: f64, reference: f64) {
    let dims = u32::try_from(DIMS).expect("benchmark dimensions fit u32");
    println!(
        "{name:>20}: {ns:>8.2} ns/dot, {:>7.3}x, {:>7.2} G MAC/s",
        reference / ns,
        f64::from(dims) / ns
    );
}

fn main() {
    let a: Vec<i8> = (0..DIMS)
        .map(|i| i8::try_from(i16::try_from(i * 73 % 255).unwrap() - 127).unwrap())
        .collect();
    let b: Vec<i8> = (0..DIMS)
        .map(|i| i8::try_from(i16::try_from(i * 109 % 255).unwrap() - 127).unwrap())
        .collect();
    let expected = scalar(&a, &b);
    assert_eq!(dot_i8(&a, &b), expected);
    let scalar_ns = measure(scalar, &a, &b);
    print("scalar", scalar_ns, scalar_ns);
    // Product kernel: AVX2 pmaddwd when the CPU has AVX2, otherwise the portable wide kernel.
    let dispatched_ns = measure(dot_i8, &a, &b);
    print("dot_i8 (dispatched)", dispatched_ns, scalar_ns);

    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        assert_eq!(dot_i8_avx2_maddubs(&a, &b), expected);
        print(
            "AVX2 maddubs",
            measure(dot_i8_avx2_maddubs, &a, &b),
            scalar_ns,
        );
    } else {
        println!("{:>20}: unavailable (CPU lacks AVX2)", "AVX2");
    }
    println!(
        "{:>20}: {}",
        "AVX-VNNI",
        if cfg!(target_arch = "x86_64") && is_x86_feature_detected!("avx512vnni") {
            "feature present, no benchmark kernel yet"
        } else {
            "unavailable (CPU lacks AVX-VNNI)"
        }
    );
}
