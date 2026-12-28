// @vitest-environment jsdom
import { fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { tick } from "svelte";
import CompareView from "./CompareView.svelte";
import type {
  ClipOverlap,
  ComparisonFramePair,
  CrossGroupConflict,
  DuplicateGroup,
  FileEntry,
} from "#lib/model/types.ts";

vi.mock("#lib/stores/errorStore.svelte.ts", () => ({
  errorStore: {
    reportError: vi.fn(),
    dismiss: vi.fn(),
    dismissAll: vi.fn(),
    errors: [],
  },
}));
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { introOutroVisibilityStore } from "#lib/stores/introOutroVisibilityStore.svelte.ts";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import * as settingsModule from "#lib/data/settings.ts";
import { defaultSettings } from "#lib/data/settings.ts";

beforeEach(() => {
  introOutroVisibilityStore.set(false);
  localStorage.clear();
  settingsStore.reset();
});

function file(fileId: number, w: number, h: number, size: number): FileEntry {
  return {
    fileId,
    path: `/v/${fileId}.mp4`,
    sizeBytes: size,
    width: w,
    height: h,
    durationMs: 60_000,
    bitrateBps: 5_000_000,
    codec: "h264",
    container: "mp4",
    thumbnailUrl: null,
    thumbnailRevision: "r1",
  };
}

const group: DuplicateGroup = {
  groupId: 42,
  trust: "VERY_LIKELY",
  bestFileId: 1,
  bestByMode: {
    archival: 1,
    space_saving: 1,
    max_quality: 1,
    min_size: 3,
    compatible: 1,
    max_resolution: 1,
  },
  reasonByMode: {
    archival: "pixels",
    space_saving: "pixels",
    max_quality: "pixels",
    min_size: "size",
    compatible: "pixels",
    max_resolution: "pixels",
  },
  members: [
    file(1, 3840, 2160, 4_000_000),
    file(2, 1920, 1080, 2_000_000),
    file(3, 1280, 720, 1_000_000),
  ],
};

const noop = (): void => {};

function evidencePair(rightId = 2, rightTimestamp = 7000): ComparisonFramePair {
  return {
    left: { fileId: 1, timestampMs: 2000, thumbnailRevision: "left-scene" },
    right: { fileId: rightId, timestampMs: rightTimestamp, thumbnailRevision: `right-${rightId}` },
    kind: "scene_match",
    segments: [
      {
        leftStartMs: 2000,
        leftEndMs: 22_000,
        rightStartMs: rightTimestamp,
        rightEndMs: rightTimestamp + 20_000,
        matchedScenes: 5,
        totalScenes: 6,
        introOutro: false,
      },
      {
        leftStartMs: 36_000,
        leftEndMs: 52_000,
        rightStartMs: rightTimestamp + 28_000,
        rightEndMs: rightTimestamp + 44_000,
        matchedScenes: 4,
        totalScenes: 4,
        introOutro: false,
      },
    ],
    summary: {
      pictureSource: "phash",
      matchedScenes: 9,
      totalScenes: 10,
      audioStatus: "confirmed",
      audioSimilarityX1000: 910,
      continuity: "fragmented",
      maxGapMs: 14_000,
      staticBackgroundCaution: false,
    },
    differingScenes: [],
  };
}

describe("matched frame comparison", () => {
  it("shows the selected pair grade and stored learned scene counts", async () => {
    const fetchComparisonEvidence = vi.fn(async (): Promise<ComparisonFramePair> => ({
      ...evidencePair(), kind: "learned_alignment",
      alignment: { leftEndMs: 5000, rightEndMs: 10000, matchedScenes: 3, clipScenes: 4 },
    }));
    render(CompareView, { props: { group: { ...group, learnedGrades: [{ fileA: 1, fileB: 2, grade: "NEEDS_REVIEW" }] }, onclose: noop, onexecute: okExecute, fetchComparisonEvidence } });
    expect(screen.getByText("심층 분석 · 검토 필요")).toBeVisible();
    expect(await screen.findByText(/클립 장면 4개 중 3개 일치/)).toBeVisible();
  });
  it.each([false, true])("does not request evidence for exact duplicates (cluster: %s)", async (withCluster) => {
    const fetchComparisonEvidence = vi.fn(async () => null);
    const cluster = withCluster ? { clusterId: 42, representativeTrust: "EXACT" as const, bestFileId: 1, members: group.members.map((member) => ({ ...member, groupId: 42, trust: "EXACT" as const })), reviewStatus: "UNREVIEWED" as const } : null;
    render(CompareView, { props: { group: { ...group, trust: "EXACT" }, cluster, onclose: noop, onexecute: okExecute, fetchComparisonEvidence } });
    await tick();
    expect(fetchComparisonEvidence).not.toHaveBeenCalled();
    expect(screen.getByTestId("comparison-evidence")).toHaveTextContent("내용이 완전히 같은 파일입니다.");
  });

  it.each([false, true])("still requests evidence for a mixed exact-representative cluster (all members exact: %s)", async (allExact) => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    const cluster = { clusterId: 42, representativeTrust: "EXACT" as const, bestFileId: 1,
      members: group.members.map((member) => ({ ...member, groupId: member.fileId === 1 ? 41 : 42, trust: member.fileId === 1 || allExact ? "EXACT" as const : "VERY_LIKELY" as const })), reviewStatus: "UNREVIEWED" as const };
    render(CompareView, { props: { group: { ...group, trust: "EXACT" }, cluster, onclose: noop, onexecute: okExecute, fetchComparisonEvidence } });
    await waitFor(() => expect(fetchComparisonEvidence).toHaveBeenCalledWith(1, 2, expect.any(AbortSignal)));
    expect(screen.getByTestId("comparison-evidence")).not.toHaveTextContent("내용이 완전히 같은 파일입니다.");
  });

  it("keeps a neutral pair placeholder until evidence resolves", async () => {
    const fetchComparisonEvidence = vi.fn(() => new Promise<ComparisonFramePair | null>(() => {}));
    const fetchThumbnail = vi.fn(async () => null);
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail } });
    await tick();
    const panel = screen.getByTestId("comparison-evidence");
    expect(panel).not.toHaveTextContent("대표 이미지");
    expect(panel.querySelector("img")).toBeNull();
    expect(panel.querySelectorAll(".evidence__placeholder")).toHaveLength(2);
  });
  it("can retry the same evidence pair after an image fails without substituting a representative", async () => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    const fetchThumbnail = vi.fn(async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) => `/api/thumbnail/${id}?timestamp_ms=${timestamp}`);
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail } });
    const right = screen.getByTestId("comparison-frame-right");
    await waitFor(() => expect(right.querySelector("img")?.getAttribute("src")).toContain("timestamp_ms=7000"));
    await fireEvent.error(right.querySelector("img")!);
    await waitFor(() => expect(right.querySelector("img")).toBeNull());
    expect(right).toHaveTextContent("장면 이미지를 불러오지 못했습니다.");
    await fireEvent.click(screen.getByRole("button", { name: "다시 시도" }));
    await waitFor(() => expect(fetchComparisonEvidence).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(right.querySelector("img")?.getAttribute("src")).toContain("timestamp_ms=7000"));
    expect(right).not.toHaveTextContent("대표 이미지");
  });

  it("requests the best copy and selected member, then updates both timestamp URLs", async () => {
    const fetchComparisonEvidence = vi.fn(async (_left: number, right: number) => evidencePair(right));
    const fetchThumbnail = vi.fn(async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) => `/api/thumbnail/${id}?timestamp_ms=${timestamp}`);
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail } });
    await waitFor(() => expect(screen.getByTestId("comparison-frame-right").querySelector("img")?.getAttribute("src")).toContain("/2?timestamp_ms=7000"));
    expect(screen.getAllByTestId("representative-thumbnail-label")).toHaveLength(group.members.length);
    expect(fetchComparisonEvidence).toHaveBeenCalledWith(1, 2, expect.any(AbortSignal));
    expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:02.000");
    await fireEvent.click(screen.getByRole("button", { name: /3\.mp4.*기준|3\.mp4.*초점|3\.mp4.*비교/ }));
    await waitFor(() => expect(screen.getByTestId("comparison-frame-right").querySelector("img")?.getAttribute("src")).toContain("/3?timestamp_ms=7000"));
  });

  it("aborts and ignores a late response after the member changes", async () => {
    let resolveOld!: (value: ComparisonFramePair) => void;
    let oldSignal: AbortSignal | undefined;
    const fetchComparisonEvidence = vi.fn((_left: number, right: number, signal?: AbortSignal) => {
      if (right === 2) { oldSignal = signal; return new Promise<ComparisonFramePair>((resolve) => { resolveOld = resolve; }); }
      return Promise.resolve(evidencePair(3, 9000));
    });
    const fetchThumbnail = vi.fn(async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) => `/api/thumbnail/${id}?timestamp_ms=${timestamp}`);
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail } });
    await waitFor(() => expect(fetchComparisonEvidence).toHaveBeenCalledTimes(1));
    await fireEvent.click(screen.getByRole("button", { name: /3\.mp4.*기준|3\.mp4.*초점|3\.mp4.*비교/ }));
    await waitFor(() => expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:09.000"));
    expect(oldSignal?.aborted).toBe(true);
    resolveOld(evidencePair());
    await Promise.resolve();
    await tick();
    expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:09.000");
  });

  it("labels no evidence and errors separately from representative images and permits retry", async () => {
    const fetchComparisonEvidence = vi.fn().mockResolvedValueOnce(null).mockRejectedValueOnce(new Error("synthetic failure")).mockResolvedValueOnce(evidencePair());
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence } });
    await waitFor(() => expect(screen.getByText("일치 장면 근거 없음")).toBeInTheDocument());
    expect(within(screen.getByTestId("comparison-evidence")).getAllByText("대표 이미지")).toHaveLength(2);
    await fireEvent.click(screen.getByRole("button", { name: "다시 시도" }));
    await waitFor(() => expect(screen.getByText("일치 장면을 불러오지 못했습니다.")).toBeInTheDocument());
    await fireEvent.click(screen.getByRole("button", { name: "다시 시도" }));
    await waitFor(() => expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:02.000"));
  });

  it("still displays comparison evidence when server bestFileId is null (e.g. POSSIBLE cluster)", async () => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    const possibleGroup: DuplicateGroup = {
      groupId: 77,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [
        file(1, 1920, 1080, 4_000_000),
        file(2, 1280, 720, 1_000_000),
      ],
    };
    render(CompareView, {
      props: { group: possibleGroup, onclose: noop, onexecute: okExecute, fetchComparisonEvidence },
    });
    await waitFor(() => expect(fetchComparisonEvidence).toHaveBeenCalledWith(1, 2, expect.any(AbortSignal)));
    expect(screen.getByTestId("comparison-evidence")).toBeVisible();
    expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:02.000");
    expect(screen.queryByTestId("keep-reason")).toBeNull();
  });

  it("jumps to matched segments and scrubs both thumbnails in sync", async () => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    const fetchThumbnail = vi.fn(
      async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) =>
        `/api/thumbnail/${id}?timestamp_ms=${timestamp}`,
    );
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByTestId("compare-timeline")).toBeVisible());
    expect(screen.getByTestId("evidence-fact-audio")).toHaveTextContent("91%");
    expect(screen.getByTestId("evidence-fact-keep")).toHaveTextContent("해상도가 높습니다.");

    await fireEvent.click(screen.getByTestId("segment-jump-1"));
    await waitFor(() =>
      expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:36.000"),
    );
    expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:35.000");
    expect(
      screen.getByTestId("comparison-frame-left").querySelector("img")?.getAttribute("src"),
    ).toContain("timestamp_ms=36000");
    expect(
      screen.getByTestId("comparison-frame-right").querySelector("img")?.getAttribute("src"),
    ).toContain("timestamp_ms=35000");

    await fireEvent.click(screen.getByTestId("scrub-next-5s"));
    await waitFor(() =>
      expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:41.000"),
    );
    expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:40.000");
  });

  it("surfaces differing scenes first when staticBackgroundCaution is true", async () => {
    const base = evidencePair();
    const staticEvidence: ComparisonFramePair = {
      ...base,
      summary: {
        ...base.summary,
        audioStatus: "mismatch",
        audioSimilarityX1000: 150,
        staticBackgroundCaution: true,
      },
      differingScenes: [
        {
          leftTimestampMs: 28_000,
          rightTimestampMs: 33_000,
          leftThumbnailRevision: "diff-l0",
          rightThumbnailRevision: "diff-r0",
        },
        {
          leftTimestampMs: 55_000,
          rightTimestampMs: 58_000,
          leftThumbnailRevision: "diff-l1",
          rightThumbnailRevision: "diff-r1",
        },
      ],
    };
    const fetchComparisonEvidence = vi.fn(async () => staticEvidence);
    const fetchThumbnail = vi.fn(
      async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) =>
        `/api/thumbnail/${id}?timestamp_ms=${timestamp}`,
    );
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByTestId("static-background-caution")).toBeVisible());
    // Differing scene #1 is shown FIRST instead of the matched static-background frame (2000 / 7000).
    expect(screen.getByTestId("differing-scene-active")).toBeVisible();
    expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:28.000");
    expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:33.000");
    expect(
      screen.getByTestId("comparison-frame-left").querySelector("img")?.getAttribute("src"),
    ).toContain("timestamp_ms=28000");

    // Switching to differing scene #2 updates both frames.
    await fireEvent.click(screen.getByTestId("differing-scene-btn-1"));
    await waitFor(() =>
      expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:55.000"),
    );
    expect(screen.getByTestId("comparison-frame-right")).toHaveTextContent("00:58.000");

    // Jumping to a matched segment clears differing-scene active indicator and syncs to the segment.
    await fireEvent.click(screen.getByTestId("segment-jump-0"));
    await waitFor(() =>
      expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:02.000"),
    );
    expect(screen.queryByTestId("differing-scene-active")).toBeNull();
  });
});
const okExecute = vi.fn(async () => ({
  ok: true,
  removedFileIds: [2, 3],
  reclaimedBytes: 3_000_000,
  detail: "done",
  rejectCode: null,
}));

