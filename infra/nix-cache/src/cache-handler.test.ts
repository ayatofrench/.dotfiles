import { describe, expect, test } from "bun:test";
import {
  handleNixCacheRequest,
  parseCacheKey,
  verifyBasicAuth,
  type NixCacheKey,
  type NixCacheObjectBody,
  type NixCacheObjectHead,
  type NixCacheStore,
} from "./cache-handler.ts";

interface StoredObject {
  readonly bytes: Uint8Array;
  readonly etag: string;
  readonly contentType: string | undefined;
}

function createInMemoryStore(entries: ReadonlyMap<string, StoredObject>): NixCacheStore {
  return {
    async head(key: NixCacheKey): Promise<NixCacheObjectHead | undefined> {
      const entry = entries.get(key);
      if (entry === undefined) {
        return undefined;
      }
      return {
        size: entry.bytes.byteLength,
        etag: entry.etag,
        contentType: entry.contentType,
      };
    },

    async get(key: NixCacheKey): Promise<NixCacheObjectBody | undefined> {
      const entry = entries.get(key);
      if (entry === undefined) {
        return undefined;
      }
      return {
        size: entry.bytes.byteLength,
        etag: entry.etag,
        contentType: entry.contentType,
        body: new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(entry.bytes);
            controller.close();
          },
        }),
      };
    },
  };
}

function basicHeader(username: string, password: string): string {
  return `Basic ${btoa(`${username}:${password}`)}`;
}

describe("parseCacheKey", () => {
  test("accepts valid Nix binary cache paths", () => {
    expect<string | undefined>(parseCacheKey("/nix-cache-info")).toBe("nix-cache-info");
    expect<string | undefined>(
      parseCacheKey("/0123456789abcdfghijklmnpqrsvwxyz.narinfo"),
    ).toBe("0123456789abcdfghijklmnpqrsvwxyz.narinfo");
    expect<string | undefined>(parseCacheKey("/nar/1abc234.nar.zst")).toBe(
      "nar/1abc234.nar.zst",
    );
    expect<string | undefined>(
      parseCacheKey("/realisations/sha256:abc!out.doi"),
    ).toBe("realisations/sha256:abc!out.doi");
    expect<string | undefined>(parseCacheKey("/realisations/abc-123.doi")).toBe(
      "realisations/abc-123.doi",
    );
  });

  test("rejects traversal and unexpected bucket keys", () => {
    expect(parseCacheKey("/")).toBeUndefined();
    expect(parseCacheKey("/../secret")).toBeUndefined();
    expect(parseCacheKey("/nar/../nix-cache-info")).toBeUndefined();
    expect(parseCacheKey("/nar/nested/file.nar.xz")).toBeUndefined();
    expect(parseCacheKey("/random-file.txt")).toBeUndefined();
    expect(parseCacheKey("/too-short.narinfo")).toBeUndefined();
  });
});

describe("verifyBasicAuth", () => {
  test("validates nix username and matching token", async () => {
    expect(await verifyBasicAuth(basicHeader("nix", "secret-token"), "secret-token")).toBe(true);
    expect(await verifyBasicAuth(basicHeader("other", "secret-token"), "secret-token")).toBe(false);
    expect(await verifyBasicAuth(basicHeader("nix", "wrong-token"), "secret-token")).toBe(false);
    expect(await verifyBasicAuth("Bearer secret-token", "secret-token")).toBe(false);
    expect(await verifyBasicAuth(null, "secret-token")).toBe(false);
    expect(await verifyBasicAuth(basicHeader("nix", ""), "")).toBe(false);
  });
});

describe("handleNixCacheRequest", () => {
  const token = "0123456789abcdef";
  const cacheInfoBytes = new TextEncoder().encode("StoreDir: /nix/store\nWantMassQuery: 1\n");
  const narBytes = new TextEncoder().encode("fake-nar-stream");
  const store = createInMemoryStore(
    new Map<string, StoredObject>([
      [
        "nix-cache-info",
        {
          bytes: cacheInfoBytes,
          etag: '"etag-info"',
          contentType: undefined,
        },
      ],
      [
        "nar/sample.nar.zst",
        {
          bytes: narBytes,
          etag: '"etag-nar"',
          contentType: undefined,
        },
      ],
    ]),
  );

  test("rejects non-GET/HEAD methods with 405", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/nix-cache-info", {
        method: "PUT",
        headers: { Authorization: basicHeader("nix", token) },
      }),
      store,
      token,
    );
    expect(response.status).toBe(405);
    expect(response.headers.get("Allow")).toBe("GET, HEAD");
  });

  test("rejects unauthenticated requests with 401", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/nix-cache-info"),
      store,
      token,
    );
    expect(response.status).toBe(401);
    expect(response.headers.get("WWW-Authenticate")).toBe('Basic realm="nix-cache"');
  });

  test("rejects invalid paths with 400", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/not-allowed", {
        headers: { Authorization: basicHeader("nix", token) },
      }),
      store,
      token,
    );
    expect(response.status).toBe(400);
  });

  test("serves HEAD metadata without body", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/nix-cache-info", {
        method: "HEAD",
        headers: { Authorization: basicHeader("nix", token) },
      }),
      store,
      token,
    );
    expect(response.status).toBe(200);
    expect(response.headers.get("Content-Type")).toBe("text/x-nix-cache-info");
    expect(response.headers.get("Content-Length")).toBe(String(cacheInfoBytes.byteLength));
    expect(response.headers.get("ETag")).toBe('"etag-info"');
    expect(await response.text()).toBe("");
  });

  test("streams GET nar payload with immutable caching headers", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/nar/sample.nar.zst", {
        headers: { Authorization: basicHeader("nix", token) },
      }),
      store,
      token,
    );
    expect(response.status).toBe(200);
    expect(response.headers.get("Content-Type")).toBe("application/x-nix-archive");
    expect(response.headers.get("Cache-Control")).toBe("private, max-age=31536000, immutable");
    expect(await response.text()).toBe("fake-nar-stream");
  });

  test("returns 404 when key is absent", async () => {
    const response = await handleNixCacheRequest(
      new Request("https://cache.example.com/0123456789abcdfghijklmnpqrsvwxyz.narinfo", {
        headers: { Authorization: basicHeader("nix", token) },
      }),
      store,
      token,
    );
    expect(response.status).toBe(404);
  });
});
