// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import ClusterCard from "./ClusterCard.svelte";
import { trustLabel } from "#lib/model/format.ts";
import type { ClusterMember, ContentCluster } from "#lib/model/types.ts";
import type { TrustLevel } from "#lib/model/types.ts";

function member(
  fileId: number,
  trust: TrustLevel,
  groupId: number,
  w = 1920,
  h = 1080,
): ClusterMember {
  return {
    fileId,
    path: `/v/${fileId}.mp4`,
    sizeBytes: fileId * 1024 * 1024,
    width: w,
    height: h,
    durationMs: 60_000,
    bitrateBps: 5_000_000,
    codec: "h264",
    container: "mp4",
    thumbnailUrl: `data:image/svg+xml;utf8,<svg/>`,
    thumbnailRevision: "r1",
    trust,
    groupId,
  };
}

const mixed: ContentCluster = {
  clusterId: 1,
  representativeTrust: "EXACT",
  bestFileId: 1,
  members: [
    member(1, "EXACT", 10, 3840, 2160),
    member(2, "EXACT", 10, 1920, 1080),
    member(3, "VERY_LIKELY", 11, 1280, 720),
  ],
};

describe("ClusterCard render", () => {
  it("prioritizes a pair requiring review in a mixed cluster", () => {
    render(ClusterCard, { props: { cluster: { ...mixed, learnedGrades: [
      { fileA: 1, fileB: 2, grade: "CONFIRMED" },
      { fileA: 2, fileB: 3, grade: "NEEDS_REVIEW" },
    ] } } });
    expect(screen.getByText("심층 분석 · 검토 필요")).toBeVisible();
    expect(screen.queryByText("심층 분석 일치")).toBeNull();
  });
  it("shows one learned badge: the grade replaces 'found by' on a graded learned-only group", () => {
    const learnedOnly = { ...mixed, origin: "learned" as const };
    const graded = render(ClusterCard, { props: { cluster: { ...learnedOnly, learnedGrades: [
      { fileA: 1, fileB: 2, grade: "CONFIRMED" as const },
    ] } } });
    expect(screen.getByTestId("cluster-learned-grade")).toHaveAttribute("data-grade", "CONFIRMED");
    expect(screen.queryByTestId("cluster-learned-badge")).toBeNull();
    graded.unmount();

    render(ClusterCard, { props: { cluster: learnedOnly } });
    expect(screen.getByTestId("cluster-learned-badge")).toBeVisible();
    expect(screen.queryByTestId("cluster-learned-grade")).toBeNull();
  });
  it("빈 멤버 목록에서도 width 오류 없이 갱신 상태를 표시한다", () => {
    render(ClusterCard, {
      props: {
        cluster: {
          clusterId: 99,
          representativeTrust: "EXACT",
          bestFileId: null,
          members: [],
        },
      },
    });
    expect(screen.getByText("파일 정보 갱신 중")).toBeInTheDocument();
  });

  it("shows a badge for EVERY distinct member trust level simultaneously", () => {
    render(ClusterCard, { props: { cluster: mixed } });
    expect(screen.getByText(trustLabel("EXACT"))).toBeInTheDocument();
    expect(screen.getByText(trustLabel("VERY_LIKELY"))).toBeInTheDocument();
    expect(screen.queryByText(trustLabel("POSSIBLE"))).not.toBeInTheDocument();
  });

  it("renders file count and reclaimable size", () => {
    render(ClusterCard, { props: { cluster: mixed } });
    expect(screen.getByText("3개 파일")).toBeInTheDocument();
    expect(screen.getByText(/최대 5\.0 MB 정리/)).toBeInTheDocument();
  });

  it("renders one thumbnail per member (capped at four)", () => {
    const { container } = render(ClusterCard, { props: { cluster: mixed } });
    expect(container.querySelectorAll("img.thumb__img")).toHaveLength(3);
    const card = screen.getByRole("button", { name: /1\.mp4/ });
    expect(card).not.toHaveAttribute("aria-label");
  });

  it("fires onselect with the cluster on click", async () => {
    const onselect = vi.fn();
    render(ClusterCard, { props: { cluster: mixed, onselect } });
    await fireEvent.click(screen.getByRole("button"));
    expect(onselect).toHaveBeenCalledWith(mixed);
  });

  it("shows a single badge for a uniform POSSIBLE cluster", () => {
    const clip: ContentCluster = {
      clusterId: 5,
      representativeTrust: "POSSIBLE",
      bestFileId: null,
      members: [member(5, "POSSIBLE", 20), member(6, "POSSIBLE", 20)],
    };
    render(ClusterCard, { props: { cluster: clip } });
    expect(screen.getByText(trustLabel("POSSIBLE"))).toBeInTheDocument();
    expect(screen.queryByText(trustLabel("EXACT"))).not.toBeInTheDocument();
    // 부분 겹침만 있으면 서로 다른 영상이라 정리 가능한 용량처럼 보이지 않게 한다.
    expect(screen.getByText("부분 겹침 · 직접 비교 필요")).toBeInTheDocument();
    expect(screen.queryByText(/정리$/)).not.toBeInTheDocument();
  });
});

