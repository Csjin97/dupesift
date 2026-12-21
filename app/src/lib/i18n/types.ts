export type Locale = "ko" | "en";

export const DEFAULT_LOCALE: Locale = "ko";

export const LOCALE_STORAGE_KEY = "dupesift_locale";

export type TranslationParams = Record<string, string | number>;