describe("CompareView safe-delete UX", () => {
  it("uses location guidance for identical files in the card and confirmation", async () => {
    const exact: DuplicateGroup = { ...group, trust: "EXACT" };
    render(CompareView, { props: { group: exact, onclose: noop, onexecute: okExecute } });
    expect(screen.getByTestId("keep-reason")).toHaveTextContent("저장 위치");
    await fireEvent.click(screen.getByTestId("compare-delete-trigger"));
    expect(screen.getByRole("dialog")).toHaveTextContent("저장 위치");
    expect(screen.getByRole("dialog")).not.toHaveTextContent("실제 화질은 직접 비교하세요");
  });

  it("ignores a folder error from the previous group", async () => {
    const rpc = await import("#lib/ipc/rpc.ts");
    let fail!: (error: Error) => void;
    const spy = vi.spyOn(rpc, "revealInFolder").mockImplementationOnce(
      () => new Promise<never>((_, reject) => { fail = reject; }),
    );
    try {
      const props = { group, onclose: noop, onexecute: okExecute };
      const view = render(CompareView, { props });
      await fireEvent.click(screen.getAllByRole("button", { name: "폴더 열기" })[0]);
      await view.rerender({ ...props, group: { ...group, groupId: 43 } });
      fail(new Error("previous folder"));
      await tick();
      expect(screen.queryByText(/previous folder/)).not.toBeInTheDocument();
    } finally {
      spy.mockRestore();
    }
  });

  it("closes confirmation when the group changes, even with the same member ids", async () => {
    const props = { group, onclose: noop, onexecute: okExecute };
    const view = render(CompareView, { props });
    await fireEvent.click(screen.getByTestId("compare-delete-trigger"));
    expect(screen.getByRole("dialog")).toBeVisible();
    await view.rerender({ ...props, group: { ...group, groupId: 43 } });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("shows the kept recommendation and invalidates confirmation on member changes", async () => {
    const props = { group, onclose: noop, onexecute: okExecute };
    const view = render(CompareView, { props });
    await fireEvent.click(screen.getByTestId("compare-delete-trigger"));
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveTextContent("다른 사본보다 해상도가 높습니다.");
    await view.rerender({ ...props, group: { ...group, members: [...group.members] } });
    expect(dialog).toBeVisible();
    await view.rerender({ ...props, group: { ...group, members: group.members.slice(0, 2) } });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("highlights the best copy and pre-selects only the non-best members", () => {
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByText("보관 추천")).toBeInTheDocument();
    expect(screen.getByTestId("keep-reason")).toHaveTextContent("다른 사본보다 해상도가 높습니다.");
    expect(screen.getByTestId("relation-summary")).toHaveTextContent("같은 영상을 다시 인코딩한 사본입니다.");

    const checkboxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
    expect(checkboxes).toHaveLength(3);
    expect(checkboxes[0].checked).toBe(false); 
    expect(checkboxes[1].checked).toBe(true);
    expect(checkboxes[2].checked).toBe(true);
    const copyButtons = screen.getAllByTestId("copy-member-path");
    expect(copyButtons).toHaveLength(3);
    for (const btn of copyButtons) {
      expect(btn.querySelector("svg.cmp__icon")).not.toBeNull();
    }
  });

  it("enables the trash button with the default selection and shows reclaim", () => {
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    const trashBtn = screen.getByRole("button", { name: "휴지통으로 이동" });
    expect(trashBtn).toBeEnabled();
    // 휴지통 이동은 바로 공간을 만들지 않으므로 "확보"라고 말하지 않는다.
    expect(screen.getByText(/2개 선택/)).toHaveTextContent("회수 가능 2.9 MB");
    expect(screen.getByText(/휴지통을 비워야/)).toBeInTheDocument();
  });

  it("blocks the action and shows a neutral hint when nothing is selected, while real errors stay error-styled", async () => {
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    const checkboxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
    await fireEvent.click(checkboxes[1]);
    await fireEvent.click(checkboxes[2]);

    const trashBtn = screen.getByRole("button", { name: "휴지통으로 이동" });
    expect(trashBtn).toBeDisabled();
    const hint = screen.getByText("삭제할 파일을 선택하세요.");
    expect(hint).toBeInTheDocument();
    expect(hint).toHaveClass("compare__hint");
    expect(hint).not.toHaveClass("compare__blocked");

    // Selecting every member is a real blocking error and keeps the error style.
    await fireEvent.click(checkboxes[0]);
    await fireEvent.click(checkboxes[1]);
    await fireEvent.click(checkboxes[2]);
    expect(trashBtn).toBeDisabled();
    const blocked = screen.getByTestId("compare-blocked-error");
    expect(blocked).toHaveClass("compare__blocked");
  });
});

describe("CompareView overlap perspective switch", () => {
  function withOverlaps(): {
    group: DuplicateGroup;
    overlaps: ClipOverlap[];
  } {
    const source = file(1, 1920, 1080, 4_000_000);
    source.durationMs = 600_000;
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    return {
      group: {
        groupId: 7,
        trust: "POSSIBLE",
        bestFileId: null,
        members: [source, clip],
      },
      overlaps: [
        {
          clipFileId: 2,
          sourceFileId: 1,
          matchedScenes: 8,
          clipScenes: 10,
          startMs: 60_000, 
          endMs: 210_000, 
          clipStartMs: 0, 
          clipEndMs: 150_000, 
        },
      ],
    };
  }

  it("defaults to the source perspective (source-side range) and shows clip file name", () => {
    const { group, overlaps } = withOverlaps();
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    const row = screen.getByTestId("overlap-range");
    expect(row).toHaveTextContent("2.mp4");
    expect(row).toHaveTextContent("1:00");
    expect(row).toHaveTextContent("3:30");
  });

  it("focuses a member on click and switches to its perspective", async () => {
    const { group, overlaps } = withOverlaps();
    const { container } = render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });

    const focusButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".member__focus"),
    );
    expect(focusButtons).toHaveLength(2);
    await fireEvent.click(focusButtons[1]);

    const focused = container.querySelector(".member--focused");
    expect(focused).not.toBeNull();

    const row = screen.getByTestId("overlap-range");
    expect(row).toHaveTextContent("0:00");
    expect(row).toHaveTextContent("2:30");
  });
});

