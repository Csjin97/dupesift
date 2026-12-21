// @vitest-environment jsdom
import { describe, it, expect, beforeEach, vi } from "vitest";
import {
  DEFAULT_LOCALE,
  LOCALE_STORAGE_KEY,
  detectInitialLocale,
  formatDate,
  formatNumber,
  formatTime,
  ko,
  localeStore,
  t,
} from "./index";
import { en } from "./en";

describe("i18n infrastructure", () => {
  beforeEach(() => {
    localeStore.reset();
    try {
      localStorage.clear();
    } catch {
      // ignore
    }
    vi.restoreAllMocks();
  });

  describe("en/ko key parity", () => {
    it("has identical keys in ko and en dictionaries", () => {
      const koKeys = Object.keys(ko).sort();
      const enKeys = Object.keys(en).sort();
      expect(enKeys).toEqual(koKeys);
    });

    it("has non-empty translations for all keys in both dictionaries", () => {
      for (const [key, value] of Object.entries(ko)) {
        expect(value, `ko['${key}'] is empty`).toBeTruthy();
        expect(typeof value).toBe("string");
      }
      for (const [key, value] of Object.entries(en)) {
        expect(value, `en['${key}'] is empty`).toBeTruthy();
        expect(typeof value).toBe("string");
      }
    });
  });

  describe("translation and interpolation", () => {
    it("translates keys in the default Korean locale", () => {
      expect(t("common.cancel")).toBe("취소");
      expect(t("common.close")).toBe("닫기");
    });

    it("translates keys in English when locale is switched", async () => {
      await localeStore.set("en");
      expect(t("common.cancel")).toBe("Cancel");
      expect(t("common.close")).toBe("Close");
    });

    it("interpolates parameters correctly", async () => {
      expect(t("common.seconds", { count: 42 })).toBe("42초");
      await localeStore.set("en");
      expect(t("common.seconds", { count: 42 })).toBe("42s");
    });

    it("interpolates multiple parameters", async () => {
      expect(
        t("delete_messages.conflict_best", { name: "test.mp4", groupId: 10 }),
      ).toBe("파일 'test.mp4'은(는) 그룹 #10에서 보관 추천입니다.");

      await localeStore.set("en");
      expect(
        t("delete_messages.conflict_best", { name: "test.mp4", groupId: 10 }),
      ).toBe("File 'test.mp4' is recommended to keep in group #10.");
    });

    it("falls back to Korean when an English string is missing or empty", async () => {
      await localeStore.set("en");
      const savedEn = en["common.cancel"];
      try {
        // @ts-expect-error simulating runtime missing key
        delete en["common.cancel"];
        expect(t("common.cancel")).toBe("취소");
      } finally {
        en["common.cancel"] = savedEn;
      }
    });
  });

  describe("locale store and persistence", () => {
    it("defaults to Korean", () => {
      expect(localeStore.current).toBe("ko");
    });

    it("persists locale selection to localStorage", () => {
      localeStore.set("en");
      expect(localeStore.current).toBe("en");
      expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe("en");

      localeStore.set("ko");
      expect(localeStore.current).toBe("ko");
      expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe("ko");
    });

    it("resets to default and clears localStorage", () => {
      localeStore.set("en");
      expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe("en");

      localeStore.reset();
      expect(localeStore.current).toBe(DEFAULT_LOCALE);
      expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBeNull();
    });

    it("survives localStorage throw errors safely", () => {
      const setItemSpy = vi
        .spyOn(Storage.prototype, "setItem")
        .mockImplementation(() => {
          throw new Error("QuotaExceededError");
        });

      expect(() => localeStore.set("en")).not.toThrow();
      expect(localeStore.current).toBe("en");
      setItemSpy.mockRestore();
    });

    it("detectInitialLocale uses stored value when present", () => {
      localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      expect(detectInitialLocale()).toBe("en");

      localStorage.setItem(LOCALE_STORAGE_KEY, "ko");
      expect(detectInitialLocale()).toBe("ko");
    });

    it("syncs document.documentElement.lang on initial module load", async () => {
      document.documentElement.lang = "ko";
      localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      vi.resetModules();
      await import("./i18n.svelte.ts");
      expect(document.documentElement.lang).toBe("en");
      localStorage.removeItem(LOCALE_STORAGE_KEY);
      document.documentElement.lang = "ko";
    });

    it("detectInitialLocale falls back to navigator language if starts with en", () => {
      localStorage.removeItem(LOCALE_STORAGE_KEY);
      const originalNavigator = globalThis.navigator;

      try {
        Object.defineProperty(globalThis, "navigator", {
          value: { language: "en-US" },
          configurable: true,
        });
        expect(detectInitialLocale()).toBe("en");

        Object.defineProperty(globalThis, "navigator", {
          value: { language: "ko-KR" },
          configurable: true,
        });
        expect(detectInitialLocale()).toBe("ko");
      } finally {
        Object.defineProperty(globalThis, "navigator", {
          value: originalNavigator,
          configurable: true,
        });
      }
    });
  });

  describe("Intl formatters with active locale", () => {
    it("formats numbers according to the active locale", () => {
      localeStore.set("ko");
      expect(formatNumber(1234567)).toBe("1,234,567");
      localeStore.set("en");
      expect(formatNumber(1234567)).toBe("1,234,567");
    });

    it("formats dates and times according to the active locale", () => {
      const date = new Date(2026, 9, 30, 14, 30, 0);
      localeStore.set("ko");
      const koTime = formatTime(date);
      expect(koTime).toBeTruthy();
      expect(formatDate(date)).toBeTruthy();

      localeStore.set("en");
      const enTime = formatTime(date);
      expect(enTime).toBeTruthy();
    });

    it("U-M-14: reuses cached Intl.NumberFormat instances for identical locale and options", () => {
      const ctorSpy = vi.spyOn(Intl, "NumberFormat");
      localeStore.set("ko");
      // Unique options key ensures a cold cache entry on first call
      const opts: Intl.NumberFormatOptions = { minimumFractionDigits: 3, maximumFractionDigits: 3 };
      expect(formatNumber(12.5, opts)).toBe("12.500");
      expect(formatNumber(99.1, opts)).toBe("99.100");
      expect(formatNumber(0.25, opts)).toBe("0.250");
      expect(ctorSpy).toHaveBeenCalledTimes(1);
      ctorSpy.mockRestore();
    });
  });

  describe("lazy dictionary import failure recovery", () => {
    it("keeps previous locale, does not overwrite localStorage, and reports error when en chunk fails to load", async () => {
      vi.resetModules();
      localStorage.setItem(LOCALE_STORAGE_KEY, "ko");
      document.documentElement.lang = "ko";
      vi.doMock("./en", () => {
        throw new Error("Failed to fetch dynamically imported module: en.js (404)");
      });
      try {
        const [{ localeStore: freshLocale }, { errorStore: freshError }] = await Promise.all([
          import("./i18n.svelte.ts"),
          import("../stores/errorStore.svelte.ts"),
        ]);
        freshError.dismissAll();
        expect(freshLocale.current).toBe("ko");

        await expect(freshLocale.set("en")).resolves.toBeUndefined();

        expect(freshLocale.current).toBe("ko");
        expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe("ko");
        expect(document.documentElement.lang).toBe("ko");
        expect(freshError.errors.length).toBeGreaterThan(0);
        expect(freshError.errors[0].message.length).toBeGreaterThan(0);
      } finally {
        vi.doUnmock("./en");
        localStorage.removeItem(LOCALE_STORAGE_KEY);
        vi.resetModules();
      }
    });

    it("translates errorStore entries stored before the en dictionary finishes loading and awaits en in root layout load", async () => {
      vi.resetModules();
      localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      let resolveEn!: (mod: { en: Record<string, string> }) => void;
      const realEn = en;
      vi.doMock("./en", () => new Promise<{ en: Record<string, string> }>((resolve) => {
        resolveEn = resolve;
      }));
      try {
        const [i18nMod, { errorStore: freshError }, { IpcValidationError }, layoutMod] = await Promise.all([
          import("./i18n.svelte.ts"),
          import("../stores/errorStore.svelte.ts"),
          import("../ipc/validate.ts"),
          import("../../routes/+layout.ts"),
        ]);
        freshError.dismissAll();

        // Before en chunk resolves: report errors that use translation keys
        freshError.reportError(null);
        freshError.reportError(new IpcValidationError("list_clusters", "groups", "expected array"));

        // Root layout load() must wait until saved en dictionary has loaded
        let loadDone = false;
        const loadPromise = Promise.resolve((layoutMod as { load?: () => Promise<void> }).load?.()).then(() => {
          loadDone = true;
        });
        await Promise.resolve();
        expect(loadDone).toBe(false);

        // Now resolve the deferred en chunk
        resolveEn({ en: realEn });
        await loadPromise;
        expect(loadDone).toBe(true);

        // First render after load() has English translations immediately
        expect(i18nMod.t("common.cancel")).toBe(realEn["common.cancel"]);
        // Errors stored before en loaded must now display in English, not stay Korean
        expect(freshError.errors[0].message).toBe(realEn["common.unknown_error"]);
        expect(freshError.errors[1].message).toBe(
          realEn["error.ipc_validation"].replaceAll("{field}", "groups"),
        );
      } finally {
        vi.doUnmock("./en");
        localStorage.removeItem(LOCALE_STORAGE_KEY);
        vi.resetModules();
      }
    });
  });
});
