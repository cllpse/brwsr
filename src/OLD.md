# The off-screen path (removed in 0.15)

Until 0.15, Chromium drew each page off screen, into GPU buffers (dmabufs) or CPU pixels, and brwsr showed them: in a Wayland subsurface of its own, or drawn by GPUI. Since 0.15, Chromium draws pages straight into the window (`embed.rs`), and that path is gone from the build. Its code is kept here for reference, as it was the day it was removed, with both paths in it: `BRWSR_OFF_SCREEN=1` chose the old one.

The `old.*` files aren't modules (`main.rs` doesn't name them), so they're never compiled, and nothing may use them. To bring a part back, copy it into a live file.

| File | What it was |
|---|---|
| `old.clipboard.rs` | Text between Chromium's X11 clipboard (on XWayland) and the desktop's, on a thread with its own X11 connection. Embedded, Chromium uses the desktop's Wayland clipboard itself. |
| `old.vsync.rs` | Re-phased Chromium's frame timer against the display's vblanks, from `wp_presentation` feedback, so frames reached the compositor about 2 ms before each vblank. Embedded, Chromium times its own frames, as Chrome does. |
| `old.corners.rs` | Drew the page's own pixels in the slivers Hyprland's corner rounding cuts from the page's subsurface, read back from frames that changed them. Not yet done embedded. |
| `old.keys.rs` | GPUI's key and mouse events turned into CEF's, to send to off-screen browsers. Embedded, the compositor gives Chromium its input. |
| `old.dmabuf.rs` | Imported Chromium's dmabufs into GPUI's Vulkan device without copies, resolving their implicit layout with amdgpu's tiling info, or copied each frame (`BRWSR_COPY_FRAMES`). The live `dmabuf.rs` keeps only the export for the overlays. |
| `old.subsurface.rs` | Also had `PageSurface`: each frame's buffer attached and committed to a subsurface over the page, handed back to GPUI while something covered it (`BRWSR_NO_SUBSURFACE` turned it off). The live file keeps the overlays and the idle inhibitor. |
| `old.webview.rs` | The view's off-screen side: forwarding input to CEF, the cursor, the page's size and scale for CEF, taking frames, drawing them when covered, the corners. |
| `old.client.rs` | The render handler (`on_paint`, `on_accelerated_paint`), the newest frame waiting for GPUI, the cursor, and creating windowless browsers. |
| `old.cef_app.rs` | Chromium on its X11 platform (`--ozone-platform=x11`, through XWayland) for off-screen buffers, and windowless rendering in CEF's settings. |
| `old.main.rs` | Starting CEF before the window (embedding needs the window first), the X11 clipboard and the corners, and the switches `BRWSR_OFF_SCREEN`, `BRWSR_CPU_FRAMES` (frames as CPU pixels), `BRWSR_COPY_FRAMES` and `BRWSR_NO_SUBSURFACE`. |
| `old.browser.rs` | The overlays only where pages were in subsurfaces, and pasting through the X11 clipboard. |
| `old.embed.rs` | `embed::on()`, the switch between the two paths. |
| `old.perf.rs` | The performance log's frame figures: frames taken, imported, committed and shown, dropped, scanned out, scrolling smoothness, and latencies from paint and from input to the screen. Embedded, Chromium commits frames itself, and brwsr doesn't see when they're shown. |
| `old.frame_rate.rs` | `share`, a frame's damage as a share of the page; embedded, CEF's patch reports the share. |

Elsewhere: `docs/old.how-it-works.md` describes the off-screen path, `bench/old.suite.py` has the `brwsr-offscreen` config that measured it against embedding, and `bench/old.perf.py` summarizes performance logs from before 0.15. The figures that decided the change are in `docs/benchmarks.md` as of v0.16.9 (its 0.15 and 0.4.0 tables).

Still in the live tree, and used only by the old path: GPUI's patched renderer (`patches/gpui-pre-wgpu`) draws external textures and reports when something covers them. The overlays use only its frame copy.
