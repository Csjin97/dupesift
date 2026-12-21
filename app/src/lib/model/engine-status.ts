import { t } from "../i18n";

export interface EngineStatus {
  state: "starting" | "running" | "degraded" | "shutting_down" | "failed";
  message: string | null;
  ffmpeg_available: boolean;
  db_accessible: boolean;
  matching?: boolean;
}

export function engineStatusLabel(status: EngineStatus): string | null {
  switch (status.state) {
    case "starting":
      return t("engine_status.starting");
    case "failed":
      return t("engine_status.failed");
    case "degraded":
      return t("engine_status.degraded");
    case "shutting_down":
      return t("engine_status.shutting_down");
    case "running":
      return null;
  }
}
