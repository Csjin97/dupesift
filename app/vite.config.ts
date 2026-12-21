import { readFileSync } from "node:fs";
import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import { vitePreprocess } from "@sveltejs/vite-plugin-svelte";
import { svelteTesting } from "@testing-library/svelte/vite";
import { defineConfig } from "vitest/config";

const pkg = JSON.parse(
  readFileSync(new URL("./package.json", import.meta.url), "utf8"),
) as { version: string };

export default defineConfig({
  define: {
    __APP_VERSION__: JSON.stringify(pkg.version),
  },
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  plugins: [
    // SvelteKit 3 reads its configuration here; svelte.config.js is no longer used.
    sveltekit({
      preprocess: vitePreprocess({ style: false }),
      adapter: adapter({
        pages: "dist",
        assets: "dist",
        fallback: "200.html",
        precompress: true,
        strict: true,
      }),
    }),
    svelteTesting(),
  ],
  test: {
    // 순수 로직 테스트는 node에서 돈다. DOM이 필요한 파일은 첫 줄에
    // `// @vitest-environment jsdom`을 둔다.
    environment: "node",
    include: ["src/**/*.{test,spec}.{js,ts}"],
    setupFiles: ["./vitest-setup.ts"],
    maxWorkers: 2,
  },
});
