"""Exercise the bundled Hermes callbacks with a deterministic launcher."""

import json
import runpy
from unittest.mock import patch


def verify_root_task(hooks):
    with patch.dict(hooks["on_start"].__globals__, {"call_hook": lambda frame: delivered.append(frame)}):
        hooks["on_start"](task_id="fallback")
        hooks["on_start"](session_id="parent", task_id="unrelated")
        hooks["on_start"](session_id="parent", task_id="fallback", child_id="child")
    assert [frame["session_id"] for frame in delivered] == ["fallback", "parent", "parent"]
    assert [frame["child_id"] for frame in delivered] == [None, None, "child"]


def verify_tool_result(hooks):
    with patch.dict(hooks["on_result"].__globals__, {"call_hook": lambda _frame: {"model_text": "advisory"}}):
        output = hooks["on_result"]("edit_file", {"path": "a.txt"}, '{"native":true}', "session")
    assert json.loads(output) == {"native": True, "skill_issue": "advisory"}


delivered = []
plugin = runpy.run_path("src/plugins/hermes/plugin.py")
verify_root_task(plugin)
verify_tool_result(plugin)
