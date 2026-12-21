import os from "node:os";
import { execFileSync } from "node:child_process";

export interface CpuUsageSnapshot {
  idle: number;
  total: number;
}

export function getCpuSnapshot(): CpuUsageSnapshot {
  const cpus = os.cpus();
  let idle = 0;
  let total = 0;
  for (const c of cpus) {
    idle += c.times.idle;
    total += c.times.user + c.times.nice + c.times.sys + c.times.irq + c.times.idle;
  }
  return { idle, total };
}

export function calculateCpuPercent(start: CpuUsageSnapshot, end: CpuUsageSnapshot): number {
  const idleDiff = end.idle - start.idle;
  const totalDiff = end.total - start.total;
  if (totalDiff <= 0) return 0;
  const usage = (1 - idleDiff / totalDiff) * 100;
  return Math.max(0, Math.min(100, Math.round(usage * 10) / 10));
}

export async function sampleCpuUsage(
  start: CpuUsageSnapshot,
  end: CpuUsageSnapshot,
  minSampleMs = 100,
): Promise<number> {
  let finalEnd = end;
  if (finalEnd.total - start.total < minSampleMs) {
    await new Promise((resolve) => setTimeout(resolve, minSampleMs));
    finalEnd = getCpuSnapshot();
  }
  return calculateCpuPercent(start, finalEnd);
}

export interface HeavyProcessCounts {
  cargo: number;
  rustc: number;
  node: number;
  vitest: number;
  chrome: number;
}

export function getHeavyProcessCounts(): HeavyProcessCounts {
  const counts: HeavyProcessCounts = { cargo: 0, rustc: 0, node: 0, vitest: 0, chrome: 0 };
  try {
    if (process.platform === "win32") {
      const tasklist = execFileSync("tasklist.exe", ["/fo", "csv", "/nh"], {
        encoding: "utf8",
        timeout: 5000,
      });
      for (const line of tasklist.split("\n")) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        const comma = trimmed.indexOf(",");
        const rawName = (comma > 0 ? trimmed.slice(0, comma) : trimmed).replace(/^"|"$/g, "").toLowerCase();
        if (rawName === "cargo.exe") counts.cargo++;
        else if (rawName === "rustc.exe") counts.rustc++;
        else if (rawName === "chrome.exe") counts.chrome++;
        else if (rawName === "node.exe") counts.node++;
      }
      if (counts.node > 0) {
        try {
          const wmic = execFileSync(
            "wmic.exe",
            ["process", "where", "name='node.exe'", "get", "commandline"],
            { encoding: "utf8", timeout: 3000 },
          );
          for (const line of wmic.split("\n")) {
            if (line.toLowerCase().includes("vitest")) counts.vitest++;
          }
        } catch {
          // Ignore wmic errors in restricted environments.
        }
      }
    } else {
      const out = execFileSync("ps", ["-eo", "comm,args"], { encoding: "utf8", timeout: 5000 });
      for (const line of out.split("\n")) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        const parts = trimmed.split(/\s+/);
        const comm = parts[0].toLowerCase();
        if (comm === "cargo") counts.cargo++;
        else if (comm === "rustc") counts.rustc++;
        else if (comm === "chrome" || comm === "chromium") counts.chrome++;
        else if (comm === "node") {
          counts.node++;
          if (trimmed.toLowerCase().includes("vitest")) counts.vitest++;
        }
      }
    }
  } catch (err) {
    console.error("Failed to get heavy process counts:", err);
  }
  return counts;
}
