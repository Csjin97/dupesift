const state = $state({
  confirmOpen: false,
  error: "",
});

function request(): void {
  state.error = "";
  state.confirmOpen = true;
}

function close(): void {
  state.confirmOpen = false;
  state.error = "";
}

function setError(message: string): void {
  state.error = message;
}

export const shutdownStore = {
  get confirmOpen(): boolean {
    return state.confirmOpen;
  },
  set confirmOpen(open: boolean) {
    state.confirmOpen = open;
    if (!open) state.error = "";
  },
  get error(): string {
    return state.error;
  },
  request,
  close,
  setError,
};
