# sv8-wheelpad

[简体中文](README.md) | **English**

Userland Linux driver daemon for the **Panasonic Let's Note CF-SV8** (`Synaptics TM3136-020`) circular touchpad. It exclusively grabs the physical touchpad (`EVIOCGRAB`), applies touch filtering and a gesture state machine, rebuilds a clean 2-slot MT-B virtual touchpad plus a high-resolution virtual wheel via `/dev/uinput`, and exposes mode switching and live gesture telemetry over a Unix-socket JSONL API.

> Built primarily for personal use on the CF-SV8. Owners of other Let's Note models can adjust `device.name` in `config.toml` (or pass `--device`) to try it out, though out-of-the-box compatibility is not guaranteed.

## Features

- **Continuous high-resolution circular scrolling**: Uses an incremental chord-angle accumulator to emit sub-notch `REL_WHEEL_HI_RES` / `REL_HWHEEL_HI_RES` updates while carrying a remainder accumulator that emits whole `REL_WHEEL` / `REL_HWHEEL` ticks every `±120` hi-res units. Supports vertical/horizontal inversion and an optional bottom horizontal-scroll wedge.
- **Touch filter layer (`TouchFilter`)**:
  - **Palm latch**: Contacts meeting `palm_pressure` or `palm_major` are latched as palms and suppressed until physical lift.
  - **Boundary guard (`boundary_guard`)**: Suppresses the first sample when a fresh touch lands at the coordinate extrema, re-baselining on the next report.
  - **Pinch disable (`disable_pinch`)**: Locks the two-finger relative offset via `PairLock` for rigid translation without zoom; allocates a fresh virtual `tracking_id` when dropping from two fingers to one to prevent cursor teleportation.
  - **Finger cap**: Caps `max_fingers` at `2`, dropping third and additional contacts.
- **Clean 2-slot MT-B virtual touchpad**:
  - Exposes only 2 MT slots (`0..=1`) and `BTN_TOOL_FINGER` / `BTN_TOOL_DOUBLETAP`, while stripping `INPUT_PROP_SEMI_MT`. **By design, `BTN_TOOL_TRIPLETAP` and a 3rd slot are omitted for palm/noise isolation, so system-level three- and four-finger gestures are intentionally unsupported.**
  - Automatically splits same-frame slot replacements across two `SYN_REPORT` batches so `libinput` never sees a contact end and begin in the same frame.
  - Emits an immediate `synthetic_lift` upon entering `Scrolling` or `Dialing` to freeze the pointer cleanly, while preserving physical left/right button forwarding during gestures.
  - Handles `SYN_DROPPED` recovery and a 5-second stalled-packet watchdog.
- **Outer-ring Dial mode**: Reads the built-in keyboard (`AT Translated Set 2 keyboard`) read-only without grabbing it. Holding the configured modifiers (default `Super + Alt`) or switching via IPC turns outer-ring rotation into discrete `±1` detents every `detent_deg` (default `15°`; wheel emission off by default, broadcast over IPC).
- **Unix socket JSONL IPC**: Query status, switch modes (`auto` / `pointer` / `scroll` / `dial`), hot-update parameters, and subscribe to live gesture telemetry events.

## Architecture

```text
Physical Touchpad (evdev EVIOCGRAB) ──▶ TouchFilter (palm/boundary/pair-lock) ──▶ Fsm (Scrolling / Dialing)
                                                                                        │
Built-in Keyboard (read-only ModifierTracker) ──────────────────────────────────────────┤
                                                                                        ▼
                               ┌────────────────────────────────────────────────────────┴──────────────────────┐
                               ▼                                                                               ▼
                      /dev/uinput devices                                                          Unix Socket JSONL IPC
           - SV8 WheelPad virtual touchpad (2-slot MT-B)                                - Commands: ping / status / set_mode / set_config
           - SV8 WheelPad virtual wheel (HI_RES)                                        - Events: gesture_{start,update,end} / mode_changed
```

## Build and Install

### Requirements

- Linux kernel with `evdev` and `uinput`
- Rust `1.85+`
- `libsystemd` development headers (for `systemd` `Type=notify` readiness notification)

### Build and deploy

```sh
cargo build --release
install -Dm755 target/release/sv8-wheelpad ~/.local/bin/sv8-wheelpad
sudo modprobe uinput
```

### Install udev rules

The daemon needs read/write access to `/dev/uinput` and the physical Synaptics touchpad, plus (optionally, for Dial modifier detection) read-only access to the built-in keyboard, and marks the virtual touchpad as internal:

