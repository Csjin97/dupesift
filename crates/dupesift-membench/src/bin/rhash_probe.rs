//! 배경 제거 시간 잔차 해시(R-pHash)·전경 영역 해시 오프라인 프로브. 지문·DB·제품 코드는 바꾸지 않는다.
//!
//! ```text
//! rhash_probe extract <ffmpeg.exe> <video_dir> <names.txt> <cache_dir> [threads]
//! rhash_probe pairs <cache_dir> <pairs.tsv> <out.tsv> <variant> <window_s> <tau> <match_d> <phase 0|1>
//! ```
//!
//! `extract`는 영상을 2 fps·160×90 흑백으로 디코드한다. 1 fps 표본의 화소별 시간 표준편차로 움직이는
//! 영역 상자(전경)를 찾고, 뷰 6개(정면·가운데 85%·가운데 70%·좌우 반전·전경 상자·전경 좌우 반전)의
//! 32×32 평균 격자에서 정규 직교 8×8 저주파 DCT 계수를 `<cache_dir>/<name>.rd2`에 저장한다.
//!
//! `pairs`의 `variant`:
//! - `res_full`: 정면·크롭·반전 뷰의 잔차(계수 − 앞뒤 `window_s`초 평균) 부호 해시. 잔차 AC 에너지가
//!   `tau` 미만인 프레임은 기권.
//! - `res_fg`: 전경 상자 뷰의 잔차 해시.
//! - `plain_fg`: 전경 상자 뷰의 일반 pHash(64계수 중앙값 이진화).
//!
//! 클립(짧은 쪽)은 1 fps(짝수 프레임)로 본다. `phase=1`이면 원본은 2 fps 전부와 비교해 0.5초 표본 위상
//! 차이를 흡수하고, `phase=0`이면 원본도 짝수 프레임만 쓴다. 투표로 고른 시차에서 클립 초마다 거리
//! `match_d` 이하인지 보고, 일치 +1·불일치 −1(기권 0)로 최대 부분합 구간(정렬 구간)을 찾아 그 길이·일치
//! 수·순점수를 낸다. 정렬 구간만 분모로 쓰므로 부분 사본도 겹친 구간 기준으로 판정된다.

#![allow(clippy::needless_range_loop)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;

const W: usize = 160;
const H: usize = 90;
const GRID: usize = 32;
const LOW: usize = 8;
const COEFS: usize = LOW * LOW;
const VIEWS: usize = 6;
const MAGIC: &[u8; 4] = b"RD2\0";
/// Δ* 투표에 쓰는 거리 상한 비율(`match_d`의 3/4).
const VOTE_NUM: u32 = 3;
const VOTE_DEN: u32 = 4;

type Coefs = [f32; COEFS];

fn basis() -> &'static [[f64; GRID]; LOW] {
    static B: std::sync::OnceLock<[[f64; GRID]; LOW]> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        let mut b = [[0.0; GRID]; LOW];
        #[allow(clippy::cast_precision_loss)]
        let n = GRID as f64;
        for (u, row) in b.iter_mut().enumerate() {
            let a = if u == 0 {
                (1.0 / n).sqrt()
            } else {
                (2.0 / n).sqrt()
            };
            for (x, v) in row.iter_mut().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let arg = std::f64::consts::PI * (2.0 * x as f64 + 1.0) * u as f64 / (2.0 * n);
                *v = a * arg.cos();
            }
        }
        b
    })
}

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// 프레임의 사각형 영역을 32×32 평균 격자로 줄인다. `mirror`면 좌우를 뒤집는다.
#[allow(clippy::cast_precision_loss)]
fn grid(frame: &[u8], r: Rect, mirror: bool) -> [f64; GRID * GRID] {
    let mut g = [0.0; GRID * GRID];
    for ty in 0..GRID {
        let ya = r.y + ty * r.h / GRID;
        let yb = (r.y + (ty + 1) * r.h / GRID).max(ya + 1).min(H);
        for tx in 0..GRID {
            let xa = r.x + tx * r.w / GRID;
            let xb = (r.x + (tx + 1) * r.w / GRID).max(xa + 1).min(W);
            let mut s = 0u32;
            for y in ya..yb {
                for x in xa..xb {
                    s += u32::from(frame[y * W + x]);
                }
            }
            let gx = if mirror { GRID - 1 - tx } else { tx };
            g[ty * GRID + gx] = f64::from(s) / ((yb - ya) * (xb - xa)).max(1) as f64;
        }
    }
    g
}

