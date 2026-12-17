# Hydra patches to gpui_ce_apple 0.3.0

Base: gpui_ce_apple 0.3.0 from crates.io (the macOS Metal renderer, text
system and dispatcher), unchanged except for what is listed here. The root
`Cargo.toml` points `[patch.crates-io]` at this folder and excludes it from
the workspace. Same license (Apache-2.0, `LICENSE-APACHE`).

Why: the workspace takes `gpui_ce_render` from Hydra's gpui-ce fork
(hydralauncher/gpui-ce, see its `gpui-ce/HYDRA-PATCHES.md`), whose shader
structs differ from crates.io's. The crates.io `gpui_ce_apple` builds only on
macOS and no longer compiled against them (upstream v5.0.1 does not build on
macOS for this reason). The Metal shaders themselves are generated from the
patched `gpui_ce_render` sources (`native_shader`), so they follow its
patches with no change here.

## src/metal_renderer.rs

Both changes mirror Hydra's wgpu renderer (`gpui-ce-wgpu`).

- `SceneUniforms::new`: `GlobalUniforms::pass_clip` is all zeros (no pass
  clip; only the DirectX renderer sets one).
- Surfaces (`SurfaceUniforms`): the four padding words became
  `corner_radii` in the patched struct. The renderer passes the surface's
  `corner_radii` and its `opacity` (`PaintSurface::opacity`, the element
  opacity) where it passed zeros and `1.0`.

The mask and transform groups fall back to the per-primitive path on macOS
in the patched gpui-ce, and the new `PLAIN_QUADS` pipeline is DirectX-only,
so neither needs anything here.

Checked: `cargo check --target aarch64-apple-darwin --workspace --all-targets`
from Linux (a stub C compiler and Linux FFmpeg headers, so type checking
only). Not checked: linking, the Metal shader compile at startup, and drawing
on a Mac.

The same Cargo patch table also points `gpui_ce_macos` at
`third_party/gpui-ce-macos` (a startup deadlock; its own HYDRA-PATCHES.md).
