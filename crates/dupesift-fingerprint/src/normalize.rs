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

fn centered_narrow(w: usize, h: usize, left: usize, right: usize) -> bool {
    left < right
        && left.abs_diff(w - right) <= 1
        && (right - left).saturating_mul(3) <= h.saturating_mul(4)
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
    // Dark content can lose just its top or bottom rows when side bars
    // dilute row means. Require the center alone to fill the entire height.
    if y0 != 0 || y1 != height {
        let (left, right) = cols(0, height);
        // Compare RMS brightness without a square root. A textured row can
        // have a low mean even within the center, unlike a flat black bar.
        let active_edge = |y| {
            (left..right).map(|x| px(x, y).pow(2)).sum::<u64>() > lim * lim * (right - left) as u64
        };
        if left > 0
            && right < width
            && centered_narrow(width, height, left, right)
            && active_edge(0)
            && active_edge(height - 1)
        {
            return (left, 0, right, height);
        }
        if y0 == y1 {
            if left == right {
                return (0, 0, width, height);
            }
            let (top, bottom) = rows(left, right);
            return if top == bottom {
                (0, 0, width, height)
            } else {
                (left, top, right, bottom)
            };
        }
    }
    // Exclude detected horizontal bars from column means: the bars must not
    // turn dark but valid content into an all-bar/empty-width result.
    let (x0, x1) = cols(y0, y1);
    (x0, y0, x1, y1)
}

