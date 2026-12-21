import { ensureLocaleReady } from "#lib/i18n/index.ts";

export const prerender = true;
export const ssr = false;

export async function load(): Promise<void> {
  await ensureLocaleReady();
}
