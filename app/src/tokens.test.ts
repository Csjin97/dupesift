import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  COLOR_TOKENS,
  RADIUS_TOKENS,
  SPACING_TOKENS,
  TYPOGRAPHY_TOKENS,
} from "./tokens";

const here = dirname(fileURLToPath(import.meta.url));
const css = readFileSync(resolve(here, "tokens.css"), "utf8");

function parseCssVariables(source: string): Map<string, string> {
  const withoutComments = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const variables = new Map<string, string>();
  let foundRoot = false;

  for (const root of withoutComments.matchAll(/:root\s*\{([\s\S]*?)\}/gi)) {
    foundRoot = true;
    for (const declaration of root[1].matchAll(
      /(--[a-z0-9-]+)\s*:\s*([^;]+);/gi,
    )) {
      variables.set(declaration[1].trim(), declaration[2].trim());
    }
  }

  if (!foundRoot) {
    throw new Error("tokens.css에서 :root 블록을 찾지 못했습니다.");
  }

  return variables;
}

function simpleTokenNames(
  variables: Map<string, string>,
  prefix: string,
): string[] {
  const fullPrefix = `--${prefix}-`;
  return [...variables.keys()]
    .filter((name) => name.startsWith(fullPrefix))
    .map((name) => name.slice(fullPrefix.length))
    .sort();
}

function typographyTokenNames(variables: Map<string, string>): string[] {
  const names = new Set<string>();
  for (const name of variables.keys()) {
    const match = /^--type-(.+)-(?:size|weight|line|tracking|transform)$/.exec(
      name,
    );
    if (match) {
      names.add(match[1]);
    }
  }
  return [...names].sort();
}

const actual = parseCssVariables(css);

describe("CSS variable parser", () => {
  it("주석을 무시하고 여러 :root 블록을 cascade 순서로 합친다", () => {
    const variables = parseCssVariables(`
      /* :root { --color-commented-root: red; } */
      :root {
        --color-example: first;
        /* --color-commented: ignored; */
      }
      :root {
        --color-example: second;
        --space-example: 1rem;
      }
    `);

    expect([...variables.entries()]).toEqual([
      ["--color-example", "second"],
      ["--space-example", "1rem"],
    ]);
  });
});

describe("tokens.ts manifest ↔ tokens.css", () => {
  it("색상 token 이름이 CSS와 일치한다", () => {
    expect([...COLOR_TOKENS].sort()).toEqual(simpleTokenNames(actual, "color"));
  });

  it("간격 token 이름이 CSS와 일치한다", () => {
    expect([...SPACING_TOKENS].sort()).toEqual(simpleTokenNames(actual, "space"));
  });

  it("radius token 이름이 CSS와 일치한다", () => {
    expect([...RADIUS_TOKENS].sort()).toEqual(
      simpleTokenNames(actual, "radius"),
    );
  });

  it("타이포그래피 token 이름과 필수 facet이 CSS와 일치한다", () => {
    expect([...TYPOGRAPHY_TOKENS].sort()).toEqual(
      typographyTokenNames(actual),
    );

    for (const token of TYPOGRAPHY_TOKENS) {
      for (const facet of ["size", "weight", "line", "tracking"]) {
        expect(actual.has(`--type-${token}-${facet}`)).toBe(true);
      }
    }
  });

  it("타이포그래피 크기 토큰(--type-*-size)은 rem을 쓰고 px를 거부한다", () => {
    const offenders: string[] = [];
    for (const token of TYPOGRAPHY_TOKENS) {
      const size = actual.get(`--type-${token}-size`) ?? "";
      if (!/^\d+(?:\.\d+)?rem$/.test(size)) {
        offenders.push(`--type-${token}-size: ${size}`);
      }
      const line = actual.get(`--type-${token}-line`) ?? "";
      if (/px$/i.test(line)) {
        offenders.push(`--type-${token}-line: ${line}`);
      }
    }
    expect(offenders).toEqual([]);
  });

  it("@media 폭은 폰 720px·태블릿 860px 두 기준점만 쓴다", () => {
    const allowed = new Set(["720", "721", "860", "861"]);
    const offenders: string[] = [];
    const walk = (dir: string): void => {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const path = resolve(dir, entry.name);
        if (entry.isDirectory()) walk(path);
        else if (/\.(svelte|css)$/.test(entry.name)) {
          // Every width in the query, not only the last one of `(min-width: …) and (max-width: …)`.
          for (const media of readFileSync(path, "utf8").matchAll(/@media([^{]*)\{/g)) {
            for (const m of media[1].matchAll(/\((?:max|min)-width:\s*(\d+)px\)/g)) {
              if (!allowed.has(m[1])) offenders.push(`${path}: ${m[1]}px`);
            }
          }
        }
      }
    };
    walk(here);
    expect(offenders).toEqual([]);
  });

  it("글자 굵기는 기본 토큰 3개로만 정한다", () => {
    const base = new Set(["body", "display", "strong"]);
    const tokenRef = /^var\(--(?:font-weight-(?:body|display|strong)|type-[a-z0-9-]+-weight)\)$/;
    const offenders: string[] = [];
    for (const [name, value] of actual) {
      const facet = /^--font-weight-(.+)$/.exec(name);
      if (facet && !base.has(facet[1])) offenders.push(`tokens.css: ${name}`);
      if (/^--type-.+-weight$/.test(name) && !/^var\(--font-weight-(?:body|display|strong)\)$/.test(value)) {
        offenders.push(`tokens.css: ${name}: ${value}`);
      }
    }
    const walk = (dir: string): void => {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const path = resolve(dir, entry.name);
        if (entry.isDirectory()) walk(path);
        else if (/\.(svelte|css)$/.test(entry.name) && entry.name !== "tokens.css") {
          for (const m of readFileSync(path, "utf8").matchAll(/font-weight\s*:\s*([^;}]+)/g)) {
            if (!tokenRef.test(m[1].trim())) offenders.push(`${path}: ${m[1].trim()}`);
          }
        }
      }
    };
    walk(here);
    expect(offenders).toEqual([]);
  });

  it("핵심 시각 값의 의도치 않은 변경을 막는다", () => {
    expect(actual.get("--color-primary")).toBe("#da291c");
    expect(actual.get("--font-sans")).toMatch(/^-apple-system, "Segoe UI",/);
    expect(actual.get("--font-weight-display")).toBe("500");
    expect(actual.get("--radius-none")).toBe("0px");
    expect(actual.get("--radius-full")).toBe("9999px");
  });
});