```sh
sudo install -Dm644 packaging/70-sv8-wheelpad.rules /etc/udev/rules.d/70-sv8-wheelpad.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

> If you prefer IPC-only mode switching without granting keyboard evdev read access, comment out the `AT Translated Set 2 keyboard` rule in `packaging/70-sv8-wheelpad.rules`.

### Configure systemd user service

```sh
install -Dm644 packaging/sv8-wheelpad.service ~/.config/systemd/user/sv8-wheelpad.service
systemctl --user daemon-reload
systemctl --user enable --now sv8-wheelpad.service
journalctl --user -u sv8-wheelpad -f
```

## Run and Configuration

```sh
sv8-wheelpad --config ~/.config/sv8-wheelpad/config.toml
sv8-wheelpad --device /dev/input/event7
sv8-wheelpad --debug
```

- Default config path: `$XDG_CONFIG_HOME/sv8-wheelpad/config.toml`, falling back to `~/.config/sv8-wheelpad/config.toml`.
- Copy the bundled example config to get started: `install -Dm644 packaging/config.example.toml ~/.config/sv8-wheelpad/config.toml`.
- A missing file loads built-in defaults; a malformed file, unknown key, or out-of-range value is rejected at startup.

Built-in defaults (matching [packaging/config.example.toml](packaging/config.example.toml)):

```toml
[device]
name = "Synaptics TM3136-020"
# path = "/dev/input/event7"
keyboard_name = "AT Translated Set 2 keyboard"

[filter]
palm_pressure = 120
palm_major = 12
boundary_guard = true
disable_pinch = true
max_fingers = 2

[zones]
outer_ring_min_mm = 10.0
resolution_per_mm = 20.0
start_arc_enable = false
start_arc_min_deg = 45.0
start_arc_max_deg = 135.0

[scroll]
enable = true
reverse_vertical = false
horizontal_enable = false
reverse_horizontal = false
sensitivity = -1          # -2..=2
horizontal_start = 2      # 0..=15 eighths of pi (pi/8 units)
horizontal_end = 6

[dial]
enable = true
modifiers = ["super", "alt"]
detent_deg = 15.0
emit_wheel = false

[ipc]
enable = true
# socket_path = "/run/user/1000/sv8-wheelpad.sock"

[log]
level = "info"
```

## IPC JSONL Protocol

When `ipc.enable = true`, the server listens on the first resolved Unix stream socket path:
1. `ipc.socket_path`
2. `$XDG_RUNTIME_DIR/sv8-wheelpad.sock`
3. `$TMPDIR/sv8-wheelpad-$UID.sock`

Requests and responses are newline-delimited JSON (JSONL). Connected clients receive one response line per command and also receive broadcast event lines. Unknown fields on known commands are rejected.

### Commands

```json
{"cmd":"ping"}
{"cmd":"status"}
{"cmd":"set_mode","mode":"dial"}
{"cmd":"set_config","sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}
```

- `mode`: `auto`, `pointer`, `scroll`, or `dial`
- All `set_config` fields are optional

Example responses:

```json
{"ok":true,"mode":"dial"}
{"ok":true,"config":{"sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}}
{"ok":false,"error":"..."}
```

### Broadcast events

`set_mode` broadcasts `mode_changed` when the mode changes; gestures broadcast `gesture_start`, `gesture_update`, and `gesture_end` (Dial mode splits multi-step crossings into individual `detent: ±1` updates):

```json
{"v":1,"seq":12,"ts_ms":34567,"event":"gesture_update","mode":"scroll","state":"scrolling","theta_deg":90.0,"dtheta_deg":4.2,"omega_deg_s":420.0,"detent":0,"r_mm":12.3,"quadrant":"S","mods":["super","alt"],"fingers":1}
```

Interactive inspection with `socat`:

```sh
socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/sv8-wheelpad.sock"
{"cmd":"status"}
```

### Dial consumer example

A zero-dependency Python 3 consumer script is included at [examples/dial-niri.py](examples/dial-niri.py) to listen for `detent: ±1` events and bind them to window switching or volume control:

```sh
python3 examples/dial-niri.py --action print   # Print live detent events
python3 examples/dial-niri.py --action niri    # Focus left/right column in niri
python3 examples/dial-niri.py --action volume  # Adjust volume via wpctl
```

## Tests

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Integration tests under `tests/` cover configuration parsing/validation, touch filtering (palm latch, boundary re-baseline, finger cap, rigid pair), the gesture FSM (scroll/dial transitions, continuous hi-res scroll, stationary exit, multi-finger fallback), and IPC command/event handling.

## Acknowledgements and License

- Incremental chord-angle circular scroll logic and dual-`uinput` architecture are inspired by [reAAAq/panasonic_letsnote_wheelpad_linux_driver](https://github.com/reAAAq/panasonic_letsnote_wheelpad_linux_driver) and [Nerahikada/letsnote-wheelpad](https://github.com/Nerahikada/letsnote-wheelpad).
- Licensed under the MIT License — see [LICENSE](LICENSE).

[![Stone Badge](https://stone.professorlee.work/api/stone/Respoint0123/sv8-wheelpad)](https://github.com/professor-lee/StoneBadge)