#[allow(clippy::cast_possible_truncation)]
fn dct_low(g: &[f64; GRID * GRID]) -> Coefs {
    let b = basis();
    let mut tmp = [[0.0f64; LOW]; GRID];
    for y in 0..GRID {
        for v in 0..LOW {
            tmp[y][v] = (0..GRID).map(|x| g[y * GRID + x] * b[v][x]).sum();
        }
    }
    let mut out = [0.0f32; COEFS];
    for u in 0..LOW {
        for v in 0..LOW {
            out[u * LOW + v] = (0..GRID).map(|y| tmp[y][v] * b[u][y]).sum::<f64>() as f32;
        }
    }
    out
}

fn views(frame: &[u8], fg: Rect) -> [Coefs; VIEWS] {
    let full = Rect {
        x: 0,
        y: 0,
        w: W,
        h: H,
    };
    let crop = |pct: usize| {
        let (w, h) = (W * pct / 100, H * pct / 100);
        dct_low(&grid(
            frame,
            Rect {
                x: (W - w) / 2,
                y: (H - h) / 2,
                w,
                h,
            },
            false,
        ))
    };
    [
        dct_low(&grid(frame, full, false)),
        crop(85),
        crop(70),
        dct_low(&grid(frame, full, true)),
        dct_low(&grid(frame, fg, false)),
        dct_low(&grid(frame, fg, true)),
    ]
}

