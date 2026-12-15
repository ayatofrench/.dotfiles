import { spawn } from "node:child_process";
import { focusRexWindow, rexConnectionArgs, selectRexSession } from "./rex.ts";
import { monitorRuns, observeRuns } from "./monitor.ts";
import { existsSync, readFileSync, readdirSync, unlinkSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { DynamicBorder, type ExtensionAPI, type ExtensionContext, keyHint } from "@earendil-works/pi-coding-agent";
import { Container, type SelectItem, SelectList, Text, type TUI } from "@earendil-works/pi-tui";
import {
	inboxDir,
	launchRun,
	listRuns,
	readMetadata,
	removeRunDir,
	runDisplayName,
	type InboxMessage,
	rexSessionExists,
	stopRun,
	updateMetadata,
	waitForRunShutdown,
} from "./shared.ts";

const packageDir = dirname(fileURLToPath(import.meta.url));

function isInboxMessage(value: unknown): value is InboxMessage {
	if (typeof value !== "object" || value === null) return false;
	const message = value as Record<string, unknown>;
	return typeof message.message === "string" && (message.delivery === "auto" || message.delivery === "followUp");
}

export default function subagentExtension(pi: ExtensionAPI) {
	const runDir = process.env.PI_SUBAGENT_RUN_DIR;
	if (!runDir) {
		pi.on("resources_discover", () => ({
			skillPaths: [join(packageDir, "skills")],
		}));
	}

	pi.registerCommand("subagent", {
		description: "Select and attach to a subagent spawned by this session",
		handler: async (_args, ctx) => {
			if (ctx.mode !== "tui") {
				ctx.ui.notify("Attach requires interactive terminal mode", "error");
				return;
			}
			const snapshot = await observeRuns(ctx.sessionManager.getSessionId());
			const active = snapshot.runs.filter(({ state }) => state !== "exited");
			const runs = active.map(({ run }) => run);
			if (runs.length === 0) {
				ctx.ui.notify("No active subagents spawned by this session", "info");
				return;
			}

			const items: SelectItem[] = active.map(({ run, state }) => ({
				value: run.handle,
				label: `${runDisplayName(run)}  ${state.padEnd(8)}  ${run.provider}/${run.model}  ${run.thinking}`,
			}));
			let tui: TUI | undefined;
			const selected = await ctx.ui.custom<string | undefined>((customTui, theme, _keybindings, done) => {
				tui = customTui;
				const list = new SelectList(items, Math.min(items.length, 10), {
					selectedPrefix: (text) => theme.fg("accent", text),
					selectedText: (text) => theme.fg("accent", text),
					description: (text) => theme.fg("muted", text),
					scrollInfo: (text) => theme.fg("dim", text),
					noMatch: (text) => theme.fg("warning", text),
				});
				list.onSelect = (item) => done(item.value);
				list.onCancel = () => done(undefined);

				const container = new Container();
				container.addChild(new DynamicBorder((text: string) => theme.fg("accent", text)));
				container.addChild(new Text(theme.fg("accent", theme.bold("Attach to subagent")), 1, 0));
				container.addChild(list);
				container.addChild(
					new Text(
						theme.fg("dim", `${keyHint("tui.select.confirm", "attach")}  ${keyHint("tui.select.cancel", "cancel")}`),
						1,
						0,
					),
				);
				container.addChild(new DynamicBorder((text: string) => theme.fg("accent", text)));

				return {
					render: (width) => container.render(width),
					invalidate: () => container.invalidate(),
					handleInput: (data) => {
						list.handleInput(data);
						customTui.requestRender();
					},
				};
			});
			if (!selected || !tui) return;
			const run = runs.find((candidate) => candidate.handle === selected);
			if (!run) return;

			if (process.env.REX_SESSION) {
				const result = await selectRexSession(run.rexSession, run.rexWindow);
				if (!result.ok) ctx.ui.notify(`Could not switch to ${run.handle}: ${result.error.message}`, "error");
				return;
			}

			// Focus without selecting an app client before terminal attachment.
			if (run.rexWindow) {
				const focused = await focusRexWindow(run.rexSession, run.rexWindow);
				if (!focused.ok) { ctx.ui.notify(focused.error.message, "error"); return; }
			}
			tui.stop();
			try {
				const exitCode = await new Promise<number | null>((resolveExit) => {
					const child = spawn("rex", [...rexConnectionArgs(), "attach", run.rexSession], { stdio: "inherit" });
					child.on("error", () => resolveExit(null));
					child.on("close", resolveExit);
				});
				if (exitCode !== 0) process.stderr.write(`Could not attach to ${run.handle}\n`);
			} finally {
				tui.start();
				tui.requestRender(true);
			}
		},
	});

	if (!runDir) {
		let stopMonitor: (() => void) | undefined;

		pi.on("session_start", async (_event, ctx) => {
			for (const run of listRuns(ctx.sessionManager.getSessionId())) {
				if (!run.suspended) continue;
				try {
					if (await rexSessionExists(run.rexSession, run.rexWindow)) continue;
					await stopRun(run);
					if (!existsSync(run.sessionFile)) {
						removeRunDir(run.runDir);
						continue;
					}
					const starting = updateMetadata(run.runDir, { state: "starting", error: undefined }) ?? run;
					await launchRun(starting);
				} catch (error) {
					const message = error instanceof Error ? error.message : String(error);
					updateMetadata(run.runDir, { state: "error", error: message });
					if (ctx.hasUI) ctx.ui.notify(`Could not resume subagent ${runDisplayName(run)}: ${message}`, "error");
				}
			}
			if (!ctx.hasUI) return;
			let lastWidget: string | undefined;
			stopMonitor = monitorRuns(ctx.sessionManager.getSessionId(), ({ runs, unavailable }) => {
				const active = runs.filter(({ state }) => state !== "exited");
				const visible = active.slice(0, 5).map(({ run, state }) => {
					const color = state === "busy" ? "warning" : state === "idle" ? "success" : state === "error" ? "error" : "muted";
					const activity = state === "busy" && run.activity ? `/${run.activity}` : "";
					return ctx.ui.theme.fg(color, `${run.name ?? run.handle}:${state}${activity}`);
				});
				if (active.length > visible.length) visible.push(ctx.ui.theme.fg("muted", `+${active.length - visible.length}`));
				if (unavailable) visible.push(ctx.ui.theme.fg("warning", "Rex unavailable"));
				const line = visible.length > 0 ? ctx.ui.theme.fg("dim", "subagents: ") + visible.join(ctx.ui.theme.fg("dim", " | ")) : "";
				if (line === lastWidget) return;
				lastWidget = line;
				ctx.ui.setWidget("subagents", line ? [line] : undefined, { placement: "belowEditor" });
			});
		});

		pi.on("session_shutdown", async (event, ctx) => {
			stopMonitor?.();
			stopMonitor = undefined;
			ctx.ui.setWidget("subagents", undefined);
			if (event.reason === "reload") return;
			for (const run of listRuns(ctx.sessionManager.getSessionId())) {
				try {
					if (!(await rexSessionExists(run.rexSession, run.rexWindow))) {
						await stopRun(run);
						if (!run.suspended) removeRunDir(run.runDir);
						continue;
					}
					updateMetadata(run.runDir, { suspended: true });
					await stopRun(run);
					await waitForRunShutdown(run.runDir);
				} catch (error) {
					if (ctx.hasUI) ctx.ui.notify(
						`Could not suspend ${runDisplayName(run)}: ${error instanceof Error ? error.message : String(error)}`, "error");
				}
			}
		});
		return;
	}

	let currentContext: ExtensionContext | undefined;
	let timer: ReturnType<typeof setInterval> | undefined;
	let processing = false;
	let sessionName: string | undefined;
	const activeTools = new Map<string, string>();
	const syncActivity = (): void => {
		const names = [...new Set(activeTools.values())].slice(0, 3);
		updateMetadata(runDir, { activity: names.length > 0 ? names.join(",") : undefined });
	};
	pi.on("tool_execution_start", (event) => {
		activeTools.set(event.toolCallId, event.toolName);
		syncActivity();
	});
	pi.on("tool_execution_end", (event) => {
		activeTools.delete(event.toolCallId);
		syncActivity();
	});

	const syncSessionName = (): void => {
		const metadata = readMetadata(runDir);
		if (!metadata) return;
		const next = `subagent ${metadata.name ?? metadata.handle}`;
		if (next === sessionName) return;
		pi.setSessionName(next);
		sessionName = next;
	};

	const processInbox = async (): Promise<void> => {
		if (processing || !currentContext) return;
		syncSessionName();
		const queueDir = inboxDir(runDir);
		if (!existsSync(queueDir)) return;
		processing = true;
		try {
			for (const name of readdirSync(queueDir)
				.filter((entry) => entry.endsWith(".json"))
				.sort()) {
				const path = join(queueDir, name);
				let payload: InboxMessage;
				try {
					const value: unknown = JSON.parse(readFileSync(path, "utf8"));
					if (!isInboxMessage(value)) throw new Error("Invalid inbox message");
					payload = value;
				} catch (error) {
					unlinkSync(path);
					updateMetadata(runDir, {
						state: "error",
						error: error instanceof Error ? error.message : String(error),
					});
					continue;
				}

				updateMetadata(runDir, { state: "busy", error: undefined });
				try {
					if (currentContext.isIdle()) {
						pi.sendUserMessage(payload.message);
					} else {
						pi.sendUserMessage(payload.message, {
							deliverAs: payload.delivery === "followUp" ? "followUp" : "steer",
						});
					}
					unlinkSync(path);
				} catch (error) {
					updateMetadata(runDir, {
						state: currentContext.isIdle() ? "idle" : "busy",
						error: error instanceof Error ? error.message : String(error),
					});
					return;
				}
			}
		} finally {
			processing = false;
		}
	};

	pi.on("session_start", (_event, ctx) => {
		currentContext = ctx;
		const metadata = readMetadata(runDir);
		if (!metadata) return;
		updateMetadata(runDir, {
			// Rex injects the owning session ID into the terminal environment.
			rexSession: process.env.REX_SESSION ?? metadata.rexSession,
			childSessionId: ctx.sessionManager.getSessionId(),
			sessionFile: ctx.sessionManager.getSessionFile() ?? metadata.sessionFile,
			state: ctx.isIdle() ? "idle" : "busy",
			activity: undefined,
			suspended: undefined,
			error: undefined,
		});
		syncSessionName();
		if (!timer) {
			timer = setInterval(() => void processInbox(), 250);
			timer.unref();
		}
		void processInbox();
	});

	pi.on("agent_start", (_event, ctx) => {
		currentContext = ctx;
		updateMetadata(runDir, {
			state: "busy",
			hasStarted: true,
			error: undefined,
		});
	});

	pi.on("agent_settled", (_event, ctx) => {
		currentContext = ctx;
		if (ctx.isIdle()) {
			activeTools.clear();
			updateMetadata(runDir, { state: "idle", activity: undefined });
		}
	});

	pi.on("session_shutdown", (event) => {
		currentContext = undefined;
		if (timer) {
			clearInterval(timer);
			timer = undefined;
		}
		if (event.reason === "quit") updateMetadata(runDir, { state: "exited" });
	});
}
