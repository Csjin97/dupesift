
import { normalizeError, type Severity } from "../errors/normalizeError";
import { t, type TranslationKey, type TranslationParams } from "../i18n";

export interface ErrorEntry {
  id: number;
  message: string;
  severity: Severity;
  count: number;
}

export type NoticeSeverity = "success" | "info";

export interface NoticeEntry {
  id: number;
  message: string;
  severity: NoticeSeverity;
}

interface StoredErrorEntry {
  id: number;
  dedupeKey: string;
  rawMessage: string;
  messageKey?: TranslationKey;
  messageParams?: TranslationParams;
  severity: Severity;
  count: number;
}

interface StoredNoticeEntry {
  id: number;
  dedupeKey: string;
  rawMessage: string;
  messageKey?: TranslationKey;
  messageParams?: TranslationParams;
  severity: NoticeSeverity;
  durationMs: number;
}

const MAX_ERRORS = 10;
const MAX_NOTICES = 4;
const DEFAULT_NOTICE_DURATION_MS = 3500;

let nextId = 0;

let entries = $state<StoredErrorEntry[]>([]);
let noticeEntries = $state<StoredNoticeEntry[]>([]);
const noticeTimers = new Map<number, ReturnType<typeof setTimeout>>();

const resolvedEntries = $derived<ErrorEntry[]>(
  entries.map((entry) => ({
    id: entry.id,
    message: entry.messageKey ? t(entry.messageKey, entry.messageParams) : entry.rawMessage,
    severity: entry.severity,
    count: entry.count,
  })),
);

const resolvedNotices = $derived<NoticeEntry[]>(
  noticeEntries.map((entry) => ({
    id: entry.id,
    message: entry.messageKey ? t(entry.messageKey, entry.messageParams) : entry.rawMessage,
    severity: entry.severity,
  })),
);

function clearNoticeTimer(id: number): void {
  const timer = noticeTimers.get(id);
  if (timer !== undefined) {
    clearTimeout(timer);
    noticeTimers.delete(id);
  }
}

function scheduleNoticeTimer(id: number, durationMs: number): void {
  clearNoticeTimer(id);
  if (durationMs <= 0) return;
  const timer = setTimeout(() => {
    noticeTimers.delete(id);
    noticeEntries = noticeEntries.filter((n) => n.id !== id);
  }, durationMs);
  noticeTimers.set(id, timer);
}

export const errorStore = {

  get errors(): ErrorEntry[] {
    return resolvedEntries;
  },

  get notices(): NoticeEntry[] {
    return resolvedNotices;
  },

  reportError(input: unknown): void {
    const { message, severity, messageKey, messageParams } = normalizeError(input);
    const dedupeKey = messageKey
      ? `key:${messageKey}:${messageParams ? JSON.stringify(messageParams) : ""}`
      : `msg:${message}`;
    const idx = entries.findIndex((e) => e.dedupeKey === dedupeKey);
    if (idx !== -1) {
      entries = entries.map((e, i) =>
        i === idx ? { ...e, count: e.count + 1 } : e,
      );
      return;
    }
    const entry: StoredErrorEntry = {
      id: nextId++,
      dedupeKey,
      rawMessage: message,
      messageKey,
      messageParams,
      severity,
      count: 1,
    };
    entries = [...entries, entry];
    if (entries.length > MAX_ERRORS) {
      entries = entries.slice(1);
    }
  },

  notify(
    input: string | { key: TranslationKey; params?: TranslationParams },
    options: { severity?: NoticeSeverity; durationMs?: number } = {},
  ): number {
    const severity: NoticeSeverity = options.severity ?? "success";
    const durationMs = options.durationMs ?? DEFAULT_NOTICE_DURATION_MS;
    const messageKey = typeof input === "string" ? undefined : input.key;
    const messageParams = typeof input === "string" ? undefined : input.params;
    const rawMessage = typeof input === "string" ? input : t(input.key, input.params);
    const dedupeKey = messageKey
      ? `${severity}:key:${messageKey}:${messageParams ? JSON.stringify(messageParams) : ""}`
      : `${severity}:msg:${rawMessage}`;

    const existing = noticeEntries.find((n) => n.dedupeKey === dedupeKey);
    if (existing) {
      scheduleNoticeTimer(existing.id, durationMs);
      return existing.id;
    }

    const id = nextId++;
    const entry: StoredNoticeEntry = {
      id,
      dedupeKey,
      rawMessage,
      messageKey,
      messageParams,
      severity,
      durationMs,
    };
    let nextList = [...noticeEntries, entry];
    while (nextList.length > MAX_NOTICES) {
      const evicted = nextList.shift();
      if (evicted) clearNoticeTimer(evicted.id);
    }
    noticeEntries = nextList;
    scheduleNoticeTimer(id, durationMs);
    return id;
  },

  pauseNotice(id: number): void {
    clearNoticeTimer(id);
  },

  resumeNotice(id: number): void {
    const entry = noticeEntries.find((n) => n.id === id);
    if (entry) {
      scheduleNoticeTimer(entry.id, entry.durationMs);
    }
  },

  dismissNotice(id: number): void {
    clearNoticeTimer(id);
    noticeEntries = noticeEntries.filter((n) => n.id !== id);
  },

  dismiss(id: number): void {
    entries = entries.filter((e) => e.id !== id);
  },

  dismissAll(): void {
    for (const timer of noticeTimers.values()) {
      clearTimeout(timer);
    }
    noticeTimers.clear();
    entries = [];
    noticeEntries = [];
  },
};
