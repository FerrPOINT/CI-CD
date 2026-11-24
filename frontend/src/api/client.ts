import {
  createApiError,
  downloadBlob,
  type ApiErrorDetail as SharedApiErrorDetail,
} from "@pdlc/ui/lib";
import { currentSession, sessionRevision } from "./auth";
import {
  getPlatformProduct,
  capturePlatformPrivateState,
  guardPlatformPrivateResponse,
} from "@pdlc/ui/platform";

const BASE = `${import.meta.env.BASE_URL}api/v1`;

export type ApiErrorKind = "api" | "network" | "cancelled";

export interface ApiErrorDetail extends SharedApiErrorDetail {
  code: string;
  message: string;
}

export class ApiError extends Error {
  readonly kind: ApiErrorKind;
  readonly status: number;
  readonly code?: string;
  readonly requestId?: string;
  readonly details?: ApiErrorDetail[];
  readonly retryAfterSeconds?: number;
  readonly body?: unknown;

  constructor(input: {
    kind: ApiErrorKind;
    message: string;
    status?: number;
    code?: string;
    requestId?: string;
    details?: ApiErrorDetail[];
    retryAfterSeconds?: number;
    body?: unknown;
  }) {
    const status = input.status ?? 0;
    const message = input.message;
    super(message);
    this.name = "ApiError";
    this.kind = input.kind;
    this.status = status;
    this.code = input.code;
    this.requestId = input.requestId;
    this.details = input.details;
    this.retryAfterSeconds = input.retryAfterSeconds;
    this.body = input.body;
  }
}

type TerminalAuthHandler = () => void;
let terminalAuthHandler: TerminalAuthHandler | null = null;

/** Register the app-level reaction to a terminal 401 (session expired). */
export function onTerminalAuthError(handler: TerminalAuthHandler): void {
  terminalAuthHandler = handler;
}

function requireAuthority(
  revision: number,
  privateState: () => boolean,
): void {
  if (sessionRevision() !== revision || !privateState())
    throw new ApiError({
      kind: "cancelled",
      status: 403,
      code: "auth_context_changed",
      message: "Контекст доступа изменился; данные нужно получить заново",
    });
}
export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const revision = sessionRevision();
  const privateState = capturePlatformPrivateState();
  const response = await authenticatedFetch(path, init);
  if (!response.ok) {
    const error = await apiErrorFromResponse(response);
    requireAuthority(revision, privateState);
    throw error;
  }
  const value = (await response.json()) as T;
  requireAuthority(revision, privateState);
  return value;
}

export type DownloadedArtifact = {
  blob: Blob;
  filename: string;
};

/** Download a protected artifact through the same central Bearer policy as JSON API calls. */
export async function downloadArtifact(
  artifactId: string,
): Promise<DownloadedArtifact> {
  return download(
    `/artifacts/${encodeURIComponent(artifactId)}/download`,
    "artifact",
    "application/octet-stream",
  );
}

export async function downloadPullPatch(
  repositoryId: string,
  number: number,
  baseSha: string,
  headSha: string,
): Promise<DownloadedArtifact> {
  const query = new URLSearchParams({ base_sha: baseSha, head_sha: headSha });
  return download(
    `/catalog/repositories/${encodeURIComponent(repositoryId)}/pulls/${number}/patch?${query}`,
    `pr-${number}-${headSha}.patch`,
    "text/plain",
  );
}

async function download(
  path: string,
  fallbackFilename: string,
  accept: string,
): Promise<DownloadedArtifact> {
  const revision = sessionRevision();
  const privateState = capturePlatformPrivateState();
  const response = await authenticatedFetch(path, {
    headers: { Accept: accept },
  });
  if (!response.ok) {
    const error = await apiErrorFromResponse(response);
    requireAuthority(revision, privateState);
    throw error;
  }
  const blob = await response.blob();
  requireAuthority(revision, privateState);
  return {
    blob,
    filename:
      filenameFromDisposition(response.headers.get("Content-Disposition")) ??
      fallbackFilename,
  };
}

export function saveDownloadedArtifact(artifact: DownloadedArtifact): void {
  downloadBlob(artifact.blob, artifact.filename);
}

export async function authenticatedFetch(
  path: string,
  init?: RequestInit,
): Promise<Response> {
  const owner = currentSession();
  const revision = sessionRevision();
  const privateState = capturePlatformPrivateState();
  const response = await request(path, init, owner);
  requireAuthority(revision, privateState);
  if (response.status === 401 && owner?.access_token === currentSession()?.access_token) {
    const product = getPlatformProduct();
    if (product) product.recheckAuthorization();
    else terminalAuthHandler?.();
  }
  return guardPlatformPrivateResponse(
    response,
    () => sessionRevision() === revision && privateState(),
  );
}

async function request(
  path: string,
  init: RequestInit | undefined,
  owner: ReturnType<typeof currentSession>,
): Promise<Response> {
  try {
    return await fetch(`${BASE}${path}`, withAuth(init, owner));
  } catch (error) {
    throw apiErrorFromFetch(error);
  }
}

function withAuth(
  init: RequestInit | undefined,
  session: ReturnType<typeof currentSession>,
): RequestInit {
  const headers = new Headers(init?.headers);
  if (!headers.has("Accept")) headers.set("Accept", "application/json");
  if (init?.body !== undefined && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  if (session && session.expires_at * 1000 > Date.now() + 30_000) {
    headers.set("Authorization", `Bearer ${session.access_token}`);
  }
  return { ...init, headers };
}

/** Retry transport/5xx failures but surface client errors (4xx) immediately. */
export function apiRetry(failureCount: number, error: unknown): boolean {
  if (error instanceof ApiError && error.kind === "cancelled") return false;
  if (error instanceof ApiError && error.status >= 400 && error.status < 500)
    return false;
  return failureCount < 2;
}

async function apiErrorFromResponse(response: Response): Promise<ApiError> {
  const body = await response.json().catch(() => null);
  const decoded = createApiError(
    response,
    body,
    body === null
      ? response.statusText || `HTTP ${response.status}`
      : undefined,
  );
  const details = decoded.details?.filter(
    (detail): detail is ApiErrorDetail =>
      typeof detail.code === "string" && typeof detail.message === "string",
  );
  return new ApiError({
    kind: "api",
    status: decoded.status,
    code: decoded.code,
    message: decoded.message,
    requestId: decoded.requestId,
    details: details?.length ? details : undefined,
    retryAfterSeconds: decoded.retryAfterSeconds,
    body: decoded.body,
  });
}

function apiErrorFromFetch(error: unknown): ApiError {
  if (error instanceof DOMException && error.name === "AbortError") {
    return new ApiError({ kind: "cancelled", message: "request cancelled" });
  }
  return new ApiError({
    kind: "network",
    message:
      error instanceof Error && error.message
        ? error.message
        : "network request failed",
  });
}

function filenameFromDisposition(value: string | null): string | undefined {
  if (!value) return undefined;
  const encoded = value.match(/filename\*=UTF-8''([^;]+)/i)?.[1];
  if (encoded) return decodeURIComponent(encoded);
  const quoted = value.match(/filename="([^"]+)"/i)?.[1];
  return quoted ?? value.match(/filename=([^;\s]+)/i)?.[1];
}