describe("CompareView overlap timeline survives a removed source member", () => {
  it("renders the timeline from the surviving member when the source is gone", () => {
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const group: DuplicateGroup = {
      groupId: 9,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [clip], 
    };
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1, 
        matchedScenes: 8,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 210_000,
        clipStartMs: 0, 
        clipEndMs: 150_000, 
      },
    ];

    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });

    const row = screen.getByTestId("overlap-range");
    expect(row).toHaveTextContent("0:00");
    expect(row).toHaveTextContent("2:30");
  });
});

describe("CompareView timeline visibility", () => {
  function wholeFileGroup(trust: "EXACT" | "VERY_LIKELY"): DuplicateGroup {
    const m1 = file(1, 3840, 2160, 4_000_000);
    const m2 = file(2, 1920, 1080, 2_000_000);
    return { groupId: 100, trust, bestFileId: 1, members: [m1, m2] };
  }

  it("재인코딩/완전동일 그룹 — 타임라인 미마운트 [D1]", () => {
    for (const trust of ["EXACT", "VERY_LIKELY"] as const) {
      const { unmount } = render(CompareView, {
        props: {
          group: wholeFileGroup(trust),
          overlaps: [],
          onclose: noop,
          onexecute: okExecute,
        },
      });
      expect(screen.queryByTestId("overlap-timeline")).not.toBeInTheDocument();
      expect(screen.queryByText("전체 일치")).not.toBeInTheDocument();
      unmount();
    }
  });

  it("길이가 같아도 겹침 정보가 없으면 전체 일치를 표시하지 않는다", () => {
    const g: DuplicateGroup = {
      groupId: 101,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [file(1, 1920, 1080, 2_000_000), file(2, 1280, 720, 1_000_000)],
    };
    render(CompareView, {
      props: { group: g, overlaps: [], onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.queryByTestId("overlap-bar")).toBeNull();
    expect(screen.queryByText("전체 일치")).toBeNull();
    expect(screen.getByTestId("relation-summary")).toHaveTextContent("유사한 장면이 있을 수 있습니다.");
    expect(screen.getByTestId("overlap-notice")).toHaveTextContent("겹치는 위치를 알 수 없습니다.");
    expect(
      screen.queryByText(/겹치는 부분 클립이 없습니다/),
    ).not.toBeInTheDocument();
  });

  it("길이가 다른 영상에도 겹침 정보 없이 막대를 만들지 않는다", () => {
    const long = file(1, 1920, 1080, 4_000_000);
    long.durationMs = 60_000;
    const short = file(2, 1280, 720, 1_000_000);
    short.durationMs = 15_000;
    const g: DuplicateGroup = {
      groupId: 102,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [long, short],
    };
    render(CompareView, {
      props: { group: g, overlaps: [], onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.queryByTestId("overlap-bar")).toBeNull();
    expect(screen.getByTestId("overlap-notice")).toHaveTextContent("겹치는 위치를 알 수 없습니다.");
  });

  it("폴더 삭제 후 남은 단일 영상에 자기 자신과의 겹침을 만들지 않는다", () => {
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const g: DuplicateGroup = {
      groupId: 103,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [clip],
    };
    render(CompareView, {
      props: { group: g, overlaps: [], onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.queryByTestId("overlap-bar")).toBeNull();
    expect(screen.getByTestId("overlap-notice")).toBeInTheDocument();
  });

  it("추정 + durationMs<=0 — 빈메시지 대신 안내 present", () => {
    const a = file(1, 1920, 1080, 2_000_000);
    a.durationMs = 0;
    const b = file(2, 1280, 720, 1_000_000);
    b.durationMs = 0;
    const g: DuplicateGroup = {
      groupId: 104,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [a, b],
    };
    render(CompareView, {
      props: { group: g, overlaps: [], onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.getByTestId("overlap-notice")).toBeInTheDocument();
    expect(
      screen.queryByText(/겹치는 부분 클립이 없습니다/),
    ).not.toBeInTheDocument();
  });

  it("still renders the partial-clip timeline normally for a POSSIBLE group with overlaps", () => {
    const source = file(1, 1920, 1080, 4_000_000);
    source.durationMs = 600_000;
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const g: DuplicateGroup = {
      groupId: 102,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [source, clip],
    };
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 8,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 210_000,
        clipStartMs: 0,
        clipEndMs: 150_000,
      },
    ];
    render(CompareView, {
      props: { group: g, overlaps, onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    const row = screen.getByTestId("overlap-range");
    expect(row).toHaveTextContent("1:00");
    expect(row).toHaveTextContent("3:30");
  });
});

describe("CompareView fan-out cluster perspectives", () => {
  it("renders a timeline bar from each of the four members' perspectives", async () => {
    const clip = file(4, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const copy6 = file(6, 1920, 1080, 4_000_000);
    copy6.durationMs = 600_000;
    const copy7 = file(7, 1920, 1080, 3_500_000);
    copy7.durationMs = 600_000;
    const copy8 = file(8, 1920, 1080, 3_000_000);
    copy8.durationMs = 600_000;
    const fanout: DuplicateGroup = {
      groupId: 61,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [clip, copy6, copy7, copy8],
    };
    const overlap = (source: number): ClipOverlap => ({
      clipFileId: 4,
      sourceFileId: source,
      matchedScenes: 8,
      clipScenes: 10,
      startMs: 60_000,
      endMs: 210_000,
      clipStartMs: 0,
      clipEndMs: 150_000,
    });
    const overlaps: ClipOverlap[] = [overlap(6), overlap(7), overlap(8)];

    const { container } = render(CompareView, {
      props: { group: fanout, overlaps, onclose: noop, onexecute: okExecute },
    });

    expect(screen.getAllByTestId("overlap-bar").length).toBeGreaterThan(0);

    const focusButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".member__focus"),
    );
    expect(focusButtons).toHaveLength(4);
    for (const btn of focusButtons) {
      await fireEvent.click(btn);
      expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
      expect(screen.getAllByTestId("overlap-bar").length).toBeGreaterThan(0);
    }
  });
});

describe("CompareView Bug A+B compose — deep-source fan-out", () => {
  it("renders the deep partial bar for the source, not a synthetic full-span", () => {
    const copy6 = file(6, 1920, 1080, 4_000_000);
    copy6.durationMs = 600_000; 
    const copy7 = file(7, 1920, 1080, 3_500_000);
    copy7.durationMs = 600_000;
    const copy8 = file(8, 1920, 1080, 3_000_000);
    copy8.durationMs = 600_000;
    const deep = file(12, 1920, 1080, 40_000_000);
    deep.durationMs = 3_600_000; 
    const fanout: DuplicateGroup = {
      groupId: 65,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [copy6, copy7, copy8, deep],
    };
    const clipInDeep = (clip: number): ClipOverlap => ({
      clipFileId: clip,
      sourceFileId: 12,
      matchedScenes: 9,
      clipScenes: 10,
      startMs: 3_545_000, 
      endMs: 3_555_000, 
      clipStartMs: 0,
      clipEndMs: 10_000,
    });
    const overlaps: ClipOverlap[] = [clipInDeep(6), clipInDeep(7), clipInDeep(8)];

    render(CompareView, {
      props: { group: fanout, overlaps, onclose: noop, onexecute: okExecute },
    });

    expect(screen.getByTestId("overlap-timeline")).toBeInTheDocument();
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    expect(screen.queryByTestId("overlap-notice")).toBeNull();
    const bar = screen.getAllByTestId("overlap-bar")[0];
    expect(bar.getAttribute("style")).toContain("left: 98.");
    const rows = screen.getAllByTestId("overlap-range");
    expect(rows.some((r) => r.textContent?.includes("59:05"))).toBe(true);
    expect(rows.some((r) => r.textContent?.includes("59:15"))).toBe(true);
  });
});

describe("CompareView intro/outro overlap default-hide + toggle", () => {
  function sourceClipGroup(): { group: DuplicateGroup; source: FileEntry; clip: FileEntry } {
    const source = file(1, 1920, 1080, 4_000_000);
    source.durationMs = 600_000;
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const group: DuplicateGroup = {
      groupId: 200,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [source, clip],
    };
    return { group, source, clip };
  }

  it("① a group whose ONLY overlap is intro/outro-tagged is hidden by default, with a visible hidden-count", () => {
    const { group } = sourceClipGroup();
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 3,
        clipScenes: 10,
        startMs: 0,
        endMs: 5_000,
        clipStartMs: 0,
        clipEndMs: 5_000,
        introOutro: true,
      },
    ];
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    expect(screen.queryByText("부분 클립 겹침")).not.toBeInTheDocument();
    expect(screen.queryByTestId("overlap-timeline")).toBeNull();
    expect(screen.getByTestId("relation-summary")).toHaveTextContent("인트로·아웃트로 구간만 겹칠 가능성이 있습니다.");
    expect(screen.getByTestId("intro-outro-hidden-count")).toHaveTextContent(
      "인트로/아웃트로 겹침 1건 숨김",
    );
  });

  it("② toggling reveal shows the group's tagged overlap with a suspicion badge", async () => {
    const { group } = sourceClipGroup();
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 3,
        clipScenes: 10,
        startMs: 0,
        endMs: 5_000,
        clipStartMs: 0,
        clipEndMs: 5_000,
        introOutro: true,
      },
    ];
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    const toggle = screen.getByRole("checkbox", { name: "인트로/아웃트로 겹침 표시" });
    expect((toggle as HTMLInputElement).checked).toBe(false);
    await fireEvent.click(toggle);
    expect((toggle as HTMLInputElement).checked).toBe(true);

    expect(screen.getByTestId("overlap-range")).toBeInTheDocument();
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    expect(screen.getByText("인트로/아웃트로 의심")).toBeInTheDocument();
  });

  it("③ an UNTAGGED overlap always shows — the toggle is irrelevant to it", () => {
    const { group } = sourceClipGroup();
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 8,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 210_000,
        clipStartMs: 0,
        clipEndMs: 150_000,
        introOutro: false,
      },
    ];
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-range")).toBeInTheDocument();
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    expect(screen.queryByRole("checkbox", { name: "인트로/아웃트로 겹침 표시" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("intro-outro-hidden-count")).not.toBeInTheDocument();
  });

  it("④ a mixed group (tagged + untagged) shows the untagged overlap by default and reports the tagged one as hidden", () => {
    const clip3 = file(3, 1280, 720, 900_000);
    clip3.durationMs = 120_000;
    const { group, source, clip } = sourceClipGroup();
    group.members = [source, clip, clip3];
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 3,
        clipScenes: 10,
        startMs: 0,
        endMs: 5_000,
        clipStartMs: 0,
        clipEndMs: 5_000,
        introOutro: true, 
      },
      {
        clipFileId: 3,
        sourceFileId: 1,
        matchedScenes: 9,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 180_000,
        clipStartMs: 0,
        clipEndMs: 120_000,
        introOutro: false, 
      },
    ];
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    const rows = screen.getAllByTestId("overlap-range");
    expect(rows.some((r) => r.textContent?.includes("1:00"))).toBe(true);
    expect(rows).toHaveLength(1);
    expect(screen.getByTestId("intro-outro-hidden-count")).toHaveTextContent(
      "인트로/아웃트로 겹침 1건 숨김",
    );
  });

  it("⑤ introOutro undefined (older daemon/mock data) behaves exactly like untagged — always shown, no hidden count", () => {
    const { group } = sourceClipGroup();
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 8,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 210_000,
        clipStartMs: 0,
        clipEndMs: 150_000,
      },
    ];
    render(CompareView, {
      props: { group, overlaps, onclose: noop, onexecute: okExecute },
    });
    expect(screen.getByTestId("overlap-range")).toBeInTheDocument();
    expect(screen.getByText("부분 클립 겹침")).toBeInTheDocument();
    expect(screen.queryByTestId("intro-outro-hidden-count")).not.toBeInTheDocument();
  });
});

