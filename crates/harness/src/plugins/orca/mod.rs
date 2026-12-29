/// Files in the bundled Orca dashboard plugin, keyed by their package-relative paths.
pub const ORCA_PLUGIN_FILES: &[(&str, &[u8])] = &[
    (
        "orca-plugin.json",
        include_bytes!("plugin/orca-plugin.json"),
    ),
    ("tsconfig.json", include_bytes!("plugin/tsconfig.json")),
    ("src/protocol.ts", include_bytes!("plugin/src/protocol.ts")),
    ("src/worker.ts", include_bytes!("plugin/src/worker.ts")),
    ("src/panel.tsx", include_bytes!("plugin/src/panel.tsx")),
];
