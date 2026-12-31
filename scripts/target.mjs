// The Rust target triple the apps are being built for.
const arch = { x64: "x86_64", arm64: "aarch64" }[process.arch];
const os = { win32: "pc-windows-msvc", darwin: "apple-darwin", linux: "unknown-linux-gnu" }[process.platform];

// Tauri sets the variable when it runs beforeBuildCommand, so cross-builds get the right one.
export const triple = process.env.TAURI_ENV_TARGET_TRIPLE || `${arch}-${os}`;
