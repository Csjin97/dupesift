import { translateServerError } from "../i18n";
import { parseWireErrorBody } from "./validate";

export interface ParsedServerError {
  message: string | undefined;
  code?: string;
  params?: Record<string, string>;
}

/**
 * Reads an HTTP error response body once, parses JSON `{ code, params, error, detail }`
 * when present, and translates `code` via `server_errors.*`.
 */
export async function parseServerErrorResponse(
  res: Response,
  options?: { allowPlainTextFallback?: boolean },
): Promise<ParsedServerError> {
  let rawText = "";
  try {
    rawText = await res.text();
  } catch {
    return { message: undefined };
  }
  if (!rawText || !rawText.trim()) {
    return { message: undefined };
  }
  try {
    const body = parseWireErrorBody(JSON.parse(rawText));
    const translated = translateServerError(body.code, body.params);
    return {
      message: translated ?? body.error ?? body.detail,
      code: body.code,
      params: body.params,
    };
  } catch {
    return {
      message: options?.allowPlainTextFallback ? rawText : undefined,
    };
  }
}
