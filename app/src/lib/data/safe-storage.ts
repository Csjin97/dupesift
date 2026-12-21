function resolveLocalStorage(): Storage | null {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
    if (typeof localStorage !== "undefined") {
      return localStorage;
    }
  } catch {
    // Accessing window.localStorage can throw SecurityError in restricted browsing contexts.
  }
  return null;
}

export function safeStorageGet(key: string): string | null {
  const storage = resolveLocalStorage();
  if (!storage) return null;
  try {
    return storage.getItem(key);
  } catch {
    return null;
  }
}

export function safeStorageSet(key: string, value: string): void {
  const storage = resolveLocalStorage();
  if (!storage) return;
  try {
    storage.setItem(key, value);
  } catch {
    // Ignore SecurityError / QuotaExceededError in storage-restricted contexts.
  }
}

export function safeStorageRemove(key: string): void {
  const storage = resolveLocalStorage();
  if (!storage) return;
  try {
    storage.removeItem(key);
  } catch {
    // Ignore SecurityError in storage-restricted contexts.
  }
}