describe("CompareView confirmDelete — single-owner error surface", () => {
  beforeEach(() => {
    vi.mocked(errorStore.reportError).mockClear();
  });

  it("shows inline error when onexecute returns ok:false with a rejectCode (guard rejection, Domain 1)", async () => {
    const failExecute = vi.fn(async () => ({
      ok: false as const,
      removedFileIds: [] as number[],
      reclaimedBytes: 0,
      detail: "보호된 파일입니다.",
      rejectCode: "WOULD_DELETE_BEST",  
    }));

    render(CompareView, { props: { group, onclose: noop, onexecute: failExecute } });

    const footerTrashBtn = screen.getByRole("button", { name: "휴지통으로 이동" });
    await fireEvent.click(footerTrashBtn);

    const trashBtns = await screen.findAllByRole("button", { name: "휴지통으로 이동" });
    const confirmBtn = trashBtns[trashBtns.length - 1];
    await fireEvent.click(confirmBtn);

    await waitFor(() =>
      expect(screen.getByTestId("delete-error")).toBeInTheDocument(),
    );
    const dialog = screen.getByRole("dialog");
    expect(dialog.contains(screen.getByTestId("delete-error"))).toBe(true);
    expect(screen.getByTestId("delete-error")).toHaveTextContent(
      "보호된 파일입니다.",
    );

    expect(errorStore.reportError).not.toHaveBeenCalled();

    expect(confirmBtn).toHaveTextContent("휴지통으로 이동");
    expect(confirmBtn).toHaveAttribute("aria-busy", "false");
  });

  it("closes dialog and shows no inline error on ok:true outcome", async () => {
    const execute = vi.fn(okExecute);
    render(CompareView, { props: { group, onclose: noop, onexecute: execute } });

    const footerTrashBtn = screen.getByRole("button", { name: "휴지통으로 이동" });
    await fireEvent.click(footerTrashBtn);

    const trashBtns = await screen.findAllByRole("button", { name: "휴지통으로 이동" });
    const confirmBtn = trashBtns[trashBtns.length - 1];
    await fireEvent.click(confirmBtn);

    // 실행이 끝나 대화상자가 닫혀야(하단 버튼만 남아야) 오류 없음 단언이 의미를 갖는다.
    await waitFor(() => expect(execute).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(screen.getAllByRole("button", { name: "휴지통으로 이동" })).toHaveLength(1),
    );
    expect(screen.queryByTestId("delete-error")).not.toBeInTheDocument();

    expect(errorStore.reportError).not.toHaveBeenCalled();
  });

  it("suppresses inline error when rejectCode is null (execute already toasted — no double surface)", async () => {
    const unexpectedFailExecute = vi.fn(async () => ({
      ok: false as const,
      removedFileIds: [] as number[],
      reclaimedBytes: 0,
      detail: "삭제 중 오류가 발생했습니다.",
      rejectCode: null,  
    }));

    render(CompareView, { props: { group, onclose: noop, onexecute: unexpectedFailExecute } });

    const footerTrashBtn = screen.getByRole("button", { name: "휴지통으로 이동" });
    await fireEvent.click(footerTrashBtn);

    const trashBtns = await screen.findAllByRole("button", { name: "휴지통으로 이동" });
    const confirmBtn = trashBtns[trashBtns.length - 1];
    await fireEvent.click(confirmBtn);

    // 실행 결과가 반영된 뒤 인라인 오류가 없고 다이얼로그가 닫혀야 한다.
    await waitFor(() => expect(unexpectedFailExecute).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.queryByTestId("delete-error")).not.toBeInTheDocument();
    expect(errorStore.reportError).not.toHaveBeenCalled();
  });
});

