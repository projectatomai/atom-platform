# glimmer-ui

Glimmer's native interface, drawn by our own kernel ([`../glimmer-kernel`](../glimmer-kernel)). No Linux, no X11 or Wayland, no browser engine: a `no_std` Rust crate with no dependencies and integer-only math (the kernel target has no FPU).

It matches the Glimmer app on Mac and iPhone: the same sidebar (Today, Community, Coach, Lessons, Plan, Toolkit; Insights, Weekly, Habits, Challenges, Cleaning & maintenance, Seasonal, Settings), the Glimmer (dark) and Light looks, Source Serif reading type with Inter for controls, pill buttons and warm community cards.

## What is in it

| Part | File | What it does |
|---|---|---|
| Drawing | `src/canvas.rs` | Anti-aliased rounded rects, circles, rings, lines, glows, gradients, shadows, alpha masks, clipped blits. |
| Text | `src/font.rs` | Inter, Source Serif 4 and JetBrains Mono in 15 sizes and weights (alpha atlases), measuring, wrapping, ellipsis. |
| Icons | `src/icons.rs` | Lucide line icons at 24 and 18 px. |
| Compositor and windows | `src/wm.rs` | Each window draws into its own surface only when it changes; the compositor recomposes just the damaged region (desktop, shadows, title bars, surfaces, modal scrims, pointer) and returns it, so the display copies only what changed. Z-order, focus, raise on click, title-bar drag, close button, modal sheets (Escape closes), pointer capture. |
| Input | `src/input.rs` | Events, plus PS/2 keyboard (scan code set 1) and mouse (3 and 4-byte wheel packets) decoders. Drivers feed bytes; USB HID can feed the same `Event`s. |
| Controls | `src/ui.rs` | Pill buttons (prominent, outlined, soft, selected chip), icon buttons, cards, check circles, progress bars, avatars, text fields with a caret. Immediate mode: drawing a control records its hit area. |
| The app | `src/app/` | Today, Community (voting, tabs, search), Coach, Plan, Insights, Habits, Settings and the rest; sheets for Log a moment and energy check-in; About this machine (a movable window). |
| Boot log | `src/app/bootlog.rs` | F2 (or Settings > Boot log) shows the newest lines of the machine's log full screen in a monospace face, readable off the screen when the log can't be saved. N shows only `nvidia:` and `NVRM:` lines; arrows and Page Up/Down scroll back. Opens by itself, NVIDIA-only, when a driver status line starting "NVIDIA" says fail, error or timed out. |
| No login | `src/app/mod.rs`, `sheets.rs` | The machine boots straight into Glimmer: no login screen, no lock screen, no password anywhere. The device's own key works silently. Glimmer ID is optional, only for syncing, approved with a passkey on a trusted phone (pairing code, no typing). |

## Running it

- **On the kernel:** `glimmer-kernel/kernel/src/ui` boots it on the firmware framebuffer, reads the clock from the CMOS RTC, polls the i8042 for keyboard and mouse, and runs it on a kernel thread (copies only changed regions).
- **VM test with real input:** `tools/ui-vm.sh OUT` boots the kernel in QEMU, types and clicks through PS/2 via the QEMU monitor, and saves a screenshot per step.
- **On a dev machine (fast iteration):** `cargo run --release --features std --example shots -- OUT` renders scripted sessions to PPM.

## Assets

`tools/gen-assets.py OUT SERIF_DIR LUCIDE_ICONS` regenerates `assets/`. Inter and Source Serif 4 are under the SIL Open Font License 1.1, Lucide icons under the ISC license (licenses in `assets/`).

## Not yet

- GPU drawing: today it draws through the firmware framebuffer. When the NVIDIA modeset path lands, `Desktop::render`'s damage rectangle is what gets flipped.
- USB keyboard and mouse (the drivers deliver HID reports; the event types are ready).
- Network: Community shows posts saved on the device, Coach answers from built-in guidance, and optional Glimmer ID sync waits for a connection.
- Device key generation (made at install, sealed in the TPM where present).
