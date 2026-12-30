use crate::HarnessId;

pub(super) struct Hook {
    pub event: &'static str,
    pub matcher: &'static str,
    pub timeout: i64,
}

const fn hook(event: &'static str, matcher: &'static str, timeout: i64) -> Hook {
    Hook {
        event,
        matcher,
        timeout,
    }
}

const START: Hook = hook("SessionStart", "", 30);
const PROMPT: Hook = hook("UserPromptSubmit", "", 30);
const STOP: Hook = hook("Stop", "", 120);

pub(super) fn hooks(harness: HarnessId) -> &'static [Hook] {
    const CODEX: &[Hook] = &[
        hook("SessionStart", "startup|resume|clear|compact|fork", 30),
        hook("UserPromptSubmit", "", 10),
        hook(
            "PostToolUse",
            "^(apply_patch|Bash|shell|exec_command|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$",
            30,
        ),
        STOP,
    ];
    const QODER_ZCODE: &[Hook] = &[START, hook("PostToolUse", "", 30), STOP];
    match harness {
        HarnessId::Codex => CODEX,
        HarnessId::Antigravity => {
            const {
                &[
                    START,
                    hook("PreInvocation", "", 10),
                    hook("PostToolUse", ".*", 30),
                    STOP,
                ]
            }
        }
        HarnessId::Claude => {
            const {
                &[
                    START,
                    PROMPT,
                    hook("PostToolUse", "", 30),
                    hook("PreCompact", "", 30),
                    STOP,
                    hook("SubagentStop", "", 120),
                ]
            }
        }
        HarnessId::Cursor => {
            const {
                &[
                    hook("sessionStart", "", 30),
                    hook(
                        "postToolUse",
                        "^(Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill)$",
                        30,
                    ),
                    hook("afterShellExecution", "", 30),
                    hook("stop", "", 120),
                ]
            }
        }
        HarnessId::Qoder | HarnessId::ZCode => QODER_ZCODE,
        HarnessId::Kimi => {
            const {
                &[
                    hook("SessionStart", "startup|resume", 30),
                    hook(
                        "PostToolUse",
                        "Write|Edit|Shell|load_skill|mcp_skill[_-]issue_load_skill|.+(__|[.:/])load_skill",
                        30,
                    ),
                ]
            }
        }
        _ => &[],
    }
}