describe("ClusterCard intro/outro suspicion badge", () => {
  function possibleCluster(introOutro?: boolean): ContentCluster {
    return {
      clusterId: 7,
      representativeTrust: "POSSIBLE",
      bestFileId: null,
      members: [member(7, "POSSIBLE", 30), member(8, "POSSIBLE", 30)],
      introOutro,
    };
  }

  it("shows the badge when introOutro is true", () => {
    render(ClusterCard, { props: { cluster: possibleCluster(true) } });
    expect(screen.getByText("인트로/아웃트로 의심")).toBeInTheDocument();
  });

  it("does not show the badge when introOutro is false", () => {
    render(ClusterCard, { props: { cluster: possibleCluster(false) } });
    expect(screen.queryByText("인트로/아웃트로 의심")).not.toBeInTheDocument();
  });

  it("does not show the badge when introOutro is undefined (older daemon/mock)", () => {
    render(ClusterCard, { props: { cluster: possibleCluster() } });
    expect(screen.queryByText("인트로/아웃트로 의심")).not.toBeInTheDocument();
  });

  it("exposes full subtitle text on .card__sub title attribute for narrow truncation", () => {
    const { container } = render(ClusterCard, { props: { cluster: possibleCluster(false) } });
    const sub = container.querySelector<HTMLElement>(".card__sub");
    expect(sub?.getAttribute("title")).toBe("부분 겹침 · 직접 비교 필요");
  });

  it("exposes full badge labels via title attributes when narrow cards truncate badges", () => {
    const { container } = render(ClusterCard, {
      props: {
        cluster: {
          ...mixed,
          introOutro: true,
          learnedGrades: [{ fileA: 1, fileB: 2, grade: "NEEDS_REVIEW" }],
        },
      },
    });
    expect(screen.getByTestId("cluster-learned-grade")).toHaveAttribute("title", "심층 분석 · 검토 필요");
    expect(screen.getByTestId("cluster-intro-outro-badge")).toHaveAttribute("title", "인트로/아웃트로 의심");
    const trustBadges = Array.from(container.querySelectorAll<HTMLElement>(".card__badges .badge:not(.badge--learned)"));
    expect(trustBadges.length).toBeGreaterThan(0);
    for (const badge of trustBadges) {
      expect(badge.getAttribute("title")).toBeTruthy();
    }
  });

  it("U-M-08: does not nest block <div> elements inside the card <button>", () => {
    const { container } = render(ClusterCard, { props: { cluster: possibleCluster(false) } });
    const btn = container.querySelector("button.card");
    expect(btn).not.toBeNull();
    expect(btn?.querySelector("div")).toBeNull();
  });
});
