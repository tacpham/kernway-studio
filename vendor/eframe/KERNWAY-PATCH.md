# eframe 0.37.0, patched for kernway studio

Unmodified eframe 0.37.0 (MIT OR Apache-2.0, see its LICENSE files) except
one change in `src/native/wgpu_integration.rs`, `render_immediate_viewport`:

* **Screenshots of immediate viewports.** The function painted an immediate
  viewport with an empty list of screenshot requests (`vec![]`), so a
  `ViewportCommand::Screenshot` sent to such a window (kernway's dialogs are
  immediate viewports) was never answered. The patch takes the viewport's
  pending screenshot requests, as the root / deferred path already does.

Used through `[patch.crates-io]` in the workspace `Cargo.toml`. To be sent
upstream to egui; remove this folder and the patch entry once a released
eframe contains the fix.
