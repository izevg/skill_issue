"""Exercise the bundled Hermes callbacks with realistic turn and compaction sequences."""

import json
import runpy
import sys
import types
from unittest.mock import patch


class RaisingHost:
    def __init__(self, allowed_hooks):
        self.allowed_hooks = allowed_hooks
        self.registered = {}

    def register_hook(self, name, callback):
        if name not in self.allowed_hooks:
            raise ValueError(f"unsupported hook: {name}")
        self.registered[name] = callback


class WarnAndStoreHost:
    def __init__(self, valid_hooks):
        self.expected_hooks = valid_hooks
        self.registered = {}
        self.warnings = []

    def register_hook(self, name, callback):
        if name not in self.expected_hooks:
            self.warnings.append(f"Unknown hook: {name}")
        self.registered[name] = callback


def verify_root_task(hooks):
    delivered = []
    with patch.dict(hooks["on_start"].__globals__, {"call_hook": lambda frame: delivered.append(frame)}):
        hooks["on_start"](task_id="fallback")
        hooks["on_start"](session_id="parent", task_id="unrelated")
        hooks["on_start"](session_id="parent", task_id="fallback", child_id="child")
    assert [frame["session_id"] for frame in delivered] == ["fallback", "parent", "parent"]
    assert [frame["child_id"] for frame in delivered] == [None, None, "child"]


def verify_cold_resume_and_per_message_turn_lifecycle(hooks):
    calls = []
    replies = iter([
        {"model_text": "cold-resume-policy", "user_text": "resume-notice"},
        {"model_text": "start-policy"},
        {"model_text": "next-turn-policy"},
    ])

    def fake_call(frame):
        calls.append(frame)
        return next(replies)

    with patch.dict(hooks["on_start"].__globals__, {"call_hook": fake_call}):
        cold = hooks["on_pre_llm_call"](session_id="cold-session")
        cold_cached = hooks["on_pre_llm_call"](session_id="cold-session")
        started = hooks["on_start"](session_id="turn-session")
        turn1 = hooks["on_pre_llm_call"](session_id="turn-session")
        hooks["on_end"](session_id="turn-session")
        turn2 = hooks["on_pre_llm_call"](session_id="turn-session")

    assert cold == {"context": "cold-resume-policy"}
    assert cold_cached == {"context": "cold-resume-policy"}
    assert started == {"context": "start-policy"}
    assert turn1 == {"context": "start-policy"}
    assert turn2 == {"context": "next-turn-policy"}
    assert [(c["event"], c.get("source"), c["session_id"]) for c in calls] == [
        ("start", "resume", "cold-session"),
        ("start", None, "turn-session"),
        ("start", "resume", "turn-session"),
    ]


def verify_warn_and_store_pinned_host_avoids_spurious_warning(hooks):
    pinned_valid = {"on_session_start", "on_session_end", "pre_llm_call", "transform_tool_result"}
    fake_pkg = types.ModuleType("hermes_cli")
    fake_plugins = types.ModuleType("hermes_cli.plugins")
    fake_plugins.VALID_HOOKS = pinned_valid
    fake_pkg.plugins = fake_plugins
    host = WarnAndStoreHost(pinned_valid)

    with patch.dict(sys.modules, {"hermes_cli": fake_pkg, "hermes_cli.plugins": fake_plugins}):
        hooks["register"](host)

    assert host.warnings == []
    assert set(host.registered) == pinned_valid
    assert "post_compaction" not in host.registered


def verify_post_compaction_and_fallback_host_compatibility(hooks):
    pinned_hooks = {"on_session_start", "on_session_end", "pre_llm_call", "transform_tool_result"}
    raising = RaisingHost(pinned_hooks)
    hooks["register"](raising)
    assert set(raising.registered) == pinned_hooks

    modern_valid = pinned_hooks | {"post_compaction"}
    modern = WarnAndStoreHost(modern_valid)
    modern.VALID_HOOKS = modern_valid
    hooks["register"](modern)
    assert modern.warnings == []
    assert "post_compaction" in modern.registered

    calls = []
    replies = iter([
        {"model_text": "compact-policy", "user_text": "compact-notice"},
    ])

    def fake_call(frame):
        calls.append(frame)
        return next(replies)

    with patch.dict(hooks["on_compact"].__globals__, {"call_hook": fake_call}):
        compacted = modern.registered["post_compaction"](session_id="cmp-session")
        injected = modern.registered["pre_llm_call"](session_id="cmp-session")

    assert compacted == {"context": "compact-policy"}
    assert injected == {"context": "compact-policy"}
    assert [(c["event"], c.get("source"), c["session_id"]) for c in calls] == [
        ("compact", "compact", "cmp-session"),
    ]


def verify_tool_result(hooks):
    with patch.dict(hooks["on_result"].__globals__, {"call_hook": lambda _frame: {"model_text": "advisory"}}):
        output = hooks["on_result"]("edit_file", {"path": "a.txt"}, '{"native":true}', "session")
    assert json.loads(output) == {"native": True, "skill_issue": "advisory"}


plugin = runpy.run_path("src/plugins/hermes/plugin.py")
verify_root_task(plugin)
verify_cold_resume_and_per_message_turn_lifecycle(plugin)
verify_warn_and_store_pinned_host_avoids_spurious_warning(plugin)
verify_post_compaction_and_fallback_host_compatibility(plugin)
verify_tool_result(plugin)
