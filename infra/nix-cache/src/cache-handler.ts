/**
 * Pure HTTP handler for a read-only private Nix binary cache.
 *
 * Keeps Cloudflare R2 bindings out of request handling so auth, path parsing,
 * headers, and streaming behavior can be verified directly against an in-memory
 * store.
 */

declare const nixCacheKeyBrand: unique symbol;

/** Validated, normalized object key inside a Nix binary cache bucket. */
export type NixCacheKey = string & { readonly [nixCacheKeyBrand]: true };

/** Object metadata returned for `HEAD` and `GET` lookups. */
export interface NixCacheObjectHead {
  readonly size: number;
  readonly etag: string;
  readonly contentType: string | undefined;
}

/** Streamable object payload returned for `GET` lookups. */
export interface NixCacheObjectBody extends NixCacheObjectHead {
  readonly body: ReadableStream<Uint8Array>;
}

/** Service-facing object-storage seam implemented by the Worker's R2 adapter. */
export interface NixCacheStore {
  head(key: NixCacheKey): Promise<NixCacheObjectHead | undefined>;
  get(key: NixCacheKey): Promise<NixCacheObjectBody | undefined>;
}

const NARINFO_KEY_PATTERN = /^[0-9a-df-np-sv-z]{32}\.narinfo$/;
const SUBPATH_KEY_PATTERN = /^(nar|realisations|log)\/[A-Za-z0-9._+:!-]+$/;

/**
 * Parse and validate an incoming URL pathname into a safe Nix binary cache key.
 *
 * Rejects path traversal, empty segments, and arbitrary bucket keys outside the
 * Nix binary cache layout (`nix-cache-info`, `*.narinfo`, `nar/*`,
 * `realisations/*`, `log/*`).
 */
export function parseCacheKey(pathname: string): NixCacheKey | undefined {
  if (!pathname.startsWith("/") || pathname.includes("..") || pathname.includes("//")) {
    return undefined;
  }

  const key = pathname.slice(1);
  if (key === "nix-cache-info" || NARINFO_KEY_PATTERN.test(key) || SUBPATH_KEY_PATTERN.test(key)) {
    // SAFETY: The regex and literal checks above establish the NixCacheKey invariant.
    return key as NixCacheKey;
  }

  return undefined;
}

/**
 * Derive Nix-appropriate `Content-Type` and `Cache-Control` headers for a
 * validated cache key.
 */
export function cacheHeadersForKey(
  key: NixCacheKey,
  object: NixCacheObjectHead,
): Headers {
  const headers = new Headers();
  headers.set("Content-Length", String(object.size));
  headers.set("ETag", object.etag);

  if (key === "nix-cache-info") {
    headers.set("Content-Type", object.contentType ?? "text/x-nix-cache-info");
    headers.set("Cache-Control", "private, max-age=300");
    return headers;
  }

  if (key.endsWith(".narinfo")) {
    headers.set("Content-Type", object.contentType ?? "text/x-nix-narinfo");
    headers.set("Cache-Control", "private, max-age=300");
    return headers;
  }

  if (key.startsWith("nar/")) {
    headers.set("Content-Type", object.contentType ?? "application/x-nix-archive");
    headers.set("Cache-Control", "private, max-age=31536000, immutable");
    return headers;
  }

  headers.set("Content-Type", object.contentType ?? "application/octet-stream");
  headers.set("Cache-Control", "private, max-age=300");
  return headers;
}

async function sha256Bytes(value: string): Promise<Uint8Array> {
  const encoded = new TextEncoder().encode(value);
  const digest = await crypto.subtle.digest("SHA-256", encoded);
  return new Uint8Array(digest);
}

/**
 * Constant-time equality over fixed-size SHA-256 digests so token length
 * differences do not leak timing information or throw in `timingSafeEqual`.
 */
async function constantTimeEqual(left: string, right: string): Promise<boolean> {
  const [leftDigest, rightDigest] = await Promise.all([
    sha256Bytes(left),
    sha256Bytes(right),
  ]);

  let diff = leftDigest.length ^ rightDigest.length;
  for (let index = 0; index < leftDigest.length; index += 1) {
    const leftByte = leftDigest[index];
    const rightByte = rightDigest[index];
    if (leftByte === undefined || rightByte === undefined) {
      return false;
    }
    diff |= leftByte ^ rightByte;
  }
  return diff === 0;
}

/**
 * Verify an HTTP `Authorization: Basic ...` header produced by Nix `netrc-file`
 * (`machine <host> login nix password <token>`).
 */
export async function verifyBasicAuth(
  authorizationHeader: string | null,
  expectedToken: string,
): Promise<boolean> {
  if (authorizationHeader === null || expectedToken.length === 0) {
    return false;
  }

  if (!authorizationHeader.startsWith("Basic ")) {
    return false;
  }

  const encoded = authorizationHeader.slice("Basic ".length).trim();
  if (encoded.length === 0) {
    return false;
  }

  let decoded: string;
  try {
    decoded = atob(encoded);
  } catch {
    return false;
  }

  const separatorIndex = decoded.indexOf(":");
  if (separatorIndex === -1) {
    return false;
  }

  const username = decoded.slice(0, separatorIndex);
  const password = decoded.slice(separatorIndex + 1);
  if (username !== "nix") {
    return false;
  }

  return constantTimeEqual(password, expectedToken);
}

/**
 * Handle an incoming Nix binary cache HTTP request (`GET` or `HEAD`).
 */
export async function handleNixCacheRequest(
  request: Request,
  store: NixCacheStore,
  expectedToken: string,
): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("Method Not Allowed", {
      status: 405,
      headers: { Allow: "GET, HEAD" },
    });
  }

  const authorized = await verifyBasicAuth(
    request.headers.get("Authorization"),
    expectedToken,
  );
  if (!authorized) {
    return new Response("Unauthorized", {
      status: 401,
      headers: { "WWW-Authenticate": 'Basic realm="nix-cache"' },
    });
  }

  const url = new URL(request.url);
  const key = parseCacheKey(url.pathname);
  if (key === undefined) {
    return new Response("Bad Request", { status: 400 });
  }

  if (request.method === "HEAD") {
    const metadata = await store.head(key);
    if (metadata === undefined) {
      return new Response(null, { status: 404 });
    }
    return new Response(null, {
      status: 200,
      headers: cacheHeadersForKey(key, metadata),
    });
  }

  const object = await store.get(key);
  if (object === undefined) {
    return new Response("Not Found", { status: 404 });
  }

  return new Response(object.body, {
    status: 200,
    headers: cacheHeadersForKey(key, object),
  });
}
