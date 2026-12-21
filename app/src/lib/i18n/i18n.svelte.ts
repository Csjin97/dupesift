import {
  DEFAULT_LOCALE,
  LOCALE_STORAGE_KEY,
  type Locale,
  type TranslationParams,
} from "./types";
import { ko, type TranslationKey } from "./ko";
import { errorStore } from "../stores/errorStore.svelte";
import { safeStorageGet, safeStorageRemove, safeStorageSet } from "../data/safe-storage";

export function detectInitialLocale(): Locale {
  const stored = safeStorageGet(LOCALE_STORAGE_KEY);
  if (stored === "ko" || stored === "en") {
    return stored;
  }

  try {
    if (
      typeof navigator !== "undefined" &&
      typeof navigator.language === "string" &&
      navigator.language.toLowerCase().startsWith("en")
    ) {
      return "en";
    }
  } catch {
    // ignore
  }

  return DEFAULT_LOCALE;
}

const initialLocale = detectInitialLocale();
let currentLocale = $state<Locale>(initialLocale);
let enDict = $state.raw<Record<TranslationKey, string> | null>(null);
let enLoadPromise: Promise<Record<TranslationKey, string>> | null = null;

function ensureEnLoaded(): Promise<Record<TranslationKey, string>> {
  if (enDict) return Promise.resolve(enDict);
  if (!enLoadPromise) {
    enLoadPromise = import("./en")
      .then((mod) => {
        enDict = mod.en;
        return mod.en;
      })
      .catch((err) => {
        enLoadPromise = null;
        throw err;
      });
  }
  return enLoadPromise;
}

if (initialLocale === "en") {
  void ensureEnLoaded().catch(() => {});
}

export function ensureLocaleReady(): Promise<void> {
  if (currentLocale === "en" && !enDict) {
    return ensureEnLoaded().then(
      () => undefined,
      () => undefined,
    );
  }
  return Promise.resolve();
}

try {
  if (typeof document !== "undefined" && document.documentElement) {
    document.documentElement.lang = initialLocale;
  }
} catch {
  // ignore
}

export const localeStore = {
  get current(): Locale {
    return currentLocale;
  },

  set(locale: Locale): Promise<void> {
    const commit = () => {
      currentLocale = locale;
      safeStorageSet(LOCALE_STORAGE_KEY, locale);
      try {
        if (typeof document !== "undefined" && document.documentElement) {
          document.documentElement.lang = locale;
        }
      } catch {
        // ignore
      }
    };
    if (locale === "en" && !enDict) {
      return ensureEnLoaded().then(
        () => {
          commit();
        },
        (err) => {
          errorStore.reportError(err);
        },
      );
    }
    commit();
    return Promise.resolve();
  },

  reset(locale: Locale = DEFAULT_LOCALE): Promise<void> {
    const commit = () => {
      currentLocale = locale;
      safeStorageRemove(LOCALE_STORAGE_KEY);
      try {
        if (typeof document !== "undefined" && document.documentElement) {
          document.documentElement.lang = locale;
        }
      } catch {
        // ignore
      }
    };
    if (locale === "en" && !enDict) {
      return ensureEnLoaded().then(
        () => {
          commit();
        },
        (err) => {
          errorStore.reportError(err);
        },
      );
    }
    commit();
    return Promise.resolve();
  },
};

export function t(
  key: TranslationKey,
  params?: TranslationParams,
): string {
  const loc = localeStore.current;
  const dict = loc === "en" ? (enDict ?? ko) : ko;
  let text: string = dict[key] || ko[key] || (key as string);
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      text = text.replaceAll(`{${k}}`, String(v));
    }
  }
  return text;
}

const MAX_FORMATTER_CACHE = 64;
const numberFormatCache = new Map<string, Intl.NumberFormat>();
const dateTimeFormatCache = new Map<string, Intl.DateTimeFormat>();

function getNumberFormatter(
  locale: Locale,
  options?: Intl.NumberFormatOptions,
): Intl.NumberFormat {
  const key = options ? `${locale}|${JSON.stringify(options)}` : locale;
  let formatter = numberFormatCache.get(key);
  if (!formatter) {
    if (numberFormatCache.size >= MAX_FORMATTER_CACHE) {
      numberFormatCache.clear();
    }
    formatter = new Intl.NumberFormat(locale, options);
    numberFormatCache.set(key, formatter);
  }
  return formatter;
}

function getDateTimeFormatter(
  locale: Locale,
  options?: Intl.DateTimeFormatOptions,
): Intl.DateTimeFormat {
  const key = options ? `${locale}|${JSON.stringify(options)}` : locale;
  let formatter = dateTimeFormatCache.get(key);
  if (!formatter) {
    if (dateTimeFormatCache.size >= MAX_FORMATTER_CACHE) {
      dateTimeFormatCache.clear();
    }
    formatter = new Intl.DateTimeFormat(locale, options);
    dateTimeFormatCache.set(key, formatter);
  }
  return formatter;
}

const DEFAULT_TIME_OPTIONS: Intl.DateTimeFormatOptions = {
  hour: "2-digit",
  minute: "2-digit",
};

export function formatNumber(
  value: number,
  options?: Intl.NumberFormatOptions,
): string {
  return getNumberFormatter(localeStore.current, options).format(value);
}

export function formatDate(
  value: Date | number,
  options?: Intl.DateTimeFormatOptions,
): string {
  const d = typeof value === "number" ? new Date(value) : value;
  return getDateTimeFormatter(localeStore.current, options).format(d);
}

export function formatTime(
  value: Date | number,
  options?: Intl.DateTimeFormatOptions,
): string {
  const d = typeof value === "number" ? new Date(value) : value;
  const resolved = options ? { ...DEFAULT_TIME_OPTIONS, ...options } : DEFAULT_TIME_OPTIONS;
  return getDateTimeFormatter(localeStore.current, resolved).format(d);
}

export function hasTranslationKey(key: string): key is TranslationKey {
  return key in ko;
}

/** Translates `<prefix>.<code.toLowerCase()>`, or `undefined` when no key exists. */
export function translateCode(
  prefix: string,
  code: string | null | undefined,
  params?: TranslationParams | null,
): string | undefined {
  if (!code) return undefined;
  const key = `${prefix}.${code.toLowerCase()}`;
  return hasTranslationKey(key) ? t(key, params ?? undefined) : undefined;
}

/** Translates a server error `code` (`server_errors.<code>`), or `undefined` when no key exists. */
export function translateServerError(
  code: string | null | undefined,
  params?: TranslationParams | null,
): string | undefined {
  return translateCode("server_errors", code, params);
}