/// 1 fps 표본(짝수 프레임)의 화소별 시간 표준편차로 움직이는 영역 상자를 찾는다. 너무 작거나 거의 전체면
/// 전체 화면을 쓴다.
#[allow(clippy::cast_precision_loss)]
fn foreground_box(frames: &[Vec<u8>]) -> Rect {
    let full = Rect {
        x: 0,
        y: 0,
        w: W,
        h: H,
    };
    let sampled: Vec<&Vec<u8>> = frames.iter().step_by(2).collect();
    if sampled.len() < 3 {
        return full;
    }
    let n = sampled.len() as f64;
    let mut std = vec![0.0f64; W * H];
    for p in 0..W * H {
        let (mut s, mut s2) = (0.0, 0.0);
        for f in &sampled {
            let v = f64::from(f[p]);
            s += v;
            s2 += v * v;
        }
        let mean = s / n;
        std[p] = (s2 / n - mean * mean).max(0.0).sqrt();
    }
    let mut sorted = std.clone();
    sorted.sort_unstable_by(f64::total_cmp);
    let p95 = sorted[sorted.len() * 95 / 100];
    let thr = (0.3 * p95).max(4.0);
    let active = |x: usize, y: usize| std[y * W + x] > thr;
    let rows: Vec<usize> = (0..H)
        .filter(|&y| (0..W).filter(|&x| active(x, y)).count() >= 3)
        .collect();
    let cols: Vec<usize> = (0..W)
        .filter(|&x| (0..H).filter(|&y| active(x, y)).count() >= 3)
        .collect();
    let (Some(&y0), Some(&y1), Some(&x0), Some(&x1)) =
        (rows.first(), rows.last(), cols.first(), cols.last())
    else {
        return full;
    };
    let (x0, y0) = (x0.saturating_sub(2), y0.saturating_sub(2));
    let (x1, y1) = ((x1 + 3).min(W), (y1 + 3).min(H));
    let area = (x1 - x0) * (y1 - y0);
    if area * 100 < W * H * 4 || area * 100 > W * H * 90 {
        return full;
    }
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

fn extract_one(ffmpeg: &Path, video: &Path, out: &Path) -> Result<(usize, Rect), String> {
    let mut child = Command::new(ffmpeg)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(video)
        .args([
            "-an",
            "-vf",
            &format!("fps=2,scale={W}:{H}:flags=area,format=gray"),
            "-f",
            "rawvideo",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut frames = Vec::new();
    loop {
        let mut buf = vec![0u8; W * H];
        match stdout.read_exact(&mut buf) {
            Ok(()) => frames.push(buf),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    child.wait().map_err(|e| e.to_string())?;
    let fg = foreground_box(&frames);
    let mut bytes = Vec::with_capacity(4 + 4 * 5 + frames.len() * VIEWS * COEFS * 4);
    bytes.extend_from_slice(MAGIC);
    for v in [frames.len(), fg.x, fg.y, fg.w, fg.h] {
        bytes.extend_from_slice(&u32::try_from(v).unwrap_or(u32::MAX).to_le_bytes());
    }
    for f in &frames {
        for view in views(f, fg) {
            for c in view {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    std::fs::write(out, bytes).map_err(|e| e.to_string())?;
    Ok((frames.len(), fg))
}

fn find_videos(dir: &Path, map: &mut HashMap<String, PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find_videos(&path, map);
        } else if let Some(name) = path.file_name() {
            map.entry(name.to_string_lossy().into_owned())
                .or_insert(path);
        }
    }
}

fn extract(args: &[String]) -> Result<(), String> {
    let [ffmpeg, dir, names, cache, rest @ ..] = args else {
        return Err("extract <ffmpeg> <video_dir> <names.txt> <cache_dir> [threads]".into());
    };
    let threads: usize = rest.first().and_then(|t| t.parse().ok()).unwrap_or(3);
    let mut videos = HashMap::new();
    find_videos(Path::new(dir), &mut videos);
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let todo: Vec<(String, PathBuf)> = std::fs::read_to_string(names)
        .map_err(|e| e.to_string())?
        .lines()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .filter_map(|n| {
            let found = videos.get(n).map(|p| (n.to_string(), p.clone()));
            if found.is_none() {
                eprintln!("missing video: {n}");
            }
            found
        })
        .filter(|(n, _)| !Path::new(cache).join(format!("{n}.rd2")).exists())
        .collect();
    let queue = Mutex::new(todo.into_iter());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let next = queue.lock().expect("queue").next();
                    let Some((name, path)) = next else { break };
                    let out = Path::new(cache).join(format!("{name}.rd2"));
                    match extract_one(Path::new(ffmpeg), &path, &out) {
                        Ok((n, b)) => {
                            eprintln!("{name}: {n} frames fg {} {} {} {}", b.x, b.y, b.w, b.h);
                        }
                        Err(e) => eprintln!("{name}: error {e}"),
                    }
                }
            });
        }
    });
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    ResFull,
    ResFg,
    PlainFg,
}

impl Variant {
    /// (클립 뷰, 원본 뷰) 비교 조합.
    fn combos(self) -> &'static [(usize, usize)] {
        match self {
            Self::ResFull => &[(0, 0), (0, 1), (1, 0), (0, 2), (2, 0), (3, 0)],
            Self::ResFg | Self::PlainFg => &[(4, 4), (5, 4)],
        }
    }
}

/// 한 파일의 2 fps 뷰별 (해시, 활성 여부).
struct Seq {
    hash: Vec<[u64; VIEWS]>,
    active: Vec<[bool; VIEWS]>,
}

