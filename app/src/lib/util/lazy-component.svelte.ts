export interface LazyComponent<T> {
  readonly component: T | null;
  ensure(): Promise<T>;
}

/**
 * Dynamically loads a component once on demand, deduplicating concurrent calls
 * and resetting the in-flight slot on failure so callers can retry.
 */
export function createLazyComponent<T>(loader: () => Promise<T>): LazyComponent<T> {
  let loaded = $state.raw<T | null>(null);
  let inFlight: Promise<T> | null = null;

  function ensure(): Promise<T> {
    if (loaded) return Promise.resolve(loaded);
    if (!inFlight) {
      inFlight = loader()
        .then((component) => {
          loaded = component;
          return component;
        })
        .catch((err) => {
          inFlight = null;
          throw err;
        });
    }
    return inFlight;
  }

  return {
    get component() {
      return loaded;
    },
    ensure,
  };
}
