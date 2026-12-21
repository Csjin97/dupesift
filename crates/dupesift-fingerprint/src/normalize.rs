pub const DEFAULT_BAR_LIMIT: u8 = 24;

fn active_interval(len: usize, is_bar: impl Fn(usize) -> bool) -> (usize, usize) {
    let mut start = 0;
    while start < len && is_bar(start) {
        start += 1;
    }
    let mut end = len;
    while end > start && is_bar(end - 1) {
        end -= 1;
    }
    (start, end)
}

fn active_bounds(
    width: usize,
    height: usize,
    pixels: &[u8],
    limit: u8,
) -> (usize, usize, usize, usize) {
    if width == 0 || height == 0 {
        return (0, 0, width, height);
    }
    let px =
        |x: usize, y: usize| -> u64 { u64::from(pixels.get(y * width + x).copied().unwrap_or(0)) };
    let lim = u64::from(limit);
    let rows = |x0: usize, x1: usize| {
        active_interval(height, |y| {
            (x0..x1).map(|x| px(x, y)).sum::<u64>() <= lim * (x1 - x0) as u64
        })
    };
    let cols = |y0: usize, y1: usize| {
        active_interval(width, |x| {
            (y0..y1).map(|y| px(x, y)).sum::<u64>() <= lim * (y1 - y0) as u64
        })
    };
    let (y0, y1) = rows(0, width);
    if y0 == y1 {
        // A dark pillarbox can dilute every row. Try the transposed anchor before
        // treating the frame as black; never infer content if both axes are dark.
        let (x0, x1) = cols(0, height);
        if x0 == x1 {
            return (0, 0, width, height);
        }
        let (y0, y1) = rows(x0, x1);
        return if y0 == y1 {
            (0, 0, width, height)
        } else {
            (x0, y0, x1, y1)
        };
    }
    // Exclude detected horizontal bars from column means: the bars must not
    // turn dark but valid content into an all-bar/empty-width result.
    let (x0, x1) = cols(y0, y1);
    (x0, y0, x1, y1)
}

#[allow(clippy::cast_possible_truncation)]
#[must_use]
pub fn trim_uniform_borders(
    width: u32,
    height: u32,
    pixels: &[u8],
    limit: u8,
) -> (u32, u32, Vec<u8>) {
    let w = width as usize;
    let h = height as usize;
    let (x0, y0, x1, y1) = active_bounds(w, h, pixels, limit);
    let nw = x1 - x0;
    let nh = y1 - y0;
    if nw == 0 || nh == 0 || (nw == w && nh == h) {
        return (
            width,
            height,
            pixels.get(..w * h).unwrap_or(pixels).to_vec(),
        );
    }
    let mut out = Vec::with_capacity(nw * nh);
    for y in y0..y1 {
        let base = y * w;
        for x in x0..x1 {
            out.push(pixels.get(base + x).copied().unwrap_or(0));
        }
    }
    (nw as u32, nh as u32, out)
}

/// 한 파일 안에서 막대(레터박스·필러박스) 범위를 프레임마다 따로 정하지 않고, 지금까지 본 프레임의 활성
/// 영역 합집합으로 정한다. 어두운 장면은 가장자리 행·열의 평균이 낮아 프레임 단위 판정이 실제 화면을 막대로
/// 잘라 냈다(합성 코퍼스의 어두운 영화에서 프레임 62%가 잘리고 10%는 화면 16%만 남음). 막대는 파일 내내
/// 밝아지지 않으므로 합집합에서도 계속 잘린다. 전부 막대인(완전히 어두운) 프레임은 합집합에 넣지 않는다.
#[derive(Debug, Default, Clone)]
pub struct BorderTracker {
    /// (너비, 높이, x0, y0, x1, y1)
    active: Option<(usize, usize, usize, usize, usize, usize)>,
}