fn load_seq(path: &Path, variant: Variant, window_s: usize, tau: f64) -> Option<Seq> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.get(..4)? != MAGIC {
        return None;
    }
    let n = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let base = 4 + 4 * 5;
    let per = VIEWS * COEFS * 4;
    if bytes.len() < base + n * per {
        return None;
    }
    let coef = |t: usize, v: usize, k: usize| {
        let o = base + t * per + (v * COEFS + k) * 4;
        f64::from(f32::from_le_bytes(
            bytes[o..o + 4].try_into().expect("4 bytes"),
        ))
    };
    let window = window_s * 2;
    let mut seq = Seq {
        hash: vec![[0; VIEWS]; n],
        active: vec![[false; VIEWS]; n],
    };
    for v in 0..VIEWS {
        if variant == Variant::PlainFg {
            for t in 0..n {
                let mut c: [f64; COEFS] = std::array::from_fn(|k| coef(t, v, k));
                let energy: f64 = c[1..].iter().map(|x| x * x).sum();
                let mut sorted = c;
                sorted.sort_unstable_by(f64::total_cmp);
                let median = f64::midpoint(sorted[COEFS / 2 - 1], sorted[COEFS / 2]);
                let mut h = 0u64;
                for (k, x) in c.iter_mut().enumerate() {
                    if *x > median {
                        h |= 1 << k;
                    }
                }
                seq.hash[t][v] = h;
                seq.active[t][v] = energy >= tau;
            }
            continue;
        }
        let mut prefix = vec![[0.0f64; COEFS]; n + 1];
        for t in 0..n {
            for k in 0..COEFS {
                prefix[t + 1][k] = prefix[t][k] + coef(t, v, k);
            }
        }
        for t in 0..n {
            let lo = t.saturating_sub(window);
            let hi = (t + window + 1).min(n);
            #[allow(clippy::cast_precision_loss)]
            let cnt = (hi - lo) as f64;
            let (mut h, mut energy) = (0u64, 0.0);
            for k in 0..COEFS {
                let r = coef(t, v, k) - (prefix[hi][k] - prefix[lo][k]) / cnt;
                if k > 0 {
                    energy += r * r;
                }
                if r > 0.0 {
                    h |= 1 << k;
                }
            }
            seq.hash[t][v] = h;
            seq.active[t][v] = energy >= tau && hi - lo > 1;
        }
    }
    Some(seq)
}

fn dist(variant: Variant, a: &Seq, i: usize, b: &Seq, j: usize) -> Option<u32> {
    variant
        .combos()
        .iter()
        .filter(|&&(va, vb)| a.active[i][va] && b.active[j][vb])
        .map(|&(va, vb)| (a.hash[i][va] ^ b.hash[j][vb]).count_ones())
        .min()
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation
)]
fn pair_metrics(variant: Variant, a: &Seq, b: &Seq, match_d: u32, phase: bool) -> String {
    let (clip, src) = if a.hash.len() <= b.hash.len() {
        (a, b)
    } else {
        (b, a)
    };
    // 클립은 1 fps(짝수 프레임), 원본은 위상 보정이면 2 fps 전부, 아니면 짝수 프레임만.
    let clip_idx: Vec<usize> = (0..clip.hash.len()).step_by(2).collect();
    let src_step = if phase { 1 } else { 2 };
    let src_idx: Vec<usize> = (0..src.hash.len()).step_by(src_step).collect();
    let vote_d = match_d * VOTE_NUM / VOTE_DEN;
    // 시차는 2 fps 프레임 단위(0.5초).
    let mut votes: HashMap<i64, u32> = HashMap::new();
    for &i in &clip_idx {
        for &j in &src_idx {
            if dist(variant, clip, i, src, j).is_some_and(|d| d <= vote_d) {
                *votes.entry(j as i64 - i as i64).or_default() += 1;
            }
        }
    }
    let best = votes
        .keys()
        .map(|&k| {
            let s: u32 = (k - 2..=k + 2)
                .map(|x| votes.get(&x).copied().unwrap_or(0))
                .sum();
            (s, -k.abs(), k)
        })
        .max();
    let head = format!("{}\t{}", clip_idx.len(), src_idx.len());
    let Some((score, _, delta)) = best else {
        return format!("{head}\tNA\t0\t0\tNA\t0\t0\t0");
    };
    // 클립 초마다 +1(일치)·−1(불일치)·0(기권).
    let reach: i64 = if phase { 1 } else { 2 };
    let mut marks = Vec::with_capacity(clip_idx.len());
    let (mut n_on, mut matched_all) = (0usize, 0usize);
    for &i in &clip_idx {
        let mut best_d: Option<u32> = None;
        for dj in -reach..=reach {
            let j = i as i64 + delta + dj;
            if j < 0 || j >= src.hash.len() as i64 || (!phase && j % 2 != 0) {
                continue;
            }
            if let Some(d) = dist(variant, clip, i, src, j as usize) {
                best_d = Some(best_d.map_or(d, |x: u32| x.min(d)));
            }
        }
        let m = match best_d {
            Some(d) if d <= match_d => 1i32,
            Some(_) => -1,
            None => 0,
        };
        if m != 0 {
            n_on += 1;
        }
        if m == 1 {
            matched_all += 1;
        }
        marks.push(m);
    }
    // 최대 부분합 구간.
    let (mut best_net, mut cur, mut cur_start, mut seg) = (0i32, 0i32, 0usize, (0usize, 0usize));
    for (k, &m) in marks.iter().enumerate() {
        if cur <= 0 {
            cur = 0;
            cur_start = k;
        }
        cur += m;
        if cur > best_net {
            best_net = cur;
            seg = (cur_start, k + 1);
        }
    }
    let seg_marks = &marks[seg.0..seg.1];
    let seg_on = seg_marks.iter().filter(|&&m| m != 0).count();
    let seg_match = seg_marks.iter().filter(|&&m| m == 1).count();
    let frac = if n_on == 0 {
        f64::NAN
    } else {
        matched_all as f64 / n_on as f64
    };
    format!(
        "{head}\t{}\t{score}\t{n_on}\t{frac:.3}\t{seg_on}\t{seg_match}\t{best_net}",
        f64::from(delta as i32) / 2.0
    )
}

