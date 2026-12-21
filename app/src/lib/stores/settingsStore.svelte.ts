import { defaultSettings, loadSettings, type Settings } from "#lib/data/settings.ts";

interface SettingsState {
  current: Settings;
  loaded: boolean;
}

const state = $state<SettingsState>({
  current: defaultSettings(),
  loaded: false,
});

let inFlight: Promise<Settings> | null = null;
let generation = 0;

function startFetch(): Promise<Settings> {
  const myGen = ++generation;
  const promise = (async () => {
    try {
      const loaded = await loadSettings();
      if (myGen === generation) {
        state.current = loaded;
        state.loaded = true;
        return loaded;
      }
      return state.current;
    } finally {
      if (myGen === generation) {
        inFlight = null;
      }
    }
  })();
  inFlight = promise;
  return promise;
}

async function load(): Promise<Settings> {
  if (state.loaded) {
    return state.current;
  }
  if (inFlight) {
    return inFlight;
  }
  return startFetch();
}

async function reload(): Promise<Settings> {
  state.loaded = false;
  return startFetch();
}

function update(newSettings: Settings): void {
  generation++;
  state.current = newSettings;
  state.loaded = true;
  inFlight = null;
}

function reset(): void {
  generation++;
  state.current = defaultSettings();
  state.loaded = false;
  inFlight = null;
}

export const settingsStore = {
  get current(): Settings {
    return state.current;
  },
  get loaded(): boolean {
    return state.loaded;
  },
  load,
  reload,
  update,
  reset,
};