impl BorderTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 프레임을 합집합 범위로 잘라 (너비, 높이, 픽셀)을 돌려준다.
    pub fn trim(
        &mut self,
        width: u32,
        height: u32,
        pixels: &[u8],
        limit: u8,
    ) -> (u32, u32, Vec<u8>) {
        let bounds = self.bounds(width, height, pixels, limit);
        crop(width as usize, height as usize, pixels, bounds)
    }

    /// `trim`의 범위 `(x0, y0, x1, y1)`만 정한다(같은 상태 갱신, 복사 없음). 자르지 않는 프레임은
    /// 프레임 전체다.
    pub fn bounds(
        &mut self,
        width: u32,
        height: u32,
        pixels: &[u8],
        limit: u8,
    ) -> (usize, usize, usize, usize) {
        let w = width as usize;
        let h = height as usize;
        let bounds = active_bounds(w, h, pixels, limit);
        let all_bar = bounds == (0, 0, w, h) && h > 0 && is_all_bar(w, h, pixels, limit);
        // A dark scene lit on one side has a narrow, lopsided active area. Only frames whose bars look
        // like a letterbox, pillarbox or windowbox (or none) say where the bars are; others carry no bar evidence,
        // like an all-dark frame. Otherwise a clip that starts after black filler would take its first
        // dark scene as the bar box and crop the whole clip (synthetic `black_pad_ED_1024`: 28 missed
        // Clip pairs that `bars_pad_ED_1024` found).
        let no_evidence = all_bar || !is_bar_shaped(w, h, bounds);
        let (x0, y0, x1, y1) = match self.active {
            Some((aw, ah, ax0, ay0, ax1, ay1)) if aw == w && ah == h => {
                if no_evidence {
                    (ax0, ay0, ax1, ay1)
                } else {
                    (
                        ax0.min(bounds.0),
                        ay0.min(bounds.1),
                        ax1.max(bounds.2),
                        ay1.max(bounds.3),
                    )
                }
            }
            // 첫 프레임이거나 해상도가 바뀜: 이 프레임의 범위에서 다시 시작한다. 막대 근거가 없는 첫
            // 프레임(완전히 어둡거나 막대 모양이 아님)은 아직 기준이 없으므로 자르지 않는다.
            _ if no_evidence => return (0, 0, w, h),
            _ => bounds,
        };
        self.active = Some((w, h, x0, y0, x1, y1));
        if x1 == x0 || y1 == y0 {
            // `crop`도 빈 범위는 프레임 전체로 둔다.
            return (0, 0, w, h);
        }
        (x0, y0, x1, y1)
    }
}

