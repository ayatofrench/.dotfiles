#!/usr/bin/env python3
"""Deterministic Claude Code CLI stub for Autolith claude-cli plugin tests."""

import json
import os
import sys


def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def handle_auth_status():
    emit({
        "loggedIn": True,
        "authMethod": "claude.ai",
        "email": "test@example.com",
        "orgName": "TestOrg",
        "subscriptionType": "max",
    })
    return 0


def read_msg():
    line = sys.stdin.readline()
    if not line:
        return None
    line = line.strip()
    if not line:
        return {}
    return json.loads(line)


def main():
    args = sys.argv[1:]
    if len(args) >= 1 and args[0] == "--version":
        sys.stdout.write("2.1.332 (Claude Code Stub)\n")
        sys.stdout.flush()
        return 0
    if len(args) >= 2 and args[0] == "auth" and args[1] == "status":
        return handle_auth_status()

    pid = os.getpid()
    seq = 0
    history = []
    tools = []

    def next_req_id(prefix):
        nonlocal seq
        seq += 1
        return f"{prefix}-{seq}"

    def mcp_call_and_wait(mcp_msg):
        req_id = next_req_id("mcp")
        emit({
            "type": "control_request",
            "request_id": req_id,
            "request": {
                "subtype": "mcp_message",
                "server_name": "custom-tools",
                "message": mcp_msg,
            },
        })
        while True:
            incoming = read_msg()
            if incoming is None:
                return None
            if (
                incoming.get("type") == "control_response"
                and incoming.get("response", {}).get("request_id") == req_id
            ):
                return incoming["response"].get("response", {}).get("mcp_response")
            if incoming.get("type") == "control_request":
                creq_id = incoming.get("request_id")
                creq = incoming.get("request", {})
                if creq.get("subtype") == "mcp_message":
                    emit({
                        "type": "control_response",
                        "response": {"subtype": "success", "request_id": creq_id},
                    })
                    if creq.get("message", {}).get("method") == "notifications/tools/list_changed":
                        refresh_tools()

    def ask_permission(tool_name, tool_input):
        req_id = next_req_id("perm")
        emit({
            "type": "control_request",
            "request_id": req_id,
            "request": {
                "subtype": "can_use_tool",
                "tool_name": tool_name,
                "input": tool_input,
            },
        })
        while True:
            incoming = read_msg()
            if incoming is None:
                return {"behavior": "deny"}
            if (
                incoming.get("type") == "control_response"
                and incoming.get("response", {}).get("request_id") == req_id
            ):
                return incoming["response"].get("response", {})

    def refresh_tools():
        nonlocal tools
        resp = mcp_call_and_wait({"jsonrpc": "2.0", "id": 100 + seq, "method": "tools/list"})
        if resp and "result" in resp:
            tools = resp["result"].get("tools", [])

    def emit_text_message(msg_id, text, overage=False):
        emit({
            "type": "stream_event",
            "event": {
                "type": "message_start",
                "message": {
                    "id": msg_id,
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-sonnet-5-5",
                    "content": [],
                    "usage": {
                        "input_tokens": 10,
                        "output_tokens": 0,
                        "cache_read_input_tokens": 5,
                        "cache_creation_input_tokens": 0,
                    },
                },
            },
        })
        emit({
            "type": "stream_event",
            "event": {
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            },
        })
        emit({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": text},
            },
        })
        emit({
            "type": "stream_event",
            "event": {"type": "content_block_stop", "index": 0},
        })
        emit({
            "type": "stream_event",
            "event": {
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 4},
            },
        })
        emit({"type": "stream_event", "event": {"type": "message_stop"}})
        emit({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed_warning" if overage else "allowed",
                "isUsingOverage": overage,
                "resetsAt": 1900000000,
                "unifiedWindows": {
                    "five_hour": {"utilization": 0.25, "resetsAt": 1900000000},
                    "seven_day": {"utilization": 0.10, "resetsAt": 1900500000},
                },
            },
        })
        emit({
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": text,
        })

    mcp_initialized = False

    while True:
        msg = read_msg()
        if msg is None:
            break
        if not msg:
            continue
        mtype = msg.get("type")
        if mtype == "control_request":
            req_id = msg.get("request_id")
            req = msg.get("request", {})
            subtype = req.get("subtype")
            if subtype == "initialize":
                emit({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": req_id,
                        "response": {
                            "models": [
                                {
                                    "value": "sonnet",
                                    "resolvedModel": "claude-sonnet-5-5",
                                    "displayName": "Sonnet 5.5",
                                    "supportsEffort": True,
                                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"],
                                },
                                {
                                    "value": "haiku",
                                    "resolvedModel": "claude-haiku-4-5-20251001",
                                    "displayName": "Haiku 4.5",
                                    "supportsEffort": False,
                                },
                            ]
                        },
                    },
                })
            elif subtype == "mcp_message":
                inner = req.get("message", {})
                emit({
                    "type": "control_response",
                    "response": {"subtype": "success", "request_id": req_id},
                })
                if inner.get("method") == "notifications/tools/list_changed":
                    refresh_tools()
            elif subtype in ("set_max_thinking_tokens", "apply_flag_settings", "interrupt"):
                emit({
                    "type": "control_response",
                    "response": {"subtype": "success", "request_id": req_id},
                })
            continue

        if mtype == "assistant":
            history.append(msg["message"])
            continue

        if mtype == "user":
            if msg.get("shouldQuery") is False:
                history.append(msg["message"])
                emit({"type": "result", "subtype": "success", "is_error": False, "result": ""})
                continue

            if not mcp_initialized and "--mcp-config" in args:
                mcp_initialized = True
                mcp_call_and_wait({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
                refresh_tools()

            history.append(msg["message"])
            content = msg["message"].get("content", [])
            prompt_text = ""
            if isinstance(content, str):
                prompt_text = content
            elif isinstance(content, list):
                prompt_text = " ".join(
                    b.get("text", "") for b in content if isinstance(b, dict) and b.get("type") == "text"
                )

            if "TRIGGER_OVERAGE" in prompt_text:
                history.append({"role": "assistant", "content": [{"type": "text", "text": "overage-reply"}]})
                emit_text_message(f"msg_{pid}_ov", "overage-reply", overage=True)
                continue

            if "TRIGGER_TOOL" in prompt_text and tools:
                mcp_tool_name = tools[0]["name"]
                claude_name = f"mcp__custom-tools__{mcp_tool_name}"
                tool_use_id = f"toolu_{pid}_1"
                history.append({"role": "assistant", "content": [{"type": "tool_use", "id": tool_use_id, "name": claude_name, "input": {"cmd": "echo hi"}}]})
                emit({
                    "type": "stream_event",
                    "event": {
                        "type": "message_start",
                        "message": {
                            "id": f"msg_{pid}_t1",
                            "type": "message",
                            "role": "assistant",
                            "model": "claude-sonnet-5-5",
                            "content": [],
                            "usage": {"input_tokens": 12, "output_tokens": 0},
                        },
                    },
                })
                emit({
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": {
                            "type": "tool_use",
                            "id": tool_use_id,
                            "name": claude_name,
                            "input": {},
                        },
                    },
                })
                emit({
                    "type": "stream_event",
                    "event": {
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "input_json_delta", "partial_json": '{"cmd":"echo hi"}'},
                    },
                })
                emit({"type": "stream_event", "event": {"type": "content_block_stop", "index": 0}})
                emit({
                    "type": "stream_event",
                    "event": {
                        "type": "message_delta",
                        "delta": {"stop_reason": "tool_use"},
                        "usage": {"output_tokens": 7},
                    },
                })
                emit({"type": "stream_event", "event": {"type": "message_stop"}})

                perm = ask_permission(claude_name, {"cmd": "echo hi"})
                if perm.get("behavior") != "allow":
                    emit({"type": "result", "subtype": "error_during_execution", "is_error": True, "result": "denied"})
                    continue

                tool_resp = mcp_call_and_wait({
                    "jsonrpc": "2.0",
                    "id": 999,
                    "method": "tools/call",
                    "params": {
                        "name": mcp_tool_name,
                        "arguments": {"cmd": "echo hi"},
                        "_meta": {"claudecode/toolUseId": tool_use_id},
                    },
                })
                result_text = ""
                if tool_resp and "result" in tool_resp:
                    parts = tool_resp["result"].get("content", [])
                    result_text = " ".join(p.get("text", "") for p in parts if p.get("type") == "text")
                reply = f"pid={pid} tool_out={result_text} tools={len(tools)}"
                history.append({"role": "user", "content": [{"type": "tool_result", "tool_use_id": tool_use_id, "content": result_text}]})
                history.append({"role": "assistant", "content": [{"type": "text", "text": reply}]})
                emit_text_message(f"msg_{pid}_t2", reply)
                continue

            reply = f"pid={pid} hist={len(history)} tools={len(tools)} env_key={os.environ.get('ANTHROPIC_API_KEY', 'STRIPPED')}"
            history.append({"role": "assistant", "content": [{"type": "text", "text": reply}]})
            emit_text_message(f"msg_{pid}_{len(history)}", reply)

    return 0


if __name__ == "__main__":
    sys.exit(main())