fn pairs(args: &[String]) -> Result<(), String> {
    let [
        cache,
        pairs_path,
        out_path,
        variant,
        window,
        tau,
        match_d,
        phase,
    ] = args
    else {
        return Err("pairs <cache> <pairs.tsv> <out.tsv> <res_full|res_fg|plain_fg> <window_s> <tau> <match_d> <phase 0|1>".into());
    };
    let variant = match variant.as_str() {
        "res_full" => Variant::ResFull,
        "res_fg" => Variant::ResFg,
        "plain_fg" => Variant::PlainFg,
        _ => return Err("variant".into()),
    };
    let window: usize = window.parse().map_err(|_| "window")?;
    let tau: f64 = tau.parse().map_err(|_| "tau")?;
    let match_d: u32 = match_d.parse().map_err(|_| "match_d")?;
    let phase = phase == "1";
    let mut seqs: HashMap<String, Option<Seq>> = HashMap::new();
    let mut out = String::from(
        "a\tb\tlabel\tn_clip\tn_src\tdelta_s\tvotes\tn_on\tmatch_frac\tseg_on\tseg_match\tseg_net\n",
    );
    let text = std::fs::read_to_string(pairs_path).map_err(|e| e.to_string())?;
    let mut missing = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let cols: Vec<&str> = line.split('\t').collect();
        let [a, b, label, ..] = cols.as_slice() else {
            return Err(format!("bad row {line}"));
        };
        for n in [a, b] {
            seqs.entry((*n).to_string()).or_insert_with(|| {
                load_seq(
                    &Path::new(cache).join(format!("{n}.rd2")),
                    variant,
                    window,
                    tau,
                )
            });
        }
        let (Some(Some(sa)), Some(Some(sb))) = (seqs.get(*a), seqs.get(*b)) else {
            missing += 1;
            continue;
        };
        writeln!(
            out,
            "{a}\t{b}\t{label}\t{}",
            pair_metrics(variant, sa, sb, match_d, phase)
        )
        .map_err(|e| e.to_string())?;
    }
    std::fs::write(out_path, out).map_err(|e| e.to_string())?;
    eprintln!("pairs missing cache: {missing}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("extract") => extract(&args[1..]),
        Some("pairs") => pairs(&args[1..]),
        _ => Err("usage: rhash_probe extract|pairs ...".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
