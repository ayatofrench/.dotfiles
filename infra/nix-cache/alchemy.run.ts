import * as Cloudflare from "@alchemy.run/cloudflare";
import * as Alchemy from "alchemy";
import * as Output from "alchemy/Output";
import { sha256 } from "alchemy/Util/sha256";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Redacted from "effect/Redacted";
import {
  AgeEncryptedFile,
  AgeEncryptedFileProvider,
  loadKeysRegistry,
  uniqueRecipients,
} from "./src/age-encrypted-file.ts";

const KEYS_NIX_PATH = "../../keys.nix";
const NETRC_AGE_PATH = "../../modules/nix/cache-netrc.age";
const PUSH_ENV_AGE_PATH = "../../modules/nix/cache-push.admin.age";

/** Private R2 bucket storing Nix binary cache objects (`nix-cache-info`, `*.narinfo`, `nar/*`). */
export const NixCacheBucket = Cloudflare.R2.Bucket("NixCache");

/** Random shared secret used by Nix clients via `netrc-file` against the read Worker. */
export const NixCacheReadToken = Alchemy.Random("NixCacheReadToken", {
  bytes: 32,
});

/** Read-only Cloudflare Worker authenticating Nix `netrc` requests in front of R2. */
export const NixCacheWorker = Cloudflare.Worker("NixCacheWorker", {
  main: "./src/worker.ts",
  workersDev: {
    enabled: true,
    previewsEnabled: false,
  },
  env: {
    NIX_CACHE: NixCacheBucket,
    CACHE_READ_TOKEN: NixCacheReadToken.pipe(
      Effect.map((token) => token.text),
    ),
  },
});

/** Worker binding environment type consumed by `src/worker.ts`. */
export type NixCacheWorkerEnv = Cloudflare.InferEnv<typeof NixCacheWorker>;

function r2EndpointFor(accountId: string, jurisdiction: string): string {
  return jurisdiction === "default"
    ? `https://${accountId}.r2.cloudflarestorage.com`
    : `https://${accountId}.${jurisdiction}.r2.cloudflarestorage.com`;
}

/**
 * Alchemy stack that provisions:
 * 1. A private Cloudflare R2 bucket for Nix binary cache objects.
 * 2. A read-only Basic-auth Cloudflare Worker for `https://` + `netrc-file` reads.
 * 3. A bucket-scoped Cloudflare Account API token for `nix copy --to s3://...` pushes.
 * 4. Local `age`-encrypted secret files committed into the dotfiles repo.
 */
export default Alchemy.Stack(
  "NixCache",
  {
    providers: Layer.merge(Cloudflare.providers(), AgeEncryptedFileProvider()),
    state: Cloudflare.state(),
  },
  Effect.gen(function* () {
    const keys = yield* loadKeysRegistry(KEYS_NIX_PATH).pipe(Effect.orDie);
    const adminRecipients = uniqueRecipients(keys.admins);
    const allRecipients = uniqueRecipients([
      ...Object.values(keys.hosts),
      ...keys.admins,
    ]);

    const { accountId } = yield* yield* Cloudflare.CloudflareEnvironment;

    const bucket = yield* NixCacheBucket;
    const readToken = yield* NixCacheReadToken;
    const worker = yield* NixCacheWorker;

    const pushToken = yield* Cloudflare.ApiToken.AccountApiToken(
      "NixCachePushToken",
      {
        policies: [
          Output.all(bucket.bucketName, bucket.jurisdiction).pipe(
            Output.map(([bucketName, jurisdiction]) => ({
              effect: "allow" as const,
              permissionGroups: [
                "Workers R2 Storage Bucket Item Read" as const,
                "Workers R2 Storage Bucket Item Write" as const,
              ],
              resources: {
                [`com.cloudflare.edge.r2.bucket.${accountId}_${jurisdiction}_${bucketName}`]:
                  "*",
              },
            })),
          ),
        ],
      },
    );

    const s3Endpoint = bucket.jurisdiction.pipe(
      Output.map((jurisdiction) => r2EndpointFor(accountId, jurisdiction)),
    );

    const netrcContent = Output.all(worker.url, readToken.text).pipe(
      Output.map(([workerUrl, secretToken]) => {
        if (workerUrl === undefined) {
          throw new Error(
            "NixCacheWorker did not expose a workers.dev URL; cannot render netrc.",
          );
        }
        const host = new URL(workerUrl).hostname;
        return Redacted.make(
          `machine ${host}\nlogin nix\npassword ${Redacted.value(secretToken)}\n`,
        );
      }),
    );

    const pushEnvContent = Output.all(
      pushToken.tokenId,
      pushToken.value,
      bucket.bucketName,
      s3Endpoint,
      worker.url,
    ).pipe(
      Output.mapEffect(
        ([tokenId, tokenValue, bucketName, endpoint, workerUrl]) =>
          sha256(Redacted.value(tokenValue)).pipe(
            Effect.map((secretAccessKey) =>
              Redacted.make(
                [
                  `AWS_ACCESS_KEY_ID=${tokenId}`,
                  `AWS_SECRET_ACCESS_KEY=${secretAccessKey}`,
                  `NIX_CACHE_BUCKET=${bucketName}`,
                  `NIX_CACHE_ENDPOINT=${endpoint}`,
                  `NIX_CACHE_URL=${workerUrl ?? ""}`,
                  "",
                ].join("\n"),
              ),
            ),
          ),
      ),
    );

    const netrcFile = yield* AgeEncryptedFile("NixCacheNetrc", {
      filePath: NETRC_AGE_PATH,
      recipients: allRecipients,
      content: netrcContent,
    });

    const pushEnvFile = yield* AgeEncryptedFile("NixCachePushEnv", {
      filePath: PUSH_ENV_AGE_PATH,
      recipients: adminRecipients,
      content: pushEnvContent,
    });

    return {
      workerUrl: worker.url,
      bucketName: bucket.bucketName,
      s3Endpoint,
      netrcAgeFile: netrcFile.filePath,
      pushEnvAgeFile: pushEnvFile.filePath,
    };
  }),
);