describe("CompareView 리뷰 판단", () => {
  it("hides the decision buttons without ondecide", () => {
    render(CompareView, { props: { group, onclose: noop, onexecute: okExecute } });
    expect(screen.queryByTestId("review-decision")).toBeNull();
  });

  it("sends the chosen decision and offers undo only for decided clusters", async () => {
    const ondecide = vi.fn(async () => {});
    const cluster = {
      clusterId: 42,
      representativeTrust: "VERY_LIKELY" as const,
      bestFileId: 1,
      members: group.members.map((m) => ({ ...m, trust: "VERY_LIKELY" as const, groupId: 42 })),
      reviewStatus: "UNREVIEWED" as const,
    };
    const view = render(CompareView, { props: { group, cluster, onclose: noop, onexecute: okExecute, ondecide } });
    expect(screen.queryByRole("button", { name: "미검토로 되돌리기" })).toBeNull();
    // The page shortcut (2) is announced and shown, but stays out of the accessible name.
    expect(screen.getByRole("button", { name: "중복 아님" })).toHaveAttribute("aria-keyshortcuts", "2");
    await fireEvent.click(screen.getByRole("button", { name: "중복 아님" }));
    expect(ondecide).toHaveBeenCalledWith("not_duplicate");

    await view.rerender({ group, cluster: { ...cluster, reviewStatus: "HOLD" as const }, onclose: noop, onexecute: okExecute, ondecide });
    await fireEvent.click(screen.getByRole("button", { name: "미검토로 되돌리기" }));
    expect(ondecide).toHaveBeenLastCalledWith(null);
  });
  it("displays cross-group conflict warning beside file and navigates to conflicting group", async () => {
    const onnavigategroup = vi.fn();
    const conflict: CrossGroupConflict = {
      fileId: 2,
      path: "/v/2.mp4",
      memberships: [
        { groupId: 42, trust: "VERY_LIKELY", isBest: false },
        { groupId: 77, trust: "EXACT", isBest: true },
      ],
    };
    render(CompareView, {
      props: {
        group,
        conflicts: [conflict],
        onclose: noop,
        onexecute: okExecute,
        onnavigategroup,
      },
    });

    const warnEl = screen.getByTestId("cross-group-conflict-warn");
    expect(warnEl).toBeInTheDocument();
    expect(warnEl).toHaveTextContent("그룹 #77에서 보관 추천");

    const navBtn = screen.getByRole("button", { name: "이동 →" });
    await fireEvent.click(navBtn);
    expect(onnavigategroup).toHaveBeenCalledWith(77);
  });

  it("previews bestCopyMode locally for the current group without overwriting global settings", async () => {
    const updateSpy = vi.spyOn(settingsModule, "updateSettings");
    settingsStore.update({ ...defaultSettings(), bestCopyMode: "archival", scanFolders: ["/videos/lib1"] });
    try {
      const view = render(CompareView, {
        props: { group, onclose: noop, onexecute: okExecute },
      });

      const select = screen.getByLabelText("보존 정책 (미리보기)") as HTMLSelectElement;
      expect(select.value).toBe("archival");

      await fireEvent.change(select, { target: { value: "min_size" } });

      expect(select.value).toBe("min_size");
      expect(updateSpy).not.toHaveBeenCalled();
      expect(settingsStore.current.bestCopyMode).toBe("archival");
      expect(settingsStore.current.scanFolders).toEqual(["/videos/lib1"]);
      expect(screen.getByTestId("keep-reason")).toHaveTextContent("최소 용량 우선");
      expect(screen.getByTestId("best-mode-preview-hint")).toHaveTextContent("이 그룹에서만 미리 보고 있습니다");
      // Default selection was not manually modified, so preview switches delete candidates to match min_size.
      const checkboxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
      expect(checkboxes[0].checked).toBe(false); // 3.mp4 (smallest) is now first & kept
      expect(checkboxes[1].checked).toBe(true);
      expect(checkboxes[2].checked).toBe(true);

      // Switching to another group resets preview mode back to global default.
      await view.rerender({ group: { ...group, groupId: 99 }, onclose: noop, onexecute: okExecute });
      expect(select.value).toBe("archival");
      expect(screen.queryByTestId("best-mode-preview-hint")).toBeNull();
    } finally {
      updateSpy.mockRestore();
    }
  });

  it("preserves manual checkbox selection on policy preview change and offers one-click reselect", async () => {
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });

    // Manually toggle checkbox on file #2 (uncheck it so only file #3 is selected).
    const checkboxes = screen.getAllByRole("checkbox") as HTMLInputElement[];
    await fireEvent.click(checkboxes[1]);
    expect(checkboxes[1].checked).toBe(false);
    expect(screen.getByText(/1개 선택/)).toBeInTheDocument();

    const select = screen.getByLabelText("보존 정책 (미리보기)") as HTMLSelectElement;
    await fireEvent.change(select, { target: { value: "min_size" } });

    // Manual selection (only file #3 selected) is preserved instead of silently wiped.
    expect(screen.getByTestId("policy-manual-notice")).toHaveTextContent("직접 고른 삭제 선택을 유지했습니다");
    expect(screen.getByText(/1개 선택/)).toBeInTheDocument();

    // Clicking reapply updates selection to match the preview policy (2 non-min-size copies selected).
    await fireEvent.click(screen.getByTestId("policy-reapply-selection"));
    expect(screen.queryByTestId("policy-manual-notice")).toBeNull();
    expect(screen.getByText(/2개 선택/)).toBeInTheDocument();
  });

  it("omits overlap focus button, tooltip, and selection ring on EXACT and 2-member non-overlap groups", () => {
    const exactGroup: DuplicateGroup = {
      groupId: 88,
      trust: "EXACT",
      bestFileId: 1,
      members: [file(1, 1920, 1080, 2_000_000), file(2, 1920, 1080, 2_000_000)],
    };
    const exactView = render(CompareView, {
      props: { group: exactGroup, onclose: noop, onexecute: okExecute },
    });
    expect(exactView.container.querySelectorAll(".member__focus")).toHaveLength(0);
    expect(exactView.container.querySelector(".member--focused")).toBeNull();
    expect(exactView.container.querySelector('[title*="겹침 구간"]')).toBeNull();
    exactView.unmount();

    const twoCopyReencode: DuplicateGroup = {
      groupId: 89,
      trust: "VERY_LIKELY",
      bestFileId: 1,
      members: [file(1, 1920, 1080, 3_000_000), file(2, 1280, 720, 1_500_000)],
    };
    const twoView = render(CompareView, {
      props: { group: twoCopyReencode, onclose: noop, onexecute: okExecute },
    });
    expect(twoView.container.querySelectorAll(".member__focus")).toHaveLength(0);
    expect(twoView.container.querySelector(".member--focused")).toBeNull();
    expect(twoView.container.querySelector('[title*="겹침 구간"]')).toBeNull();
  });

  it("opens evidence lightbox modal with side-by-side view, arrow/Space frame switching, and restores focus on Esc", async () => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    const fetchThumbnail = vi.fn(
      async (id: number, _signal?: AbortSignal, _revision?: string, timestamp?: number) =>
        `/api/thumbnail/${id}?timestamp_ms=${timestamp}`,
    );
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence, fetchThumbnail },
    });

    const zoomLeft = await screen.findByTestId("evidence-zoom-left");
    zoomLeft.focus();
    await fireEvent.click(zoomLeft);

    const modal = await screen.findByTestId("evidence-lightbox");
    expect(modal).toHaveAttribute("open");
    // Side-by-side renders both left and right frames.
    expect(within(modal).getByTestId("lightbox-frame-left")).toBeInTheDocument();
    expect(within(modal).getByTestId("lightbox-frame-right")).toBeInTheDocument();

    // ArrowRight switches to single-frame right view; Space flips to left frame.
    await fireEvent.keyDown(modal, { key: "ArrowRight" });
    expect(within(modal).queryByTestId("lightbox-frame-left")).toBeNull();
    expect(within(modal).getByTestId("lightbox-frame-right")).toBeInTheDocument();

    await fireEvent.keyDown(modal, { key: " " });
    expect(within(modal).getByTestId("lightbox-frame-left")).toBeInTheDocument();
    expect(within(modal).queryByTestId("lightbox-frame-right")).toBeNull();

    // Switching back to side-by-side restores both frames.
    await fireEvent.click(within(modal).getByTestId("lightbox-mode-side"));
    expect(within(modal).getByTestId("lightbox-frame-left")).toBeInTheDocument();
    expect(within(modal).getByTestId("lightbox-frame-right")).toBeInTheDocument();

    // Closing dialog restores focus to trigger button.
    (modal as HTMLDialogElement).close();
    modal.dispatchEvent(new Event("close"));
    await waitFor(() => expect(document.activeElement).toBe(zoomLeft));
  });

  it("indicates bulk shortcut scope and hides single-group decision keycaps when bulkSelectionCount > 0", () => {
    const ondecide = vi.fn(async () => {});
    const { container } = render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute, ondecide, bulkSelectionCount: 3 },
    });
    expect(screen.getByTestId("compare-shortcut-scope")).toHaveTextContent("3개");
    expect(container.querySelectorAll(".decide__key")).toHaveLength(0);
    expect(screen.getByTestId("compare-delete-trigger")).not.toHaveAttribute("aria-keyshortcuts");
  });
});

