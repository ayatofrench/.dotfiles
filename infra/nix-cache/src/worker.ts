import type { NixCacheWorkerEnv } from "../alchemy.run.ts";
import {
  handleNixCacheRequest,
  type NixCacheKey,
  type NixCacheObjectBody,
  type NixCacheObjectHead,
  type NixCacheStore,
} from "./cache-handler.ts";

function createR2CacheStore(bucket: NixCacheWorkerEnv["NIX_CACHE"]): NixCacheStore {
  return {
    async head(key: NixCacheKey): Promise<NixCacheObjectHead | undefined> {
      const object = await bucket.head(key);
      if (object === null) {
        return undefined;
      }

      return {
        size: object.size,
        etag: object.httpEtag,
        contentType: object.httpMetadata?.contentType,
      };
    },

    async get(key: NixCacheKey): Promise<NixCacheObjectBody | undefined> {
      const object = await bucket.get(key);
      if (object === null) {
        return undefined;
      }

      return {
        size: object.size,
        etag: object.httpEtag,
        contentType: object.httpMetadata?.contentType,
        body: object.body,
      };
    },
  };
}

/** Cloudflare Worker entrypoint serving authenticated read-only Nix cache requests. */
export default {
  async fetch(request: Request, env: NixCacheWorkerEnv): Promise<Response> {
    const store = createR2CacheStore(env.NIX_CACHE);
    return handleNixCacheRequest(request, store, env.CACHE_READ_TOKEN);
  },
};
