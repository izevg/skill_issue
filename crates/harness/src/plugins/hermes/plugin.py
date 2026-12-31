"""Hermes advisory tool-result plugin for skill-issue."""

import json
import logging
import os
import subprocess
import sys

LOG = logging.getLogger("skill-issue")
SHELL = {"bash", "terminal", "exec", "shell", "exec_command"}
READ = {"read", "read_file"}
EDIT = {"write", "write_file", "edit", "edit_file", "patch"}
MAX_POLICIES = 256
SESSION_POLICIES = {}


def call_hook(payload):
    """Return a validated advisory reply, or abstain on a wrapper failure."""
    binary = os.environ.get("SKILL_ISSUE_BIN") or "skill-issue"
    try:
        result = subprocess.run(
            [binary, "hook", "hermes"],
            input=json.dumps({"v": 1, **payload}),
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=2.5,
            check=True,
        )
        reply = json.loads(result.stdout)
    except (OSError, UnicodeError, ValueError, TypeError, subprocess.SubprocessError):
        LOG.warning("skill-issue Hermes hook process or response failed")
        return None
    if result.stderr.strip():
        LOG.warning("%s", result.stderr.strip())
    if not isinstance(reply, dict) or type(reply.get("v")) is not int or reply["v"] != 1:
        LOG.warning("skill-issue Hermes hook response version is invalid")
        return None
    if reply.get("block") is not False:
        LOG.warning("skill-issue Hermes hook response violates advisory mode")
        return None
    return reply


def workspace_path(hint):
    cwd = hint if isinstance(hint, str) else os.environ.get("TERMINAL_CWD", "")
    try:
        return os.path.abspath(cwd)
    except OSError:
        LOG.warning("skill-issue Hermes working directory is unavailable")
        return None


def identity(session_id, task_id, kwargs):
    return {
        "cwd": workspace_path(kwargs.get("cwd")),
        "session_id": session_id or task_id or None,
        "child_id": kwargs.get("child_id"),
        "is_subagent": bool(kwargs.get("is_subagent")),
        "model": kwargs.get("model") if isinstance(kwargs.get("model"), str) else None,
    }


def tool_input(name, args):
    if name in SHELL:
        command = args.get("command") or args.get("cmd")
        return {"event": "shell", "command": command} if isinstance(command, str) else None
    path = args.get("path") or args.get("file_path")
    if not isinstance(path, str):
        return None
    if name in READ:
        return {"event": "read", "files": [path], "ranged_or_partial": any(
            args.get(field) is not None for field in ("offset", "limit", "start_line", "end_line")
        )}
    if name in EDIT:
        return {"event": "edit", "files": [path]}
    return None


def add_advisory(result, text):
    if not isinstance(result, str):
        return None
    try:
        value = json.loads(result)
    except ValueError:
        LOG.warning("skill-issue Hermes advisory skipped for a non-JSON tool result")
        return None
    if not isinstance(value, dict):
        return None
    return json.dumps({**value, "skill_issue": text}, ensure_ascii=False)


def on_result(tool_name="", args=None, result=None, session_id="", task_id="", **kwargs):
    if not isinstance(args, dict):
        return None
    payload = tool_input(tool_name, args)
    if payload is None:
        return None
    reply = call_hook({
        **identity(session_id, task_id, kwargs), **payload,
        "is_error": bool(kwargs.get("is_error")),
        "tool_id": kwargs.get("tool_call_id"),
    })
    if reply is None:
        return None
    if isinstance(reply.get("user_text"), str):
        LOG.warning("%s", reply["user_text"])
    text = reply.get("model_text")
    return add_advisory(result, text) if isinstance(text, str) else None


def policy_key(session_id, task_id, kwargs):
    root = session_id or task_id or None
    if not root:
        return None
    child = kwargs.get("child_id")
    return (root, child if isinstance(child, str) and child else None)


def remember_policy(key, text):
    if key is None:
        return
    if len(SESSION_POLICIES) >= MAX_POLICIES and key not in SESSION_POLICIES:
        SESSION_POLICIES.clear()
    SESSION_POLICIES[key] = text


def apply_policy_reply(key, reply):
    if not isinstance(reply, dict):
        return None
    if isinstance(reply.get("user_text"), str):
        LOG.warning("%s", reply["user_text"])
    text = reply.get("model_text")
    if isinstance(text, str):
        remember_policy(key, text)
        return {"context": text}
    return None


def on_start(session_id="", task_id="", **kwargs):
    key = policy_key(session_id, task_id, kwargs)
    reply = call_hook({"event": "start", **identity(session_id, task_id, kwargs)})
    return apply_policy_reply(key, reply)


def on_compact(session_id="", task_id="", **kwargs):
    key = policy_key(session_id, task_id, kwargs)
    SESSION_POLICIES.pop(key, None)
    reply = call_hook({"event": "compact", "source": "compact", **identity(session_id, task_id, kwargs)})
    return apply_policy_reply(key, reply)


def on_pre_llm_call(session_id="", task_id="", **kwargs):
    key = policy_key(session_id, task_id, kwargs)
    if key is None:
        return None
    text = SESSION_POLICIES.get(key)
    if isinstance(text, str):
        return {"context": text}
    reply = call_hook({"event": "start", "source": "resume", **identity(session_id, task_id, kwargs)})
    return apply_policy_reply(key, reply)


def on_end(session_id="", task_id="", **kwargs):
    SESSION_POLICIES.pop(policy_key(session_id, task_id, kwargs), None)


def host_valid_hooks(ctx):
    for attr in ("valid_hooks", "VALID_HOOKS"):
        hooks = getattr(ctx, attr, None)
        if hooks is not None:
            return hooks
    module = sys.modules.get(type(ctx).__module__)
    hooks = getattr(module, "VALID_HOOKS", None) if module is not None else None
    if hooks is not None:
        return hooks
    try:
        from hermes_cli import plugins as hermes_plugins
    except ImportError:
        return None
    return getattr(hermes_plugins, "VALID_HOOKS", None)


def register_optional_hook(ctx, name, callback):
    valid = host_valid_hooks(ctx)
    if valid is not None and name not in valid:
        return
    try:
        ctx.register_hook(name, callback)
    except (KeyError, ValueError):
        LOG.debug("skill-issue Hermes host does not support %s hook", name)


def register(ctx):
    ctx.register_hook("on_session_start", on_start)
    ctx.register_hook("on_session_end", on_end)
    ctx.register_hook("pre_llm_call", on_pre_llm_call)
    ctx.register_hook("transform_tool_result", on_result)
    register_optional_hook(ctx, "post_compaction", on_compact)
