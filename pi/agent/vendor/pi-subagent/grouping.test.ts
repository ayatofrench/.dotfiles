import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { monitorRuns, observeRuns } from "./monitor.ts";
import { launchRun, readMetadata, stopRun, updateMetadata, writeMetadata, type RunMetadata } from "./shared.ts";

async function eventually(predicate: () => boolean): Promise<void> {
	for (let attempt = 0; attempt < 200; attempt++) {
		if (predicate()) return;
		await delay(50);
	}
	assert.fail("Condition did not become true within 10 seconds");
}

test("concurrent children share tabs, preserve focus, and stop independently without blocking Pi", {
	skip: process.env.RUN_REX_TESTS !== "1",
}, async () => {
	const root = mkdtempSync(join(tmpdir(), "pi-subagent-groups-"));
	const previousAgentDir = process.env.PI_CODING_AGENT_DIR;
	process.env.PI_CODING_AGENT_DIR = join(root, "agent");
	const parent = randomUUID();
	writeFileSync(join(root, "fixture.mjs"), "setInterval(() => {}, 1000);\n");
	writeFileSync(join(root, "pi-test.sh"), `#!/bin/sh\nexec "${process.execPath}" "${join(root, "fixture.mjs")}" "$@"\n`, { mode: 0o700 });
	const runs: RunMetadata[] = [];
	let stopMonitor: (() => void) | undefined;
	let ticks = 0;
	const heartbeat = setInterval(() => ticks++, 10);
	const makeRun = (handle: string, parentSessionId = parent): RunMetadata => {
		const runDir = join(root, "agent", "subagents", handle);
		mkdirSync(runDir, { recursive: true });
		const run: RunMetadata = {
			version: 1, handle, name: "same display name", parentSessionId,
			rexSession: `pi-subagent-${handle}`, runDir, sessionFile: join(runDir, "session.jsonl"),
			cwd: root, provider: "test", model: "test", thinking: "low", state: "starting", hasStarted: false,
			createdAt: new Date().toISOString(), updatedAt: new Date().toISOString(),
		};
		writeFileSync(run.sessionFile, "");
		writeMetadata(run);
		runs.push(run);
		return run;
	};
	try {
		const first = makeRun("aaa111");
		const second = makeRun("bbb222");
		await Promise.all([launchRun(first), launchRun(second)]);
		const a = readMetadata(first.runDir);
		const b = readMetadata(second.runDir);
		assert.ok(a?.rexWindow && b?.rexWindow);
		assert.equal(a.rexSession, b.rexSession);
		assert.notEqual(a.rexWindow, b.rexWindow);
		assert.ok(ticks > 10, "Rex I/O must leave the event loop responsive");
		updateMetadata(first.runDir, { state: "idle" });
		updateMetadata(second.runDir, { state: "idle" });

		const other = makeRun("ccc333", randomUUID());
		await launchRun(other);
		const c = readMetadata(other.runDir);
		assert.ok(c);
		assert.notEqual(c.rexSession, a.rexSession);
		const { execFileSync } = await import("node:child_process");
		const { rexConnectionArgs } = await import("./rex.ts");
		const before = JSON.parse(execFileSync("rex", [...rexConnectionArgs(), "window", "ls", "--session", a.rexSession, "--json"], { encoding: "utf8" }));
		const third = makeRun("ddd444");
		await launchRun(third);
		updateMetadata(third.runDir, { state: "idle" });
		const after = JSON.parse(execFileSync("rex", [...rexConnectionArgs(), "window", "ls", "--session", a.rexSession, "--json"], { encoding: "utf8" }));
		assert.equal(after.active_window_id, before.active_window_id);
		assert.equal(after.windows.length, 3);

		let latest: Awaited<ReturnType<typeof observeRuns>> | undefined;
		let updates = 0;
		stopMonitor = monitorRuns(parent, (snapshot) => { latest = snapshot; updates++; });
		await eventually(() => latest?.runs.length === 3);
		assert.equal(latest?.unavailable, false);
		updateMetadata(second.runDir, { activity: "read", state: "busy" });
		await eventually(() => latest?.runs.some(({ run }) => run.handle === second.handle && run.activity === "read") === true);
		await stopRun(a);
		await eventually(() => latest?.runs.some(({ run, state }) => run.handle === first.handle && state === "exited") === true);
		const remaining = await observeRuns(parent);
		assert.equal(remaining.runs.find(({ run }) => run.handle === second.handle)?.state, "busy");
		assert.equal(remaining.runs.find(({ run }) => run.handle === third.handle)?.state, "idle");
		assert.ok(readFileSync(second.sessionFile, "utf8") === "", "Stopping a sibling preserves transcripts");
		stopMonitor();
		stopMonitor = undefined;
		const stoppedAt = updates;
		updateMetadata(second.runDir, { name: "after monitor shutdown" });
		await delay(300);
		assert.equal(updates, stoppedAt, "Shutdown prevents late UI updates");
	} finally {
		stopMonitor?.();
		clearInterval(heartbeat);
		for (const run of runs) {
			const latest = readMetadata(run.runDir);
			if (latest) await stopRun(latest);
		}
		if (previousAgentDir === undefined) delete process.env.PI_CODING_AGENT_DIR;
		else process.env.PI_CODING_AGENT_DIR = previousAgentDir;
		rmSync(root, { recursive: true, force: true });
	}
});
