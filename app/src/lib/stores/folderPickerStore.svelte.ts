import {
  listDirectories,
  registerWebFolderPicker,
  type BrowseDirectoryResult,
  type DirectoryEntry,
} from "../ipc/rpc";
import { t, translateCode } from "../i18n";
import { normalizeError } from "../errors/normalizeError";

let isOpen = $state(false);
let currentPath = $state("");
let basePath = $state("");
let parentPath = $state<string | null>(null);
let entries = $state<DirectoryEntry[]>([]);
let selectedPath = $state("");
let loading = $state(false);
let error = $state<string | null>(null);

let activeResolver: ((path: string | null) => void) | null = null;
let navSeq = 0;

export const folderPickerStore = {
  get isOpen(): boolean {
    return isOpen;
  },
  get currentPath(): string {
    return currentPath;
  },
  get basePath(): string {
    return basePath;
  },
  get parentPath(): string | null {
    return parentPath;
  },
  get entries(): DirectoryEntry[] {
    return entries;
  },
  get selectedPath(): string {
    return selectedPath;
  },
  get loading(): boolean {
    return loading;
  },
  get error(): string | null {
    return error;
  },

  open(initialPath?: string): Promise<string | null> {
    if (activeResolver) {
      activeResolver(null);
      activeResolver = null;
    }

    isOpen = true;
    currentPath = "";
    parentPath = null;
    entries = [];
    error = null;
    selectedPath = "";

    const { promise, resolve } = Promise.withResolvers<string | null>();
    activeResolver = resolve;

    void this.navigateTo(initialPath);

    return promise;
  },

  async navigateTo(path?: string): Promise<void> {
    const seq = ++navSeq;
    loading = true;
    error = null;
    try {
      const res: BrowseDirectoryResult = await listDirectories(path);
      if (seq !== navSeq || !isOpen) return;
      currentPath = res.currentPath;
      basePath = res.basePath;
      parentPath = res.parentPath;
      entries = res.entries;
      selectedPath = res.currentPath;
      if (!res.exists || !res.readable) {
        error =
          translateCode("folder_picker", res.code, res.params) ||
          res.error ||
          t("folder_picker.error_open");
      }
    } catch (err) {
      if (seq !== navSeq || !isOpen) return;
      error = t("folder_picker.error_load", { error: normalizeError(err).message });
    } finally {
      if (seq === navSeq) {
        loading = false;
      }
    }
  },

  select(path: string): void {
    selectedPath = path;
  },

  confirm(): void {
    if (loading || error) return;
    const chosen = selectedPath || currentPath;
    if (!chosen) return;
    navSeq += 1;
    loading = false;
    isOpen = false;
    if (activeResolver) {
      activeResolver(chosen);
      activeResolver = null;
    }
  },

  cancel(): void {
    navSeq += 1;
    loading = false;
    isOpen = false;
    if (activeResolver) {
      activeResolver(null);
      activeResolver = null;
    }
  },
};

// rpc.ts의 webFolderPickerHandler에 자동 등록
registerWebFolderPicker((initialPath) => folderPickerStore.open(initialPath));
