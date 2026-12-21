import { error } from "@sveltejs/kit";
import { dev } from "$app/env";

// 디자인 토큰 확인 화면(개발용)은 배포본에서 열지 않는다. `npm run verify:visual`은 개발 서버에서 확인한다.
export const prerender = false;

export function load(): void {
  if (!dev) error(404, "Not Found");
}
