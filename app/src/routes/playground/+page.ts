import { error } from "@sveltejs/kit";
import { dev } from "$app/env";

export const prerender = false;

export function load(): void {
  if (!dev) error(404, "Not Found");
}
