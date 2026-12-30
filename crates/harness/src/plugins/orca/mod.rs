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
];