/// 부분 지문의 막대 범위는 안정된 좌우 여백으로 구간이 바뀔 때까지 프레임의 활성
/// 영역 합집합으로 정한다. 어두운 장면은 가장자리 행·열의 평균이 낮아 프레임 단위 판정이 실제 화면을 막대로
/// 잘라 냈다(합성 코퍼스의 어두운 영화에서 프레임 62%가 잘리고 10%는 화면 16%만 남음). 막대는 파일 내내
/// 밝아지지 않으므로 합집합에서도 계속 잘린다. 전부 막대인(완전히 어두운) 프레임은 합집합에 넣지 않는다.
#[derive(Debug, Default, Clone)]
pub struct BorderTracker {
    /// (너비, 높이, x0, y0, x1, y1)
    active: Option<(usize, usize, usize, usize, usize, usize)>,
    // 연속해서 관측된 더 좁은 좌우 경계와 표본 수.
    pending: Option<(usize, usize, u8)>,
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
        if self.active.is_some_and(|(aw, ah, ..)| (aw, ah) != (w, h)) {
            self.active = None;
            self.pending = None;
        }
        let previous = self.pending.take();
        // 구간 전환은 높이를 채운 4:3 이하 영상만 대상으로 한다. 사방 여백 중
        // 좌우만 자르면 같은 영상의 다른 배치와 화면 비율이 달라진다.
        let pillarbox = bounds.1 == 0 && bounds.3 == h && centered_narrow(w, h, bounds.0, bounds.2);
        let (x0, y0, x1, y1) = match self.active {
            Some((_, _, ax0, ay0, ax1, ay1)) => {
                if no_evidence {
                    (ax0, ay0, ax1, ay1)
                } else if pillarbox && bounds.0 > ax0 && bounds.2 < ax1 {
                    // 한두 프레임의 페이드로는 자르지 않는다. 위아래는 기존 합집합을 유지한다.
                    let count = match previous {
                        Some((left, right, n)) if (left, right) == (bounds.0, bounds.2) => n + 1,
                        _ => 1,
                    };
                    let (left, right) = if count == 3 {
                        (bounds.0, bounds.2)
                    } else {
                        self.pending = Some((bounds.0, bounds.2, count));
                        (ax0, ax1)
                    };
                    (left, ay0.min(bounds.1), right, ay1.max(bounds.3))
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
    fn textured_dim_edge_confirms_height_but_a_flat_bar_does_not() {
        for (bright, expected) in [(80, 18), (0, 32)] {
            let mut tracker = BorderTracker::new();
            tracker.bounds(32, 18, &[150; 576], DEFAULT_BAR_LIMIT);
            let px = frame(32, 18, |x, y| {
                if !(7..25).contains(&x) {
                    0
                } else if y == 0 {
                    if x < 11 { bright } else { 0 }
                } else {
                    60
                }
            });
            for _ in 0..2 {
                assert_eq!(tracker.trim(32, 18, &px, DEFAULT_BAR_LIMIT).0, 32);
            }
            assert_eq!(tracker.trim(32, 18, &px, DEFAULT_BAR_LIMIT).0, expected);
        }
    }

    #[test]
    fn dark_pillarbox_rechecks_height_inside_the_side_bars() {
        for (left, right, top, expected) in
            [(7, 7, 0, 18), (7, 7, 1, 32), (3, 3, 0, 32), (4, 10, 0, 32)]
        {
            let mut tracker = BorderTracker::new();
            let px = frame(32, 18, |x, y| {
                if x < left || x >= 32 - right || y < top || y >= 18 - top {
                    0
                } else if (6..12).contains(&y) {
                    100
                } else {
                    28
                }
            });
            tracker.bounds(32, 18, &[150; 576], DEFAULT_BAR_LIMIT);
            for _ in 0..2 {
                assert_eq!(tracker.trim(32, 18, &px, DEFAULT_BAR_LIMIT).0, 32);
            }
            assert_eq!(tracker.trim(32, 18, &px, DEFAULT_BAR_LIMIT).0, expected);
        }
    }

    #[test]
    fn partial_switch_only_trims_pillarboxed_four_three_or_narrower_content() {
        for (left, top, expected) in [(1, 0, 32), (4, 2, 32), (4, 0, 24)] {
            let mut tracker = BorderTracker::new();
            tracker.bounds(32, 18, &[150; 576], DEFAULT_BAR_LIMIT);
            let px = frame(32, 18, |x, y| {
                if (left..32 - left).contains(&x) && (top..18 - top).contains(&y) {
                    150
                } else {
                    0
                }
            });
            for _ in 0..3 {
                tracker.bounds(32, 18, &px, DEFAULT_BAR_LIMIT);
            }
            assert_eq!(tracker.trim(32, 18, &px, DEFAULT_BAR_LIMIT).0, expected);
        }
    }

    #[test]
    fn stable_off_center_dark_edges_do_not_start_a_segment() {
        let wide = [150; 6400];
        let off_center = frame(640, 10, |x, _| if (46..582).contains(&x) { 150 } else { 0 });
        let mut tracker = BorderTracker::new();
        tracker.bounds(640, 10, &wide, DEFAULT_BAR_LIMIT);
        for _ in 0..5 {
            assert_eq!(
                tracker.bounds(640, 10, &off_center, DEFAULT_BAR_LIMIT),
                (0, 0, 640, 10)
            );
        }
    }

    #[test]
    fn partial_side_bars_need_consecutive_evidence_and_reset_on_resize() {
        let wide = [150; 200];
        let bars = frame(20, 10, |x, _| if (5..15).contains(&x) { 150 } else { 0 });
        let mut tracker = BorderTracker::new();
        let mut width = |w, p: &[u8]| tracker.bounds(w, 10, p, DEFAULT_BAR_LIMIT).2;
        assert_eq!(width(20, &wide), 20);
        assert_eq!(width(20, &bars), 20);
        assert_eq!(width(20, &[0; 200]), 20);
        assert_eq!(width(20, &bars), 20);
        assert_eq!(width(20, &bars), 20);
        assert_eq!(width(20, &bars), 15);
        assert_eq!(width(20, &[0; 200]), 15);
        assert_eq!(width(20, &wide), 20);
        assert_eq!(width(20, &bars), 20);
        assert_eq!(width(10, &[0; 100]), 10);
        assert_eq!(width(20, &wide), 20);
        assert_eq!(width(20, &bars), 20);
        assert_eq!(width(20, &bars), 20);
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
        let (nw, nh, out) = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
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
        let (nw, nh, _) = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (4, 2));
    }

    #[test]
    fn no_bars_is_a_noop_full_copy() {
        let w = 5;
        let h = 5;
        let px = frame(w, h, |x, y| (x + y) as u8 + 50);
        let (nw, nh, out) = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (5, 5));
        assert_eq!(out, px);
    }

    #[test]
    fn entirely_dark_frame_is_kept_whole() {
        let w = 4;
        let h = 4;
        let px = vec![0u8; w * h];
        let (nw, nh, _) = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (4, 4), "no content anchor → keep the frame");
    }

    #[test]
    fn deterministic_same_input_same_crop() {
        let w = 8;
        let h = 4;
        let px = frame(w, h, |x, _| if (2..6).contains(&x) { 120 } else { 5 });
        let a = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        let b = BorderTracker::new().trim(w as u32, h as u32, &px, DEFAULT_BAR_LIMIT);
        assert_eq!(a, b);
    }

    #[test]
    fn zero_dimension_is_safe() {
        let (nw, nh, out) = BorderTracker::new().trim(0, 5, &[], DEFAULT_BAR_LIMIT);
        assert_eq!((nw, nh), (0, 5));
        assert!(out.is_empty());
    }
}
