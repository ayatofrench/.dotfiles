import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { readMetadata, runGroup, updateMetadata, writeMetadata, type RunMetadata } from "./shared.ts";

function fixture(runDir: string): RunMetadata {
	return {
		version: 1,
		handle: "abc123",
		rexSession: "pi-subagent-abc123",
		runDir,
		sessionFile: join(runDir, "session.jsonl"),
		cwd: runDir,
		provider: "test",
		model: "test",
		thinking: "medium",
		state: "starting",
		hasStarted: false,
		createdAt: "2026-10-15T00:00:00Z",
		updatedAt: "2026-10-15T00:00:00Z",
	};
}

test("Rex session ID updates preserve bridge state and can clear transient errors", () => {
	const runDir = mkdtempSync(join(tmpdir(), "pi-subagent-metadata-"));
	try {
		writeMetadata(fixture(runDir));
		updateMetadata(runDir, {
			state: "busy",
			childSessionId: "child",
			hasStarted: true,
			error: "temporary",
		});
		updateMetadata(runDir, { rexSession: "session:1234", rexWindow: "window:5678", activity: "read", error: undefined });
		const metadata = readMetadata(runDir);
		assert.ok(metadata);
		assert.equal(metadata.rexSession, "session:1234");
		assert.equal(metadata.rexWindow, "window:5678");
		assert.equal(metadata.activity, "read");
		assert.equal(metadata.state, "busy");
		assert.equal(metadata.childSessionId, "child");
		assert.equal(metadata.hasStarted, true);
		assert.equal(metadata.error, undefined);
	} finally {
		rmSync(runDir, { recursive: true, force: true });
	}
});

test("Rex groups follow the Pi session, not a child name or terminal", () => {
	const first = { ...fixture("/unused"), parentSessionId: "parent-a" };
	const sibling = { ...first, handle: "def456", name: "different name" };
	assert.equal(runGroup(first), runGroup(sibling));
	assert.notEqual(runGroup(first), runGroup({ ...sibling, parentSessionId: "parent-b" }));
	assert.notEqual(runGroup(fixture("/unused")), runGroup({ ...fixture("/unused"), handle: "def456" }));
	assert.match(runGroup(first), /^pi-subagents-[a-f0-9]{24}$/);
});

test("metadata parsing rejects malformed runtime fields and upstream tmux records", () => {
	const runDir = mkdtempSync(join(tmpdir(), "pi-subagent-metadata-"));
	try {
		for (const patch of [
			{ rexSession: undefined, tmuxSession: "old" },
			{ state: "not-a-state" },
			{ launchArgs: [1] },
			{ suspended: "yes" },
			{ provider: undefined },
			{ cwd: undefined },
			{ handle: "../escape" },
			{ hasStarted: "yes" },
			{ rexWindow: 42 },
			{ activity: ["read"] },
		]) {
			writeFileSync(join(runDir, "metadata.json"), JSON.stringify({ ...fixture(runDir), ...patch }));
			assert.equal(readMetadata(runDir), undefined, JSON.stringify(patch));
		}
	} finally {
		rmSync(runDir, { recursive: true, force: true });
	}
});
