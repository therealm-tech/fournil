import type { z } from "zod";
import { logger } from "../log";

/**
 * A failed API call: its HTTP status, the problem's `type` and `detail` when the body had
 * them, and the seconds `Retry-After` asks to wait.
 */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly kind: string | undefined,
    readonly retryAfter?: number,
    readonly detail?: string,
  ) {
    super(`the API answered ${status}${kind ? ` (${kind})` : ""}`);
    this.name = "ApiError";
  }
}

export type Query = Record<string, string | number | boolean | null | undefined>;

/** Percent-encodes each segment, as the API wants its opaque ids. */
export function apiPath(...segments: string[]): string {
  return `/api/v1/${segments.map(encodeURIComponent).join("/")}`;
}

/** A resource of the workspace `slug`. */
export function workspaceApiPath(slug: string, ...segments: string[]): string {
  return apiPath("workspaces", slug, ...segments);
}

export function withQuery(path: string, query: Query = {}): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== undefined && value !== null && value !== "") {
      params.set(key, String(value));
    }
  }
  const search = params.toString();
  return search ? `${path}?${search}` : path;
}

interface Problem {
  kind?: string;
  detail?: string;
}

async function problem(response: Response): Promise<Problem> {
  try {
    const body: unknown = await response.json();
    if (body !== null && typeof body === "object") {
      return {
        ...("type" in body ? { kind: String(body.type) } : {}),
        ...("detail" in body && typeof body.detail === "string" ? { detail: body.detail } : {}),
      };
    }
  } catch {
    return {};
  }
  return {};
}

/** Reads a resource, and checks that it has the shape the contract gives it. */
export async function getJson<Schema extends z.ZodType>(
  url: string,
  schema: Schema,
  signal?: AbortSignal,
): Promise<z.infer<Schema>> {
  const response = await fetch(url, {
    credentials: "same-origin",
    headers: { Accept: "application/json" },
    ...(signal ? { signal } : {}),
  });
  if (!response.ok) {
    const error = new ApiError(response.status, (await problem(response)).kind);
    logger.debug("api.failed", { url, status: response.status, kind: error.kind });
    throw error;
  }
  const parsed = schema.safeParse(await response.json());
  if (!parsed.success) {
    logger.error("api.unexpected_shape", { url, issues: parsed.error.issues });
    throw parsed.error;
  }
  return parsed.data;
}

type Method = "POST" | "PUT" | "PATCH" | "DELETE";

/** Sends `body`, as JSON when there is one, and fails with the answer's problem. */
async function sendRaw(method: Method, url: string, body?: unknown): Promise<Response> {
  const response = await fetch(url, {
    method,
    credentials: "same-origin",
    headers:
      body === undefined
        ? { Accept: "application/json" }
        : { Accept: "application/json", "Content-Type": "application/json" },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  if (!response.ok) {
    const retryAfter = Number(response.headers.get("Retry-After") ?? Number.NaN);
    const { kind, detail } = await problem(response);
    const error = new ApiError(
      response.status,
      kind,
      Number.isFinite(retryAfter) ? retryAfter : undefined,
      detail,
    );
    logger.debug("api.failed", { url, status: response.status, kind: error.kind });
    throw error;
  }
  return response;
}

/** Sends a change the API answers with no body. */
export async function send(method: Method, url: string, body?: unknown): Promise<void> {
  await sendRaw(method, url, body);
}

/** Sends a change, and checks that the answer has the shape the contract gives it. */
export async function sendJson<Schema extends z.ZodType>(
  method: Method,
  url: string,
  body: unknown,
  schema: Schema,
): Promise<z.infer<Schema>> {
  const response = await sendRaw(method, url, body);
  const parsed = schema.safeParse(await response.json());
  if (!parsed.success) {
    logger.error("api.unexpected_shape", { url, issues: parsed.error.issues });
    throw parsed.error;
  }
  return parsed.data;
}
