/// Files in the bundled VS Code and Cursor dashboard extension.
pub const VSCODE_EXTENSION_FILES: &[(&str, &[u8])] = &[
    ("package.json", include_bytes!("extension/package.json")),
    ("extension.js", include_bytes!("extension/extension.js")),
    ("icon.svg", include_bytes!("extension/icon.svg")),
    ("README.md", include_bytes!("extension/README.md")),
];
