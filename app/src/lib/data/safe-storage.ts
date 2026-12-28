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

function resolveSessionStorage(): Storage | null {
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      return window.sessionStorage;
    }
    if (typeof sessionStorage !== "undefined") {
      return sessionStorage;
    }
  } catch {
    // Accessing window.sessionStorage can throw SecurityError in restricted browsing contexts.
  }
  return null;
}

export function safeSessionStorageGet(key: string): string | null {
  const storage = resolveSessionStorage();
  if (!storage) return null;
  try {
    return storage.getItem(key);
  } catch {
    return null;
  }
}

export function safeSessionStorageSet(key: string, value: string): void {
  const storage = resolveSessionStorage();
  if (!storage) return;
  try {
    storage.setItem(key, value);
  } catch {
    // Ignore SecurityError / QuotaExceededError in storage-restricted contexts.
  }
}

export function safeSessionStorageRemove(key: string): void {
  const storage = resolveSessionStorage();
  if (!storage) return;
  try {
    storage.removeItem(key);
  } catch {
    // Ignore SecurityError in storage-restricted contexts.
  }
}
