import { execFile, spawn } from "node:child_process";
import { createInterface } from "node:readline";

/** A Rex control failure. An unavailable server is never treated as an absent session. */
export interface RexFailure {
	readonly kind: "command" | "protocol";
	readonly message: string;
}

/** Rex operations return explicit failures for the CLI and extension to report. */
export type RexResult<T> =
	| { readonly ok: true; readonly value: T }
	| { readonly ok: false; readonly error: RexFailure };

interface RexSession {
	readonly id: string;
	readonly label: string;
}

/** Pin control and interactive commands to the server that owns the parent terminal. */
export function rexConnectionArgs(): string[] {
	return process.env.REX_SERVER ? ["--server", process.env.REX_SERVER] : [];
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSessionId(value: unknown): value is string {
	return typeof value === "string" && /^session:[a-f0-9-]+$/.test(value);
}

function isWindowId(value: unknown): value is string {
	return typeof value === "string" && /^window:[a-f0-9-]+$/.test(value);
}

/** Run Rex control I/O without blocking the Pi event loop. */
function asyncCommand(args: string[], options: { readonly signal?: AbortSignal } = {}): Promise<RexResult<string>> {
	return new Promise((resolve) => {
		execFile("rex", [...rexConnectionArgs(), ...args], {
			encoding: "utf8", timeout: 15_000, maxBuffer: 4 * 1024 * 1024, signal: options.signal,
		}, (error, stdout, stderr) => {
			resolve(error
				? { ok: false, error: { kind: "command", message: stderr.trim() || error.message } }
				: { ok: true, value: stdout });
		});
	});
}

async function asyncJson(args: string[], options: { readonly signal?: AbortSignal } = {}): Promise<RexResult<unknown>> {
	const result = await asyncCommand(args, options);
	if (!result.ok) return result;
	try {
		const value: unknown = JSON.parse(result.value);
		return { ok: true, value };
	} catch {
		return { ok: false, error: { kind: "protocol", message: "Rex returned invalid JSON" } };
	}
}

/** The stable Rex identities for one child tab. */
export interface RexTab {
	readonly session: string;
	readonly window: string;
}

async function asyncSessions(options: { readonly signal?: AbortSignal } = {}): Promise<RexResult<readonly RexSession[]>> {
	const result = await asyncJson(["ls", "--json"], options);
	if (!result.ok) return result;
	if (!isRecord(result.value) || !Array.isArray(result.value.sessions))
		return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid session list" } };
	const sessions: RexSession[] = [];
	for (const item of result.value.sessions) {
		if (!isRecord(item) || !isSessionId(item.session_id) || typeof item.label !== "string")
			return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid session" } };
		sessions.push({ id: item.session_id, label: item.label });
	}
	return { ok: true, value: sessions };
}

/** Read all live child windows in one server snapshot, including their IDs and labels. */
export async function rexWindows(session: string, options: { readonly signal?: AbortSignal } = {}): Promise<RexResult<ReadonlySet<string>>> {
	const sessions = await asyncSessions(options);
	if (!sessions.ok) return sessions;
	const found = sessions.value.some((item) => item.id === session || item.label === session);
	if (!found) return { ok: true, value: new Set() };
	const result = await asyncJson(["window", "ls", "--session", session, "--json"], options);
	if (!result.ok) return result;
	if (!isRecord(result.value) || !Array.isArray(result.value.windows))
		return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid window list" } };
	const windows = new Set<string>();
	for (const item of result.value.windows) {
		if (!isRecord(item) || !isWindowId(item.window_id) || typeof item.label !== "string")
			return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid window" } };
		// Empty windows can remain after a command exits. Malformed snapshots are not exits.
		if (item.layers !== null && !Array.isArray(item.layers))
			return { ok: false, error: { kind: "protocol", message: "Rex returned invalid window layers" } };
		let hasBlocks = false;
		for (const layer of item.layers ?? []) {
			if (!isRecord(layer) || (layer.blocks !== null && !Array.isArray(layer.blocks)))
				return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid window layer" } };
			for (const block of layer.blocks ?? []) {
				if (!isRecord(block) || typeof block.block_id !== "string")
					return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid block" } };
				hasBlocks = true;
			}
		}
		if (hasBlocks) {
			windows.add(item.window_id);
			windows.add(item.label);
		}
	}
	return { ok: true, value: windows };
}

/** Create a child tab. The caller serializes operations for the group label. */
export async function createRexTab(group: string, label: string, cwd: string, argv: string[]): Promise<RexResult<RexTab>> {
	const sessions = await asyncSessions();
	if (!sessions.ok) return sessions;
	const matches = sessions.value.filter((item) => item.label === group);
	if (matches.length > 1)
		return { ok: false, error: { kind: "protocol", message: "Rex group label is ambiguous" } };
	let session: string;
	const existing = matches[0];
	if (existing) {
		session = existing.id;
	} else {
		const created = await asyncJson(["api", "call", "session.create", JSON.stringify({ label: group })]);
		if (!created.ok) return created;
		if (!isRecord(created.value) || !isSessionId(created.value.session_id))
			return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid new session ID" } };
		session = created.value.session_id;
	}
	const result = await asyncJson(["window", "new", "--session", session, label, "--focus=false", "--cwd", cwd, "--shell", "none", "--json", "--", ...argv]);
	if (!result.ok) return result;
	if (!isRecord(result.value) || !isWindowId(result.value.window_id))
		return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid new window ID" } };
	return { ok: true, value: { session, window: result.value.window_id } };
}

/** Close only the child's window. Remove the dedicated group when it has no windows. */
export async function closeRexTab(tab: RexTab): Promise<RexResult<void>> {
	const sessions = await asyncSessions();
	if (!sessions.ok) return sessions;
	if (!sessions.value.some((item) => item.id === tab.session || item.label === tab.session))
		return { ok: true, value: undefined };
	const view = await asyncJson(["window", "ls", "--session", tab.session, "--json"]);
	if (!view.ok) return view;
	if (!isRecord(view.value) || !Array.isArray(view.value.windows))
		return { ok: false, error: { kind: "protocol", message: "Rex returned an invalid window list" } };
	const matches = view.value.windows.filter((item: unknown) => isRecord(item) && (item.window_id === tab.window || item.label === tab.window));
	if (matches.length > 1)
		return { ok: false, error: { kind: "protocol", message: "Rex window label is ambiguous" } };
	if (matches.length > 0) {
		const closed = await asyncCommand(["window", "close", tab.window, "--session", tab.session]);
		if (!closed.ok) return closed;
	}
	if (view.value.windows.length === matches.length) {
		const killed = await asyncCommand(["kill", tab.session]);
		if (!killed.ok) return killed;
	}
	return { ok: true, value: undefined };
}

/** Update the child's visible tab label without changing its stable ID. */
export async function renameRexWindow(session: string, window: string, label: string): Promise<RexResult<void>> {
	const result = await asyncCommand(["window", "rename", window, label, "--session", session]);
	return result.ok ? { ok: true, value: undefined } : result;
}

/** Focus a child tab without requiring or selecting a Rex app client. */
export async function focusRexWindow(session: string, window: string): Promise<RexResult<void>> {
	const result = await asyncCommand(["window", "focus", window, "--session", session]);
	return result.ok ? { ok: true, value: undefined } : result;
}

/** Focus the child tab, then select its group in the Rex app. */
export async function selectRexSession(session: string, window?: string): Promise<RexResult<void>> {
	if (window) {
		const focused = await focusRexWindow(session, window);
		if (!focused.ok) return focused;
	}
	const result = await asyncCommand(["do", "session.select", "--args", JSON.stringify({ session_id: session })]);
	return result.ok ? { ok: true, value: undefined } : result;
}

/** Stream structural changes, not terminal output. The caller owns reconnect and cleanup. */
export function watchRexEvents(onChange: () => void, onDisconnect: () => void): () => void {
	const child = spawn("rex", [...rexConnectionArgs(), "events", "--all", "--json"], { stdio: ["ignore", "pipe", "ignore"] });
	const lines = createInterface({ input: child.stdout });
	let stopped = false;
	lines.on("line", (line) => {
		try {
			const event: unknown = JSON.parse(line);
			if (isRecord(event) && typeof event.type === "string" &&
				/^(session_created|session_destroyed|session_removed|session_view_changed|window_created|window_closed|block_closed)$/.test(event.type)) onChange();
		} catch {
			// A partial or invalid event must not overwrite the last known snapshot.
		}
	});
	child.on("error", () => { if (!stopped) onDisconnect(); });
	child.on("close", () => { if (!stopped) onDisconnect(); });
	return () => { stopped = true; lines.close(); child.kill(); };
}
