/// Files in the bundled Orca dashboard plugin, keyed by their package-relative paths.
pub const ORCA_PLUGIN_FILES: &[(&str, &[u8])] = &[
    (
        "orca-plugin.json",
        include_bytes!("plugin/orca-plugin.json"),
    ),
    ("icon.png", include_bytes!("plugin/icon.png")),
    ("panel.test.ts", include_bytes!("plugin/panel.test.ts")),
    ("tsconfig.json", include_bytes!("plugin/tsconfig.json")),
    ("src/protocol.ts", include_bytes!("plugin/src/protocol.ts")),
    ("src/worker.ts", include_bytes!("plugin/src/worker.ts")),
    ("src/panel.tsx", include_bytes!("plugin/src/panel.tsx")),
    ("src/views.tsx", include_bytes!("plugin/src/views.tsx")),
    (
        "src/wire/fields.ts",
        include_bytes!("plugin/src/wire/fields.ts"),
    ),
    (
        "src/governance/health.tsx",
        include_bytes!("plugin/src/governance/health.tsx"),
    ),
    (
        "src/governance/report.ts",
        include_bytes!("plugin/src/governance/report.ts"),
    ),
    (
        "src/governance/request.ts",
        include_bytes!("plugin/src/governance/request.ts"),
    ),
    (
        "src/metrics/cards.tsx",
        include_bytes!("plugin/src/metrics/cards.tsx"),
    ),
    (
        "src/metrics/format.ts",
        include_bytes!("plugin/src/metrics/format.ts"),
    ),
    (
        "src/metrics/ring.tsx",
        include_bytes!("plugin/src/metrics/ring.tsx"),
    ),
    (
        "src/remote/cache.ts",
        include_bytes!("plugin/src/remote/cache.ts"),
    ),
    (
        "src/remote/cli.ts",
        include_bytes!("plugin/src/remote/cli.ts"),
    ),
    (
        "src/remote/router.ts",
        include_bytes!("plugin/src/remote/router.ts"),
    ),
    (
        "src/remote/ssh.ts",
        include_bytes!("plugin/src/remote/ssh.ts"),
    ),
    (
        "src/tabs/health.tsx",
        include_bytes!("plugin/src/tabs/health.tsx"),
    ),
    (
        "src/tabs/sessions.tsx",
        include_bytes!("plugin/src/tabs/sessions.tsx"),
    ),
    (
        "src/tabs/workspace.tsx",
        include_bytes!("plugin/src/tabs/workspace.tsx"),
    ),
    (
        "src/wsl/bridge.ts",
        include_bytes!("plugin/src/wsl/bridge.ts"),
    ),
];
