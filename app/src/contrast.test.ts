import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const css = readFileSync(resolve(here, "tokens.css"), "utf8");

function parseCssVariables(source: string): Map<string, string> {
  const withoutComments = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const variables = new Map<string, string>();
  for (const root of withoutComments.matchAll(/:root\s*\{([\s\S]*?)\}/gi)) {
    for (const declaration of root[1].matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)) {
      variables.set(declaration[1].trim(), declaration[2].trim());
    }
  }
  return variables;
}

const vars = parseCssVariables(css);

/** 16진수 또는 rgb() 색상을 [r, g, b] (0~255)로 변환 */
function parseColorToRgb(color: string): [number, number, number] {
  const c = color.trim().toLowerCase();
  if (c.startsWith("#")) {
    const hex = c.slice(1);
    if (hex.length === 3) {
      return [
        parseInt(hex[0] + hex[0], 16),
        parseInt(hex[1] + hex[1], 16),
        parseInt(hex[2] + hex[2], 16),
      ];
    }
    if (hex.length >= 6) {
      return [
        parseInt(hex.slice(0, 2), 16),
        parseInt(hex.slice(2, 4), 16),
        parseInt(hex.slice(4, 6), 16),
      ];
    }
  }
  const rgbMatch = /rgb\(\s*(\d+)\s+(\d+)\s+(\d+)/.exec(c);
  if (rgbMatch) {
    return [parseInt(rgbMatch[1], 10), parseInt(rgbMatch[2], 10), parseInt(rgbMatch[3], 10)];
  }
  throw new Error(`지원하지 않는 색상 형식: ${color}`);
}

/** WCAG 2.1 상대 휘도 (Relative Luminance) 계산 */
function relativeLuminance([r8, g8, b8]: [number, number, number]): number {
  const srgb = [r8 / 255, g8 / 255, b8 / 255];
  const linear = srgb.map((c) =>
    c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4),
  );
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}

