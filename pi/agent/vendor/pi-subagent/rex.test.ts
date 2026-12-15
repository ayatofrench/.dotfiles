import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { closeRexTab, createRexTab, rexWindows, watchRexEvents } from "./rex.ts";

const integration = process.env.RUN_REX_TESTS === "1";

test("an unavailable Rex server is an explicit failure, not a missing child", { skip: !integration }, () => {
	const result = spawnSync(process.execPath, ["--input-type=module", "-e", `
		import {rexWindows, closeRexTab} from ${JSON.stringify(new URL("./rex.ts", import.meta.url).href)};
		console.log(JSON.stringify(await Promise.all([
			rexWindows("missing"), closeRexTab({session:"missing", window:"missing"})
		])));
	`], { encoding: "utf8", timeout: 10_000, env: { ...process.env, REX_SERVER: "127.0.0.1:1" } });
	assert.equal(result.status, 0, result.stderr);
	const outcomes: unknown = JSON.parse(result.stdout);
	assert.ok(Array.isArray(outcomes));
	assert.equal(outcomes.length, 2);
	for (const outcome of outcomes) {
		assert.equal(outcome.ok, false);
		assert.equal(outcome.error.kind, "command");
	}
});

async function eventually(predicate: () => Promise<boolean>): Promise<void> {
	for (let attempt = 0; attempt < 30; attempt++) {
		if (await predicate()) return;
		await delay(50);
	}
	assert.fail("Condition did not become true");
}

test("Rex tabs preserve literal argv and environment, and stream structural events", { skip: !integration }, async () => {
	const cwd = mkdtempSync(join(tmpdir(), "pi-subagent-rex-"));
	const output = join(cwd, "observed.json");
	const literal = "spaces ' quotes ; $(touch should-not-exist)\nsecond line";
	let changes = 0;
	const stopEvents = watchRexEvents(() => changes++, () => {});
	// Let the subscription connect before creating the group.
	await delay(500);
	const created = await createRexTab(`pi-subagent-test-${randomUUID()}`, "literal args", cwd, [
		"/usr/bin/env", "PI_SUBAGENT_RUN_DIR=literal value", process.execPath, "--input-type=module", "-e",
		"import {writeFileSync} from 'node:fs'; writeFileSync('observed.json', JSON.stringify({cwd:process.cwd(), arg:process.argv[1], env:process.env.PI_SUBAGENT_RUN_DIR})); setInterval(()=>{},1000)",
		literal,
	]);
	try {
		assert.equal(created.ok, true, JSON.stringify(created));
		if (!created.ok) return;
		await eventually(async () => existsSync(output));
		assert.deepEqual(JSON.parse(readFileSync(output, "utf8")), {
			cwd: realpathSync(cwd), arg: literal, env: "literal value",
		});
		const windows = await rexWindows(created.value.session);
		assert.ok(windows.ok && windows.value.has(created.value.window));
		assert.equal(existsSync(join(cwd, "should-not-exist")), false);
		await eventually(async () => changes > 0);
	} finally {
		stopEvents();
		if (created.ok) assert.deepEqual(await closeRexTab(created.value), { ok: true, value: undefined });
		rmSync(cwd, { recursive: true, force: true });
	}
	if (created.ok) {
		assert.deepEqual(await rexWindows(created.value.session), { ok: true, value: new Set() });
		assert.deepEqual(await closeRexTab(created.value), { ok: true, value: undefined });
	}
});

test("an empty Rex tab is not a running child", { skip: !integration }, async () => {
	const created = await createRexTab(`pi-subagent-test-${randomUUID()}`, "exit", tmpdir(), [process.execPath, "-e", "process.exit(0)"]);
	assert.equal(created.ok, true, JSON.stringify(created));
	if (!created.ok) return;
	try {
		await eventually(async () => {
			const windows = await rexWindows(created.value.session);
			return windows.ok && !windows.value.has(created.value.window);
		});
	} finally {
		assert.deepEqual(await closeRexTab(created.value), { ok: true, value: undefined });
	}
});
