# egui-winit 0.31.1 (patched for tm-gui)

Upstream crate with a small Wayland paste fix:

When Ctrl+V hits an image-only clipboard (Flameshot, `wl-copy -t image/png`, …),
smithay has no text MIME. Upstream logged an error and **did not emit** `Event::Key`,
so the app never saw the paste shortcut.

This fork:

1. Re-emits `Key::V` when clipboard text is empty/unavailable so the app can read
   image bytes (arboard / `wl-paste`).
2. Downgrades the smithay “supported mime-type is not found” log to `debug`.

Drop the `[patch.crates-io]` entry in the workspace `Cargo.toml` if a future
`egui-winit` release includes equivalent behavior.