/// Bars are about equal on both sides of each axis: a letterbox, pillarbox or windowbox, or no bars.
/// Real encodes leave a stray dark row or column (a 1-pixel edge beside a pillarbox), so each axis only
/// has to balance, not span the frame. A dark scene lit on one side is lopsided and gives no evidence.
fn is_bar_shaped(
    width: usize,
    height: usize,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> bool {
    let balanced = |near: usize, far: usize, len: usize| near.abs_diff(far) <= (len / 25).max(2);
    balanced(x0, width - x1, width) && balanced(y0, height - y1, height)
}

fn is_all_bar(width: usize, height: usize, pixels: &[u8], limit: u8) -> bool {
    let lim = u64::from(limit);
    (0..height).all(|y| {
        (0..width)
            .map(|x| u64::from(pixels.get(y * width + x).copied().unwrap_or(0)))
            .sum::<u64>()
            <= lim * width as u64
    })
}

#[allow(clippy::cast_possible_truncation)]
fn crop(
    w: usize,
    h: usize,
    pixels: &[u8],
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> (u32, u32, Vec<u8>) {
    let nw = x1 - x0;
    let nh = y1 - y0;
    if nw == 0 || nh == 0 || (nw == w && nh == h) {
        return (
            w as u32,
            h as u32,
            pixels.get(..w * h).unwrap_or(pixels).to_vec(),
        );
    }
    let mut out = Vec::with_capacity(nw * nh);
    for y in y0..y1 {
        let base = y * w;
        for x in x0..x1 {
            out.push(pixels.get(base + x).copied().unwrap_or(0));
        }
    }
    (nw as u32, nh as u32, out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::cast_possible_truncation)]
    use super::*;

    fn frame(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                v.push(f(x, y));
            }
        }
        v
    }

    #[test]
    fn tracker_keeps_dark_edges_once_a_bright_frame_shows_them() {
        let (w, h) = (10, 4);
        let bright = frame(w, h, |_, _| 150);
        // 왼쪽 절반이 어두운 장면: 프레임 단위 판정이면 왼쪽 열을 막대로 잘라 낸다.
        let dark_left = frame(w, h, |x, _| if x < 5 { 5 } else { 150 });
        let mut tracker = BorderTracker::new();
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &bright, DEFAULT_BAR_LIMIT)
                .0,
            10
        );
        let (nw, nh, _) = tracker.trim(w as u32, h as u32, &dark_left, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (10, 4), "dark scene edges are content, not bars");
    }

    /// Black filler then a dark scene lit only in one corner: that corner is not a bar box, so nothing is
    /// cropped until a bar-shaped frame appears.
    #[test]
    fn dark_lopsided_scene_after_black_filler_is_not_taken_as_the_bar_box() {
        let (w, h) = (20, 12);
        let black = frame(w, h, |_, _| 0);
        let lit_corner = frame(w, h, |x, y| {
            if (9..17).contains(&x) && (2..7).contains(&y) {
                160
            } else {
                3
            }
        });
        let bright = frame(w, h, |_, _| 150);
        let mut tracker = BorderTracker::new();
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &black, DEFAULT_BAR_LIMIT)
                .0,
            20
        );
        let (nw, nh, _) = tracker.trim(w as u32, h as u32, &lit_corner, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (20, 12), "a lopsided dark scene is not cropped");
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &bright, DEFAULT_BAR_LIMIT)
                .0,
            20
        );
        let (nw, nh, _) = tracker.trim(w as u32, h as u32, &lit_corner, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (20, 12));
    }

    /// A letterboxed film keeps its crop through a dark lopsided scene, and that scene does not shrink or
    /// widen the bars.
    #[test]
    fn letterbox_survives_a_dark_lopsided_scene() {
        let (w, h) = (20, 12);
        let letterbox = frame(w, h, |_, y| if (2..10).contains(&y) { 170 } else { 0 });
        let dark = frame(w, h, |x, y| {
            if (2..10).contains(&y) && x < 6 {
                120
            } else {
                2
            }
        });
        let mut tracker = BorderTracker::new();
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &letterbox, DEFAULT_BAR_LIMIT)
                .1,
            8
        );
        let (nw, nh, _) = tracker.trim(w as u32, h as u32, &dark, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (20, 8));
    }

    #[test]
    fn bar_shape_accepts_balanced_bars_and_rejects_lopsided_dark_scenes() {
        assert!(is_bar_shaped(640, 360, (0, 0, 640, 360)));
        assert!(
            is_bar_shaped(640, 360, (0, 45, 640, 314)),
            "letterbox off by one row"
        );
        assert!(is_bar_shaped(640, 360, (80, 0, 560, 360)));
        assert!(
            !is_bar_shaped(640, 360, (271, 56, 540, 190)),
            "lit region of a dark scene"
        );
        assert!(!is_bar_shaped(640, 360, (156, 172, 289, 360)));
        assert!(
            !is_bar_shaped(640, 360, (0, 10, 640, 300)),
            "unbalanced top and bottom"
        );
        assert!(is_bar_shaped(640, 360, (80, 45, 560, 314)), "windowbox");
        assert!(
            is_bar_shaped(640, 314, (45, 1, 597, 313)),
            "pillarbox with a 1-pixel dark edge row (VCSL games clip)"
        );
    }

    #[test]
    fn tracker_keeps_trimming_constant_letterbox_and_skips_black_frames() {
        let (w, h) = (4, 6);
        let letterbox = frame(w, h, |_, y| if (1..5).contains(&y) { 180 } else { 0 });
        let black = frame(w, h, |_, _| 0);
        let mut tracker = BorderTracker::new();
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &black, DEFAULT_BAR_LIMIT)
                .1,
            6,
            "a black first frame has no reference and is kept whole",
        );
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &letterbox, DEFAULT_BAR_LIMIT)
                .1,
            4
        );
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &black, DEFAULT_BAR_LIMIT)
                .1,
            4,
            "a black frame does not widen the letterbox bounds",
        );
        assert_eq!(
            tracker
                .trim(w as u32, h as u32, &letterbox, DEFAULT_BAR_LIMIT)
                .1,
            4
        );
    }

    #[test]
    fn trims_pillarbox_to_centered_content() {
        let w = 10;
        let h = 4;
        let px = frame(w, h, |x, _| if (3..7).contains(&x) { 200 } else { 0 });
        let (nw, nh, out) = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (4, 4), "kept only the 4-wide content band");
        assert!(
            out.iter().all(|&p| p == 200),
            "content preserved, bars gone"
        );
    }

    #[test]
    fn letterbox60_dark_content_keeps_columns_inside_detected_rows() {
        let (w, h) = (640, 360);
        for bar in [40, 60] {
            let px = frame(
                w,
                h,
                |_, y| if (bar..h - bar).contains(&y) { 32 } else { 0 },
            );
            let expected = (w as u32, (h - 2 * bar) as u32);
            let (width, height, _) =
                trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
            assert_eq!(
                (width, height),
                expected,
                "bar={bar}: active rows must not be diluted by the bars"
            );
            let mut tracker = BorderTracker::new();
            let (width, height, _) = tracker.trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
            assert_eq!(
                (width, height),
                expected,
                "bar={bar}: first dark scene must anchor the box"
            );
        }
    }

    #[test]
    fn textured_dark_start_boxes_and_transposed_pillarbox_are_detected() {
        for (w, h, x0, y0, x1, y1, light) in [
            (64, 36, 0, 6, 64, 30, 32),
            (36, 64, 6, 0, 30, 64, 32),
            (64, 36, 8, 6, 56, 30, 80),
        ] {
            let pixels = |brightness| {
                frame(w, h, |x, y| {
                    if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                        brightness + ((x + y) % 4) as u8
                    } else {
                        0
                    }
                })
            };
            let dark = pixels(light);
            let bright = pixels(180);
            let mut tracker = BorderTracker::new();
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &dark, DEFAULT_BAR_LIMIT),
                (x0, y0, x1, y1)
            );
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &bright, DEFAULT_BAR_LIMIT),
                (x0, y0, x1, y1)
            );
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &dark, DEFAULT_BAR_LIMIT),
                (x0, y0, x1, y1)
            );
            let black = vec![0; w * h];
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &black, DEFAULT_BAR_LIMIT),
                (x0, y0, x1, y1)
            );
            let full = frame(w, h, |x, y| 100 + ((x + y) % 4) as u8);
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &full, DEFAULT_BAR_LIMIT),
                (0, 0, w, h)
            );
            assert_eq!(
                tracker.bounds(w as u32, h as u32, &dark, DEFAULT_BAR_LIMIT),
                (0, 0, w, h),
                "union must never shrink"
            );
            assert_eq!(
                BorderTracker::new().bounds(w as u32, h as u32, &black, DEFAULT_BAR_LIMIT),
                (0, 0, w, h)
            );
        }
    }

    #[test]
    fn trims_letterbox_top_and_bottom() {
        let w = 4;
        let h = 4;
        let px = frame(w, h, |_, y| if (1..3).contains(&y) { 180 } else { 10 });
        let (nw, nh, _) = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (4, 2));
    }

    #[test]
    fn no_bars_is_a_noop_full_copy() {
        let w = 5;
        let h = 5;
        let px = frame(w, h, |x, y| (x + y) as u8 + 50);
        let (nw, nh, out) = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (5, 5));
        assert_eq!(out, px);
    }

    #[test]
    fn entirely_dark_frame_is_kept_whole() {
        let w = 4;
        let h = 4;
        let px = vec![0u8; w * h];
        let (nw, nh, _) = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (4, 4), "no content anchor → keep the frame");
    }

    #[test]
    fn deterministic_same_input_same_crop() {
        let w = 8;
        let h = 4;
        let px = frame(w, h, |x, _| if (2..6).contains(&x) { 120 } else { 5 });
        let a = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        let b = trim_uniform_borders(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!(a, b);
    }

    #[test]
    fn zero_dimension_is_safe() {
        let (nw, nh, out) = trim_uniform_borders(0, 5, &[], DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (0, 5));
        assert!(out.is_empty());
    }
}
