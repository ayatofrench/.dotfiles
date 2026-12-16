import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, renameSync, rmSync } from "node:fs";
import path from "node:path";
import * as Provider from "alchemy/Provider";
import { Resource } from "alchemy/Resource";
import * as Data from "effect/Data";
import * as Effect from "effect/Effect";
import * as Redacted from "effect/Redacted";
import * as Schema from "effect/Schema";

/** Typed failure raised when encrypting or syncing a local `.age` file fails. */
export class AgeEncryptionError extends Data.TaggedError("AgeEncryptionError")<{
  readonly message: string;
}> {}

/** Parsed contents of the repository's `keys.nix` public-key registry. */
export const KeysRegistrySchema = Schema.Struct({
  admins: Schema.Array(Schema.String),
  hosts: Schema.Record(Schema.String, Schema.String),
});

/** Validated public-key registry loaded from `keys.nix`. */
export interface KeysRegistry {
  readonly admins: ReadonlyArray<string>;
  readonly hosts: Readonly<Record<string, string>>;
}

/** Input properties for the {@link AgeEncryptedFile} Alchemy resource. */
export interface AgeEncryptedFileProps {
  /** Destination path for the encrypted `.age` file (resolved relative to stack cwd). */
  readonly filePath: string;
  /** Age or SSH public keys allowed to decrypt the file. */
  readonly recipients: ReadonlyArray<string>;
  /** Secret plaintext to encrypt; redacted so it never leaks into logs or plan diffs. */
  readonly content: Redacted.Redacted<string>;
}

/** Persisted non-secret output attributes of an {@link AgeEncryptedFile} resource. */
export interface AgeEncryptedFileOutput {
  readonly filePath: string;
  readonly recipients: ReadonlyArray<string>;
  readonly fingerprint: string;
}

/** Alchemy resource that writes an `age`-encrypted ciphertext file to disk. */
export type AgeEncryptedFile = Resource<
  "Local.AgeEncryptedFile",
  AgeEncryptedFileProps,
  AgeEncryptedFileOutput
>;

/** Declare a local `age`-encrypted file managed by Alchemy. */
export const AgeEncryptedFile = Resource<AgeEncryptedFile>("Local.AgeEncryptedFile");

function fingerprintSecret(
  recipients: ReadonlyArray<string>,
  plaintext: string,
): string {
  const hash = createHash("sha256");
  hash.update(JSON.stringify([...recipients].sort()));
  hash.update("\0");
  hash.update(plaintext);
  return hash.digest("hex");
}

function resolveAgeInvocation(): readonly [string, ReadonlyArray<string>] {
  const probe = spawnSync("age", ["--version"], { stdio: "ignore" });
  if (probe.status === 0) {
    return ["age", []];
  }
  return ["nix", ["run", "nixpkgs#age", "--"]];
}

function encryptWithAge(
  targetPath: string,
  recipients: ReadonlyArray<string>,
  plaintext: string,
): Effect.Effect<void, AgeEncryptionError> {
  return Effect.try({
    try: () => {
      if (recipients.length === 0) {
        throw new Error(
          `Cannot encrypt ${targetPath}: no recipients configured in keys.nix. Add at least one admin or host public key first.`,
        );
      }

      const resolvedPath = path.resolve(targetPath);
      mkdirSync(path.dirname(resolvedPath), { recursive: true });
      const tempPath = `${resolvedPath}.tmp.${process.pid}`;

      const [command, prefixArgs] = resolveAgeInvocation();
      const recipientArgs = recipients.flatMap((recipient) => [
        "--recipient",
        recipient,
      ]);

      const result = spawnSync(
        command,
        [...prefixArgs, "--encrypt", ...recipientArgs, "--output", tempPath],
        {
          input: plaintext,
          encoding: "utf8",
          stdio: ["pipe", "pipe", "pipe"],
        },
      );

      if (result.status !== 0) {
        rmSync(tempPath, { force: true });
        const stderr = (result.stderr ?? "").trim();
        throw new Error(
          `age encryption failed for ${targetPath} (exit ${String(result.status ?? "unknown")}): ${stderr}`,
        );
      }

      renameSync(tempPath, resolvedPath);
    },
    catch: (cause: unknown) =>
      new AgeEncryptionError({
        message: cause instanceof Error ? cause.message : String(cause),
      }),
  });
}

/**
 * Evaluate `keys.nix` via `nix eval --file ... --json` and decode it with
 * {@link KeysRegistrySchema}.
 */
export const loadKeysRegistry = (
  keysNixPath: string,
): Effect.Effect<KeysRegistry, AgeEncryptionError> =>
  Effect.gen(function* () {
    const rawJson = yield* Effect.try({
      try: () => {
        const result = spawnSync(
          "nix",
          ["eval", "--file", path.resolve(keysNixPath), "--json"],
          {
            encoding: "utf8",
            stdio: ["ignore", "pipe", "pipe"],
          },
        );
        if (result.status !== 0) {
          const stderr = (result.stderr ?? "").trim();
          throw new Error(`nix eval failed for ${keysNixPath}: ${stderr}`);
        }
        return JSON.parse(result.stdout) as unknown;
      },
      catch: (cause: unknown) =>
        new AgeEncryptionError({
          message: cause instanceof Error ? cause.message : String(cause),
        }),
    });

    return yield* Schema.decodeUnknownEffect(KeysRegistrySchema)(rawJson).pipe(
      Effect.mapError(
        (parseError) =>
          new AgeEncryptionError({
            message: `Invalid keys.nix structure: ${String(parseError)}`,
          }),
      ),
    );
  });

/** Deduplicate recipient keys while preserving order. */
export function uniqueRecipients(
  recipients: ReadonlyArray<string>,
): ReadonlyArray<string> {
  return Array.from(new Set(recipients));
}

/** Alchemy provider implementing {@link AgeEncryptedFile}. */
export const AgeEncryptedFileProvider = () =>
  Provider.succeed(AgeEncryptedFile, {
    reconcile: ({ news, output }) =>
      Effect.gen(function* () {
        const recipients = uniqueRecipients(news.recipients);
        const plaintext = Redacted.value(news.content);
        const fingerprint = fingerprintSecret(recipients, plaintext);
        const resolvedPath = path.resolve(news.filePath);

        if (
          output !== undefined &&
          output.filePath === news.filePath &&
          output.fingerprint === fingerprint &&
          existsSync(resolvedPath)
        ) {
          return output;
        }

        yield* encryptWithAge(news.filePath, recipients, plaintext);

        return {
          filePath: news.filePath,
          recipients,
          fingerprint,
        };
      }),

    delete: ({ output }) =>
      Effect.sync(() => {
        if (output !== undefined) {
          rmSync(path.resolve(output.filePath), { force: true });
        }
      }),

    read: ({ output }) =>
      Effect.sync(() => {
        if (output === undefined) {
          return undefined;
        }
        return existsSync(path.resolve(output.filePath)) ? output : undefined;
      }),

    list: () => Effect.succeed([]),
  });