describe("CompareView member paging", () => {
  function largeGroup(count: number, groupId = 500): DuplicateGroup {
    return {
      groupId,
      trust: "VERY_LIKELY",
      bestFileId: 1,
      bestByMode: {
        archival: 1,
        space_saving: 1,
        max_quality: 1,
        min_size: count,
        compatible: 1,
        max_resolution: 1,
      },
      reasonByMode: {
        archival: "pixels",
        space_saving: "pixels",
        max_quality: "pixels",
        min_size: "size",
        compatible: "pixels",
        max_resolution: "pixels",
      },
      members: Array.from({ length: count }, (_, i) => {
        const id = i + 1;
        return file(id, id === 1 ? 3840 : 1920, id === 1 ? 2160 : 1080, 1_000_000 + (count - i) * 1_000);
      }),
    };
  }

  it("omits member pager for clusters within the page threshold (<= 60)", () => {
    const { container } = render(CompareView, {
      props: { group: largeGroup(60), onclose: noop, onexecute: okExecute },
    });
    expect(screen.queryByTestId("compare-member-pager")).toBeNull();
    expect(container.querySelectorAll("article.member")).toHaveLength(60);
  });

  it("pages large member grids while computing best, conflicts, selection count, and delete targets across all members", async () => {
    const g = largeGroup(125, 501);
    const hiddenMemberId = 125; // sits on page 3 (121-125)
    const conflict: CrossGroupConflict = {
      fileId: hiddenMemberId,
      path: `/v/${hiddenMemberId}.mp4`,
      memberships: [
        { groupId: 501, trust: "VERY_LIKELY", isBest: false },
        { groupId: 999, trust: "EXACT", isBest: true },
      ],
    };
    const execute = vi.fn(async (fileIds: number[]) => ({
      ok: true,
      removedFileIds: fileIds,
      reclaimedBytes: 0,
      detail: "ok",
      rejectCode: null,
    }));

    const view = render(CompareView, {
      props: { group: g, conflicts: [conflict], onclose: noop, onexecute: execute },
    });

    const pager = screen.getByTestId("compare-member-pager");
    expect(pager).toHaveTextContent("전체 125개 중 1–60");
    expect(view.container.querySelectorAll("article.member")).toHaveLength(60);

    // Selection count & deletion assessment include all 124 non-best members (including hidden pages).
    expect(screen.getByText(/124개 선택/)).toBeInTheDocument();

    // Open delete dialog: hidden-page conflict warning must still trigger extra confirm & list all 124 files.
    await fireEvent.click(screen.getByTestId("compare-delete-trigger"));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("125.mp4");
    expect(dialog).toHaveTextContent("그룹 #999");
    await fireEvent.click(within(dialog).getByRole("checkbox"));
    await fireEvent.click(within(dialog).getByRole("button", { name: "휴지통으로 이동" }));
    await waitFor(() => expect(execute).toHaveBeenCalledTimes(1));
    expect(execute.mock.calls[0][0]).toHaveLength(124);
    expect(execute.mock.calls[0][0]).toContain(hiddenMemberId);

    // Navigate across pages: 1-60 -> 61-120 -> 121-125 -> back to 61-120.
    const prevBtn = within(pager).getByRole("button", { name: "이전 사본" });
    const nextBtn = within(pager).getByRole("button", { name: "다음 사본" });
    expect(prevBtn).toBeDisabled();
    expect(nextBtn).toBeEnabled();

    await fireEvent.click(nextBtn);
    expect(pager).toHaveTextContent("전체 125개 중 61–120");
    expect(view.container.querySelectorAll("article.member")).toHaveLength(60);

    await fireEvent.click(nextBtn);
    expect(pager).toHaveTextContent("전체 125개 중 121–125");
    expect(view.container.querySelectorAll("article.member")).toHaveLength(5);
    expect(nextBtn).toBeDisabled();
    expect(screen.getByTestId("cross-group-conflict-warn")).toHaveTextContent("그룹 #999");

    // Switching to another group resets page back to 1-60.
    await view.rerender({ group: largeGroup(80, 502), conflicts: [], onclose: noop, onexecute: execute });
    expect(screen.getByTestId("compare-member-pager")).toHaveTextContent("전체 80개 중 1–60");
    expect(view.container.querySelectorAll("article.member")).toHaveLength(60);
  });

  it("jumps to the page containing selectedMemberId on group open and source change while keeping manual paging working", async () => {
    function partialGroup(count: number, groupId: number): DuplicateGroup {
      return {
        groupId,
        trust: "POSSIBLE",
        bestFileId: 1,
        members: Array.from({ length: count }, (_, i) => {
          const id = i + 1;
          return {
            ...file(id, 1920, 1080, 1_000_000 + (count - i) * 1_000),
            durationMs: id >= 70 ? 600_000 : 120_000,
          };
        }),
      };
    }

    function overlapFrom(sourceFileId: number, clipFileId: number): ClipOverlap[] {
      return [
        {
          clipFileId,
          sourceFileId,
          matchedScenes: 8,
          clipScenes: 10,
          startMs: 30_000,
          endMs: 150_000,
          clipStartMs: 0,
          clipEndMs: 120_000,
        },
      ];
    }

    const g1 = partialGroup(125, 510);
    // Source fileId 123 sits on page 3 (121-125) in quality-ordered list.
    const view = render(CompareView, {
      props: {
        group: g1,
        overlaps: overlapFrom(123, 2),
        onclose: noop,
        onexecute: okExecute,
      },
    });

    const pager = screen.getByTestId("compare-member-pager");
    await waitFor(() => expect(pager).toHaveTextContent("전체 125개 중 121–125"));
    expect(view.container.querySelector(".member--focused")).toHaveTextContent("123.mp4");

    // Manual page navigation by the user must keep working (not snapped back to page 3).
    const prevBtn = within(pager).getByRole("button", { name: "이전 사본" });
    await fireEvent.click(prevBtn);
    expect(pager).toHaveTextContent("전체 125개 중 61–120");
    await fireEvent.click(prevBtn);
    expect(pager).toHaveTextContent("전체 125개 중 1–60");

    // When overlap source changes (e.g., async overlaps update or source switch), jump to its page.
    await view.rerender({
      group: g1,
      overlaps: overlapFrom(75, 2),
      onclose: noop,
      onexecute: okExecute,
    });
    await waitFor(() => expect(pager).toHaveTextContent("전체 125개 중 61–120"));
    expect(view.container.querySelector(".member--focused")).toHaveTextContent("75.mp4");

    // Opening a new group whose overlap source is on page 3 jumps directly to page 3.
    await view.rerender({
      group: partialGroup(125, 511),
      overlaps: overlapFrom(124, 3),
      onclose: noop,
      onexecute: okExecute,
    });
    await waitFor(() => expect(pager).toHaveTextContent("전체 125개 중 121–125"));
    expect(view.container.querySelector(".member--focused")).toHaveTextContent("124.mp4");
  });

  it("follows selectedMemberId across pages when keep-policy reorders members while keeping manual paging working", async () => {
    const g = largeGroup(125, 520);
    const view = render(CompareView, {
      props: { group: g, onclose: noop, onexecute: okExecute },
    });

    const pager = screen.getByTestId("compare-member-pager");
    expect(pager).toHaveTextContent("전체 125개 중 1–60");

    // Navigate to page 3 where smallest member 125.mp4 sits under archival mode and select it for scene comparison.
    const nextBtn = within(pager).getByRole("button", { name: "다음 사본" });
    await fireEvent.click(nextBtn);
    await fireEvent.click(nextBtn);
    expect(pager).toHaveTextContent("전체 125개 중 121–125");
    await fireEvent.click(screen.getByRole("button", { name: /125\.mp4/ }));
    expect(view.container.querySelector(".member--focused")).toBeNull();
    expect(screen.getByTestId("member-comparing-badge").closest("article")).toHaveTextContent("125.mp4");

    // Switching keep-policy preview to min_size moves 125.mp4 to page 1 (index 0); pager must follow it.
    const select = screen.getByLabelText("보존 정책 (미리보기)") as HTMLSelectElement;
    await fireEvent.change(select, { target: { value: "min_size" } });
    await waitFor(() => expect(pager).toHaveTextContent("전체 125개 중 1–60"));

    // Manual paging must still stay on the user-selected page after the policy change.
    await fireEvent.click(nextBtn);
    expect(pager).toHaveTextContent("전체 125개 중 61–120");
  });

  it("keeps heading and spec list outside the member focus button so text remains selectable and semantic", () => {
    const { container } = render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    const focusButtons = container.querySelectorAll(".member__focus");
    // In a 3-member VERY_LIKELY group without overlaps, non-best copies (2) have scene-compare buttons.
    expect(focusButtons).toHaveLength(2);
    for (const btn of focusButtons) {
      expect(btn.querySelector("h3, p, dl")).toBeNull();
      expect(btn.getAttribute("title")).toBe("이 사본과 일치 장면 비교");
    }
    expect(container.querySelectorAll(".member h3.member__name")).toHaveLength(group.members.length);
    expect(container.querySelectorAll(".member dl.member__specs")).toHaveLength(group.members.length);
  });

  it("U-L-05: renders revealError inside .compare__foot (outside .compare__scroll) so it stays visible", async () => {
    const rpcMod = await import("#lib/ipc/rpc.ts");
    const spy = vi.spyOn(rpcMod, "revealInFolder").mockRejectedValueOnce(new Error("reveal blocked"));
    try {
      const { container } = render(CompareView, {
        props: { group, onclose: noop, onexecute: okExecute },
      });
      const openBtns = screen.getAllByRole("button", { name: "폴더 열기" });
      await fireEvent.click(openBtns[0]);

      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent(/reveal blocked/);
      expect(container.querySelector(".compare__foot")?.contains(alert)).toBe(true);
      expect(container.querySelector(".compare__scroll")?.contains(alert)).toBe(false);
    } finally {
      spy.mockRestore();
    }
  });

  it("UX-02: resets .compare__scroll scrollTop to 0 when switching to another group", async () => {
    const { container, rerender } = render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    const scrollEl = container.querySelector(".compare__scroll") as HTMLDivElement;
    scrollEl.scrollTop = 420;
    expect(scrollEl.scrollTop).toBe(420);

    await rerender({
      group: { ...group, groupId: 99 },
      onclose: noop,
      onexecute: okExecute,
    });
    expect(scrollEl.scrollTop).toBe(0);
  });

  it("UX-03: hides keep-candidate and alt badges on POSSIBLE-only groups", () => {
    const possibleGroup: DuplicateGroup = {
      groupId: 501,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [
        file(11, 3840, 2160, 4_000_000),
        file(12, 1280, 720, 1_000_000),
      ],
    };
    const { container } = render(CompareView, {
      props: { group: possibleGroup, onclose: noop, onexecute: okExecute },
    });
    expect(container.querySelector(".member--best")).toBeNull();
    expect(container.querySelector(".member__bestflag")).toBeNull();
    expect(container.querySelector(".member__altbadges")).toBeNull();
    expect(screen.queryByTestId("keep-reason")).toBeNull();
    expect(screen.queryByTestId("diff-resolution")).toBeNull();
  });

  it("UX-03: keep-only-this selects all other copies and opens DeleteDialog instead of deleting immediately", async () => {
    const onexecute = vi.fn(okExecute);
    const exactGroup: DuplicateGroup = {
      groupId: 502,
      trust: "EXACT",
      bestFileId: 1,
      members: [
        file(1, 1920, 1080, 2_000_000),
        file(2, 1920, 1080, 2_000_000),
      ],
    };
    render(CompareView, {
      props: { group: exactGroup, onclose: noop, onexecute },
    });
    const keepButtons = screen.getAllByTestId("keep-only-this");
    expect(keepButtons).toHaveLength(2);
    // Keep member #2 -> selects #1 for deletion and opens confirmation dialog.
    await fireEvent.click(keepButtons[1]);
    expect(onexecute).not.toHaveBeenCalled();
    const dialog = screen.getByRole("dialog");
    expect(dialog).toBeVisible();
    // For EXACT groups, keeping copy #2 (deleting #1) does not require extra warning checkbox.
    expect(within(dialog).queryByRole("checkbox")).toBeNull();
    expect(within(dialog).getByRole("button", { name: "휴지통으로 이동" })).toBeEnabled();
  });

  it("UX-09: hides Retry button in comparison evidence after scene match succeeds", async () => {
    const fetchComparisonEvidence = vi.fn(async () => evidencePair());
    render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute, fetchComparisonEvidence },
    });
    await waitFor(() => expect(screen.getByTestId("comparison-frame-left")).toHaveTextContent("00:02.000"));
    const panel = screen.getByTestId("comparison-evidence");
    expect(within(panel).queryByRole("button", { name: "다시 시도" })).toBeNull();
  });

  it("UX-12: clicking a clip row in OverlapTimeline focuses that member", async () => {
    const source = file(1, 1920, 1080, 4_000_000);
    source.durationMs = 600_000;
    const clip = file(2, 1280, 720, 1_000_000);
    clip.durationMs = 150_000;
    const overlapGroup: DuplicateGroup = {
      groupId: 503,
      trust: "POSSIBLE",
      bestFileId: null,
      members: [source, clip],
    };
    const overlaps: ClipOverlap[] = [
      {
        clipFileId: 2,
        sourceFileId: 1,
        matchedScenes: 8,
        clipScenes: 10,
        startMs: 60_000,
        endMs: 210_000,
        clipStartMs: 0,
        clipEndMs: 150_000,
      },
    ];
    const { container } = render(CompareView, {
      props: { group: overlapGroup, overlaps, onclose: noop, onexecute: okExecute },
    });
    const rowBtn = container.querySelector(".timeline__list-btn") as HTMLButtonElement;
    expect(rowBtn).not.toBeNull();
    await fireEvent.click(rowBtn);
    expect(screen.getByRole("button", { name: /2\.mp4 기준으로/ })).toHaveAttribute("aria-pressed", "true");
    expect(container.querySelector(".timeline__source")).toHaveTextContent("2.mp4");
  });

  it("renders a neutral extra-similar-others badge only on members with extraSimilarCount > 0", () => {
    const cluster = {
      clusterId: 42,
      representativeTrust: "VERY_LIKELY" as const,
      bestFileId: 1,
      members: [
        { ...group.members[0], groupId: 42, trust: "VERY_LIKELY" as const, extraSimilarCount: 0 },
        { ...group.members[1], groupId: 42, trust: "VERY_LIKELY" as const, extraSimilarCount: 2 },
        { ...group.members[2], groupId: 42, trust: "VERY_LIKELY" as const, extraSimilarCount: 0 },
      ],
      reviewStatus: "UNREVIEWED" as const,
    };
    const { container } = render(CompareView, {
      props: { group, cluster, onclose: noop, onexecute: okExecute },
    });
    const badges = screen.getAllByTestId("member-extra-similar");
    expect(badges).toHaveLength(1);
    expect(badges[0]).toHaveTextContent("유사한 다른 영상 2개 더");
    expect(badges[0]).toHaveClass("member__extra-similar");
    const cards = container.querySelectorAll("article.member");
    expect(within(cards[0] as HTMLElement).queryByTestId("member-extra-similar")).toBeNull();
    expect(within(cards[1] as HTMLElement).getByTestId("member-extra-similar")).toHaveTextContent(
      "유사한 다른 영상 2개 더",
    );
    expect(within(cards[2] as HTMLElement).queryByTestId("member-extra-similar")).toBeNull();
  });

  it("toggles diff-only spec rows when some specs differ and hides the toggle when all specs match", async () => {
    const { container } = render(CompareView, {
      props: { group, onclose: noop, onexecute: okExecute },
    });
    const toggleBtn = screen.getByTestId("compare-diff-toggle");
    expect(toggleBtn).toHaveAttribute("aria-pressed", "false");
    const firstSpecs = container.querySelector("article.member dl.member__specs")!;
    expect(firstSpecs.querySelectorAll(".member__spec--hidden")).toHaveLength(0);

    await fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute("aria-pressed", "true");
    // In `group`, resolution and size differ while duration, bitrate, and codec are identical
    expect(firstSpecs.querySelectorAll(".member__spec--hidden")).toHaveLength(3);
    expect(firstSpecs.querySelectorAll("div.diff:not(.member__spec--hidden)")).toHaveLength(2);

    await fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute("aria-pressed", "false");
    expect(firstSpecs.querySelectorAll(".member__spec--hidden")).toHaveLength(0);

    const exactSameSpecsGroup: DuplicateGroup = {
      groupId: 99,
      trust: "EXACT",
      bestFileId: 10,
      members: [
        { ...file(10, 1920, 1080, 2_000_000), path: "/a/clip.mp4" },
        { ...file(11, 1920, 1080, 2_000_000), path: "/b/clip.mp4" },
      ],
    };
    const exactRender = render(CompareView, {
      props: { group: exactSameSpecsGroup, onclose: noop, onexecute: okExecute },
    });
    expect(within(exactRender.container).queryByTestId("compare-diff-toggle")).toBeNull();
  });
});
