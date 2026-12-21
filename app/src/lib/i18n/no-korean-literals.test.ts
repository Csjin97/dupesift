import { describe, expect, it } from "vitest";
import * as fs from "node:fs";
import * as path from "node:path";

/**
 * Guard test ensuring user-visible strings in app/src are extracted to i18n.
 * Fails if any Korean literal appears in app/src outside i18n/, comments, and tests.
 */
describe("i18n Korean literal guard", () => {
  const HANGUL_REGEX = /[\uac00-\ud7a3\u3131-\u318e]/;

  function walk(dir: string): string[] {
    const results: string[] = [];
    const entries = fs.readdirSync(dir, { withFileTypes: true });
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        results.push(...walk(full));
      } else {
        results.push(full.replace(/\\/g, "/"));
      }
    }
    return results;
  }

  function isTestFile(filePath: string): boolean {
    return (
      filePath.endsWith(".test.ts") ||
      filePath.endsWith(".test.js") ||
      filePath.endsWith(".spec.ts") ||
      filePath.endsWith(".spec.js") ||
      filePath.endsWith(".fixture.svelte") ||
      filePath.includes("/__tests__/")
    );
  }

  function stripComments(source: string, isSvelte: boolean): string {
    let result = "";
    let i = 0;
    const n = source.length;

    while (i < n) {
      if (isSvelte && source.startsWith("<!--", i)) {
        const end = source.indexOf("-->", i + 4);
        if (end === -1) break;
        const lines = source.slice(i, end + 3).split("\n").length - 1;
        result += "\n".repeat(lines);
        i = end + 3;
        continue;
      }

      if (source.startsWith("/*", i)) {
        const end = source.indexOf("*/", i + 2);
        if (end === -1) break;
        const lines = source.slice(i, end + 2).split("\n").length - 1;
        result += "\n".repeat(lines);
        i = end + 2;
        continue;
      }

      if (source.startsWith("//", i)) {
        const end = source.indexOf("\n", i + 2);
        if (end === -1) break;
        result += "\n";
        i = end + 1;
        continue;
      }

      if (source[i] === '"' || source[i] === "'" || source[i] === "`") {
        const quote = source[i];
        let j = i + 1;
        while (j < n && source[j] !== quote) {
          if (source[j] === "\\") j++;
          j++;
        }
        result += source.slice(i, j + 1);
        i = j + 1;
        continue;
      }

      result += source[i];
      i++;
    }

    return result;
  }

  it("finds no Korean literals in app/src outside i18n, comments, and tests", () => {
    // Resolve app/src relative to repo root
    const srcDir = path.resolve(__dirname, "../../");
    const allFiles = walk(srcDir);
    const violations: { file: string; line: number; text: string }[] = [];

    for (const f of allFiles) {
      // Normalize to relative path with forward slashes starting with app/src/
      const relPath = "app/src/" + path.relative(srcDir, f).replace(/\\/g, "/");

      if (relPath.startsWith("app/src/lib/i18n/")) continue;
      if (isTestFile(relPath)) continue;
      if (relPath.endsWith(".css")) continue;

      const content = fs.readFileSync(f, "utf8");
      const stripped = stripComments(content, relPath.endsWith(".svelte"));

      const lines = stripped.split("\n");
      lines.forEach((line, idx) => {
        if (HANGUL_REGEX.test(line)) {
          violations.push({
            file: relPath,
            line: idx + 1,
            text: line.trim(),
          });
        }
      });
    }

    expect(
      violations,
      `Found Korean string literals in app/src:\n` +
        violations.map((v) => `  ${v.file}:${v.line} -> ${v.text}`).join("\n"),
    ).toEqual([]);
  });
});
