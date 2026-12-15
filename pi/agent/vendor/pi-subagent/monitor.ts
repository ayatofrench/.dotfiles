import { mkdirSync, watch } from "node:fs";
import { rexWindows, watchRexEvents } from "./rex.ts";
import { getRunsDir, listRuns, type RunMetadata, type RunState } from "./shared.ts";

/** A durable run plus its last verified terminal state. */
export interface ObservedRun {
	readonly run: RunMetadata;
	readonly state: RunState;
}

/** Resolve child liveness once per group, never once per child. Failures preserve durable state. */
export async function observeRuns(parentSessionId: string, options: { readonly signal?: AbortSignal } = {}): Promise<{
	readonly runs: readonly ObservedRun[];
	readonly unavailable: boolean;
}> {
	const runs = listRuns(parentSessionId);
	const sessions = [...new Set(runs.map((run) => run.rexSession))];
	const live = new Map<string, ReadonlySet<string>>();
	let unavailable = false;
	// Sequential by group bounds control-process concurrency even for many old groups.
	for (const session of sessions) {
		if (options.signal?.aborted) break;
		const result = await rexWindows(session, options);
		if (result.ok) live.set(session, result.value);
		else unavailable = true;
	}
	return {
		unavailable,
		runs: runs.map((run) => {
			const windows = live.get(run.rexSession);
			const checkLiveness = run.state === "busy" || run.state === "idle" || run.state === "starting";
			// Initial launch metadata can precede window creation. Do not report a launch as exited.
			const launching = run.state === "starting" && !run.rexWindow?.startsWith("window:");
			return { run, state: checkLiveness && !launching && windows && run.rexWindow !== undefined && !windows.has(run.rexWindow) ? "exited" : run.state };
		}),
	};
}

/** Own one event stream, a file watcher, coalesced refreshes, and a bounded reconnect timer. */
export function monitorRuns(parentSessionId: string, onUpdate: (snapshot: Awaited<ReturnType<typeof observeRuns>>) => void): () => void {
	const controller = new AbortController();
	let timer: ReturnType<typeof setTimeout> | undefined;
	let reconnect: ReturnType<typeof setTimeout> | undefined;
	let running = false;
	let dirty = false;
	let stopEvents: (() => void) | undefined;

	const refresh = async (): Promise<void> => {
		if (running || controller.signal.aborted) return;
		running = true;
		dirty = false;
		try {
			const snapshot = await observeRuns(parentSessionId, { signal: controller.signal });
			if (!controller.signal.aborted) onUpdate(snapshot);
		} catch {
			if (!controller.signal.aborted) onUpdate({ runs: listRuns(parentSessionId).map((run) => ({ run, state: run.state })), unavailable: true });
		} finally {
			running = false;
			if (dirty) schedule();
		}
	};
	const schedule = (): void => {
		if (controller.signal.aborted) return;
		dirty = true;
		if (timer || running) return;
		timer = setTimeout(() => {
			timer = undefined;
			// refresh owns and reports failures; shutdown aborts its control processes.
			void refresh();
		}, 100);
		timer.unref();
	};
	const connect = (): void => {
		if (controller.signal.aborted) return;
		stopEvents?.();
		stopEvents = watchRexEvents(schedule, () => {
			if (reconnect || controller.signal.aborted) return;
			schedule();
			reconnect = setTimeout(() => { reconnect = undefined; connect(); schedule(); }, 2000);
			reconnect.unref();
		});
	};
	mkdirSync(getRunsDir(), { recursive: true, mode: 0o700 });
	const watcher = watch(getRunsDir(), { recursive: true }, (_event, filename) => {
		// Never reconcile for streamed transcripts or temporary atomic-write files.
		if (!filename || filename.endsWith("metadata.json") || !/[\\/]/.test(filename)) schedule();
	});
	watcher.on("error", schedule);
	watcher.unref();
	// Recovery for missed filesystem events and reconnect races, not a per-child poll.
	const recovery = setInterval(schedule, 10_000);
	recovery.unref();
	connect();
	schedule();
	return () => {
		controller.abort();
		watcher.close();
		stopEvents?.();
		if (timer) clearTimeout(timer);
		if (reconnect) clearTimeout(reconnect);
		clearInterval(recovery);
	};
}
