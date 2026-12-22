# dupesift UI (SvelteKit 5 SPA & Web Dashboard)

Web frontend for the dupesift deduplication engine. Built with **SvelteKit 5 + Vite + strict TypeScript** (`@sveltejs/adapter-static` SPA mode, `ssr=false` / `prerender=true`).

In the v0.3.0 architecture, the built static assets (`app/dist`) are embedded directly into the single binary (`dupesift-server`) via `rust-embed` and served over HTTP (`http://localhost:8080`). The frontend communicates with the server via HTTP/RPC (`/api/rpc/*`) using Bearer authentication tokens when exposed to the network.

---

## Architecture & Layout

```
app/
  dist/                  Production static assets embedded into dupesift-server
  src/
    app.html, app.css    SvelteKit HTML template + global base styles
    daemon.ts            Protocol types, command gating, and response parsing
    routes/
      +layout.svelte     Root layout and global providers
      (app)/             Main application pages:
        +page.svelte     Duplicate review, cluster cards, comparison view
        options/         Folder management, CPU throttle, scanning options
      playground/        UI component testbed and token playground
    lib/
      components/        Svelte 5 UI components:
                         - ClusterCard: Duplicate group display with thumbnails
                         - CompareView: Side-by-side video comparison and playback
                         - DeleteDialog / BulkDeleteDialog: Safe trash & permanent delete workflows
                         - FolderPickerModal: Web-native directory explorer (with OS popup support)
                         - 대시보드: 처리 속도·ETA·자원 사용량과 실패 파일 재시도
                         - VirtualList: Windowed virtual scrolling for large libraries
      data/              Data source layer (RpcDataSource / MockDataSource)
      ipc/               RPC client (`rpc.ts` -> `invokeSafe`), validation, and trace logging
      model/             Pure logic: types, formatting, best-copy selection, and safe-delete rules
      stores/            Svelte reactive stores for state management
```

---

## Development

### Prerequisites
* **Node.js 24.15+** (or later LTS)
* **Rust 1.92+** (for building `dupesift-server`)

### Commands

```sh
cd app

# 1. Install dependencies
npm install

# 2. Run unit & component tests (Vitest)
npm test

# 3. Type-check & Svelte diagnostic validation
npm run check

# 4. Build production static bundle (outputs to app/dist)
npm run build

# 5. Local Vite development server (hot module reload)
npm run dev
```

---

## Serving with `dupesift-server`

After running `npm run build`, the compiled assets in `app/dist` are bundled into the server binary:

```sh
# From the repository root
cargo build -p dupesift-server --release
```

The resulting executable `target/release/dupesift-server.exe` contains the complete Web UI and backend indexing engine in a single self-contained binary.