/** WCAG 2.1 명도 대비비 (Contrast Ratio) 계산 */
function contrastRatio(color1: string, color2: string): number {
  const l1 = relativeLuminance(parseColorToRgb(color1));
  const l2 = relativeLuminance(parseColorToRgb(color2));
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

describe("WCAG 2.1 색상 대비 자동 검증 (DESIGN.md 불변식)", () => {
  const darkCanvas = vars.get("--color-canvas")!; // #181818
  const darkCard = vars.get("--color-surface-card")!; // #25272d
  const lightCanvas = vars.get("--color-canvas-light")!; // #ffffff

  it("다크 캔버스 위의 기본 글자(--color-ink)는 12:1 이상의 매우 높은 명도 대비를 갖는다", () => {
    const ink = vars.get("--color-ink")!; // #ffffff
    const ratio = contrastRatio(ink, darkCanvas);
    expect(ratio).toBeGreaterThan(12);
  });

  it("다크 캔버스 위의 빨간 텍스트는 --color-primary 대신 --color-warning-text를 써서 4.5:1 AA를 충족한다", () => {
    const primary = vars.get("--color-primary")!; // #da291c
    const primaryText = vars.get("--color-warning-text")!; // #ff6b5f

    // --color-primary는 다크 배경에서 4.5:1에 미달함을 검증 (DESIGN.md의 경고)
    const badRatio = contrastRatio(primary, darkCanvas);
    expect(badRatio).toBeLessThan(4.5);

    // --color-warning-text는 4.5:1 이상을 충족해야 함
    const goodRatio = contrastRatio(primaryText, darkCanvas);
    expect(goodRatio).toBeGreaterThanOrEqual(4.5);
  });

  it("다크 캔버스 위의 초록 텍스트는 --color-success-text를 써서 4.5:1 AA를 충족한다", () => {
    const successText = vars.get("--color-success-text")!; // #3fbf7f
    const ratio = contrastRatio(successText, darkCanvas);
    expect(ratio).toBeGreaterThanOrEqual(4.5);
  });

  it("다크 카드 표면 위의 텍스트들도 WCAG AA 기준을 만족한다", () => {
    const ink = vars.get("--color-ink")!;
    const primaryText = vars.get("--color-warning-text")!;
    const successText = vars.get("--color-success-text")!;

    expect(contrastRatio(ink, darkCard)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(primaryText, darkCard)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(successText, darkCard)).toBeGreaterThanOrEqual(4.5);
  });

  it("상태 글자 토큰(-text)은 캔버스와 카드·상승 표면 위에서 4.5:1, 포커스·선택 링은 3:1 이상이다", () => {
    const darkElevated = vars.get("--color-canvas-elevated")!;
    for (const state of ["success", "warning", "info"]) {
      const text = vars.get(`--color-${state}-text`)!;
      expect(contrastRatio(text, darkCanvas)).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(text, darkCard)).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(text, darkElevated)).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrastRatio(vars.get("--color-focus-ring")!, darkCard)).toBeGreaterThanOrEqual(3);
    expect(contrastRatio(vars.get("--color-selection-ring")!, darkCard)).toBeGreaterThanOrEqual(3);
    expect(contrastRatio(vars.get("--color-selection-ring")!, darkElevated)).toBeGreaterThanOrEqual(3);
  });

  it("5단 다크 표면 계층(canvas -> canvas-soft -> surface-card -> canvas-elevated -> surface-hover)은 명도가 단조 증가한다", () => {
    const steps = ["canvas", "canvas-soft", "surface-card", "canvas-elevated", "surface-hover"].map(
      (name) => relativeLuminance(parseColorToRgb(vars.get(`--color-${name}`)!)),
    );
    for (let i = 1; i < steps.length; i++) {
      expect(steps[i]).toBeGreaterThan(steps[i - 1]);
    }
  });

  it("separates value, label and metadata luminance on dark cards", () => {
    const colors = ["ink", "body", "muted", "muted-soft"].map(name => vars.get("--color-" + name)!);
    for (let i = 1; i < colors.length; i++) {
      expect(contrastRatio(colors[i - 1], darkCard)).toBeGreaterThan(contrastRatio(colors[i], darkCard));
      expect(contrastRatio(colors[i - 1], colors[i])).toBeGreaterThan(1.2);
    }
  });

  it("보조 글자(--color-muted, --color-muted-soft)도 다크 카드·상승·호버 표면 위에서 4.5:1 AA를 충족한다", () => {
    const darkElevated = vars.get("--color-canvas-elevated")!;
    const darkHover = vars.get("--color-surface-hover")!;
    for (const surface of [darkCard, darkElevated, darkHover]) {
      expect(contrastRatio(vars.get("--color-muted")!, surface)).toBeGreaterThanOrEqual(4.5);
      expect(contrastRatio(vars.get("--color-muted-soft")!, surface)).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("라이트 모드 배경 위의 본문 텍스트(--color-body-on-light)는 4.5:1 AA를 충족한다", () => {
    const textOnLight = vars.get("--color-body-on-light")!; // #181818
    const ratio = contrastRatio(textOnLight, lightCanvas);
    expect(ratio).toBeGreaterThanOrEqual(4.5);
  });

  it("단색 채움 토큰(--color-primary, --color-warning-fill, --color-success-fill) 위의 흰 글자(--color-on-primary)는 4.5:1 AA를 충족한다", () => {
    const onPrimary = vars.get("--color-on-primary")!;
    expect(contrastRatio(onPrimary, vars.get("--color-primary")!)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(onPrimary, vars.get("--color-warning-fill")!)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(onPrimary, vars.get("--color-success-fill")!)).toBeGreaterThanOrEqual(4.5);
  });

  it("비파괴 강조 버튼(.btn--emphasis)의 반전 글자(--color-canvas on --color-ink/hover/active)는 4.5:1 AA를 충족한다", () => {
    expect(contrastRatio(darkCanvas, vars.get("--color-ink")!)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(darkCanvas, vars.get("--color-surface-strong-light")!)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(darkCanvas, vars.get("--color-hairline-on-light")!)).toBeGreaterThanOrEqual(4.5);
  });
});
