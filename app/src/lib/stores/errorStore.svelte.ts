
import { normalizeError, type Severity } from "../errors/normalizeError";
import { t, type TranslationKey, type TranslationParams } from "../i18n";

export interface ErrorEntry {
  id: number;
  message: string;
  severity: Severity;
  count: number;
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

const MAX_ERRORS = 10;

let nextId = 0;

let entries = $state<StoredErrorEntry[]>([]);

const resolvedEntries = $derived<ErrorEntry[]>(
  entries.map((entry) => ({
    id: entry.id,
    message: entry.messageKey ? t(entry.messageKey, entry.messageParams) : entry.rawMessage,
    severity: entry.severity,
    count: entry.count,
  })),
);

export const errorStore = {

  get errors(): ErrorEntry[] {
    return resolvedEntries;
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


  dismiss(id: number): void {
    entries = entries.filter((e) => e.id !== id);
  },


  dismissAll(): void {
    entries = [];
  },
};
