// @vitest-environment jsdom
import { fireEvent, render } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import ClusterCard from "#lib/components/ClusterCard.svelte";
import IntroOutroToggleBar from "#lib/components/IntroOutroToggleBar.svelte";
import type { ClusterMember, ContentCluster, TrustLevel } from "#lib/model/types.ts";

function member(
  fileId: number,
  trust: TrustLevel = "EXACT",
  groupId = 1,
  w = 1920,
  h = 1080,
): ClusterMember {
  return {
    fileId,
    path: `/videos/movie_${fileId}.mp4`,
    sizeBytes: fileId * 1024 * 1024,
    width: w,
    height: h,
    durationMs: 60_000,
    bitrateBps: 5_000_000,
    codec: "h264",
    container: "mp4",
    thumbnailUrl: null,
    thumbnailRevision: "r1",
    trust,
    groupId,
  };
}

function sampleCluster(): ContentCluster {
  return {
    clusterId: 101,
    representativeTrust: "EXACT",
    bestFileId: 1,
    members: [member(1, "EXACT", 1), member(2, "EXACT", 1)],
    introOutro: false,
  };
}

/**
 * 컨테이너 내의 모든 대화형 인터랙티브 요소(button, input, select, a)가
 * 스크린 리더와 보조 공학에서 읽을 수 있는 이름(Accessible Name)을 갖추고 있는지 검증한다.
 */
function assertAccessibleNames(container: HTMLElement): void {
  const interactives = container.querySelectorAll<HTMLElement>(
    "button, input, select, textarea, a[href]",
  );

  for (const el of interactives) {
    const ariaLabel = el.getAttribute("aria-label")?.trim();
    const ariaLabelledBy = el.getAttribute("aria-labelledby")?.trim();
    const title = el.getAttribute("title")?.trim();
    const text = el.textContent?.trim();
    const placeholder = el.getAttribute("placeholder")?.trim();
    const alt = el.getAttribute("alt")?.trim();
    const parentLabelText = el.closest("label")?.textContent?.trim();

    const hasName = Boolean(
      ariaLabel ||
        ariaLabelledBy ||
        title ||
        text ||
        placeholder ||
        alt ||
        parentLabelText,
    );

    expect(
      hasName,
      `상호작용 요소 <${el.tagName.toLowerCase()}>에 접근 가능한 이름표(aria-label, title, text 등)가 누락되었습니다: ${el.outerHTML}`,
    ).toBe(true);
  }
}

describe("접근성(A11y) 자동 검사: 상호작용 요소 이름표 누락 방지", () => {
  it("ClusterCard 내의 모든 버튼과 체크박스는 명확한 접근성 라벨을 갖는다", () => {
    const { container } = render(ClusterCard, {
      props: { cluster: sampleCluster() },
    });
    assertAccessibleNames(container);
  });

  it("IntroOutroToggleBar 내의 상호작용 요소는 명확한 라벨을 갖는다", () => {
    const { container } = render(IntroOutroToggleBar, {
      props: { hiddenCount: 5 },
    });
    assertAccessibleNames(container);
  });
});

describe("접근성(A11y) 자동 검사: 핵심 흐름 키보드 조작 검증", () => {
  it("ClusterCard는 키보드 Enter/Space 키로 선택 이벤트를 발생시킬 수 있다", async () => {
    const onselect = vi.fn();
    const { container } = render(ClusterCard, {
      props: { cluster: sampleCluster(), onselect },
    });

    const cardButton = container.querySelector<HTMLButtonElement>("button.card");
    expect(cardButton).not.toBeNull();

    // jsdom does not turn Enter/Space into a click; browsers do that only for native buttons that
    // can take focus, so that is what this checks, then the click the browser would send.
    expect(cardButton!.tagName).toBe("BUTTON");
    expect(cardButton!.disabled).toBe(false);
    expect(cardButton!.tabIndex).toBeGreaterThanOrEqual(0);
    cardButton!.focus();
    expect(document.activeElement).toBe(cardButton);
    await fireEvent.click(cardButton!);
    expect(onselect).toHaveBeenCalledTimes(1);
    expect(onselect).toHaveBeenCalledWith(expect.objectContaining({ clusterId: 101 }));
  });

  it("ClusterCard 체크박스는 키보드로 토글 가능하다", async () => {
    const onchecktoggle = vi.fn();
    const { container } = render(ClusterCard, {
      props: { cluster: sampleCluster(), onchecktoggle },
    });

    const checkbox = container.querySelector<HTMLInputElement>(
      'input[data-testid="cluster-select-checkbox"]',
    );
    expect(checkbox).not.toBeNull();
    // A native checkbox that can take focus toggles on Space in every browser.
    expect(checkbox!.type).toBe("checkbox");
    expect(checkbox!.tabIndex).toBeGreaterThanOrEqual(0);
    checkbox!.focus();
    expect(document.activeElement).toBe(checkbox);

    await fireEvent.click(checkbox!);
    expect(onchecktoggle).toHaveBeenCalledTimes(1);
  });
});
