# sv8-wheelpad

Userland driver for the Panasonic Let's Note CF-SV8 circular touchpad. It
grabs the physical touchpad, rejects palms and pinch-like two-finger motion,
and turns outer-ring circular gestures into mouse-wheel scrolling or discrete
dial detents. It creates a clean MT-B virtual touchpad and a virtual wheel
through `/dev/uinput`, and reports gesture state over a Unix-socket JSONL API.

## Build and install

Requirements: Linux with evdev/uinput, Rust 1.85+, and `libsystemd` for the
`systemd` readiness notification.

```sh
cargo build --release
install -Dm755 target/release/sv8-wheelpad ~/.local/bin/sv8-wheelpad
sudo modprobe uinput
```

The process needs read/write access to `/dev/uinput`, the physical Synaptics touchpad, and (optionally, for `dial` modifier detection) the built-in keyboard, plus udev integration metadata for the virtual touchpad. Install the bundled udev rules:

```sh
sudo install -Dm644 packaging/70-sv8-wheelpad.rules /etc/udev/rules.d/70-sv8-wheelpad.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

If you prefer IPC-only mode switching without granting read access to the keyboard, comment out the `AT Translated Set 2 keyboard` rule in `packaging/70-sv8-wheelpad.rules`. The touchpad is found by the configured name substring; use `--device /dev/input/eventN` to override it.

## Run

```sh
sv8-wheelpad --config ~/.config/sv8-wheelpad/config.toml
sv8-wheelpad --debug
```

The default config path is `$XDG_CONFIG_HOME/sv8-wheelpad/config.toml`, falling
back to `~/.config/sv8-wheelpad/config.toml`. A missing file loads defaults; a
malformed or out-of-range file is rejected at startup.

## Configuration

All values below are defaults. Unknown keys and invalid ranges are errors.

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
horizontal_start = 2      # 0..=15 eighths of a turn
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

`filter.max_fingers` is capped at 2 because the virtual touchpad exposes two
MT slots. With `disable_pinch = true`, two-finger distances are held rigid and
a two-to-one finger lift starts a fresh virtual tracking id.

## IPC JSONL protocol

The IPC server is enabled by default. Its socket is the configured
`ipc.socket_path`, otherwise `$XDG_RUNTIME_DIR/sv8-wheelpad.sock`, otherwise
`$TMPDIR/sv8-wheelpad-$UID.sock`. Speak newline-delimited JSON over a Unix
stream socket; one request gets one response line, and subscribed clients also
receive event lines. Unknown fields on known commands are rejected.

### Commands

```json
{"cmd":"ping"}
{"cmd":"status"}
{"cmd":"set_mode","mode":"dial"}
{"cmd":"set_config","sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}
```

`mode` is one of `auto`, `pointer`, `scroll`, or `dial`. Every
`set_config` field is optional. A successful response looks like:

```json
{"ok":true,"mode":"dial"}
{"ok":true,"config":{"sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}}
```

Errors use `{"ok":false,"error":"..."}`. `set_mode` also broadcasts a
`mode_changed` event to every connected client.

### Events

Gesture events and mode changes use the same shape:

```json
{"v":1,"seq":12,"ts_ms":34567,"event":"gesture_update","mode":"scroll","state":"scrolling","theta_deg":90.0,"dtheta_deg":4.2,"omega_deg_s":420.0,"detent":0,"r_mm":12.3,"quadrant":"S","mods":["super","alt"],"fingers":1}
```

`event` is `gesture_start`, `gesture_update`, `gesture_end`, or
`mode_changed`. Dial detents are emitted as discrete `+1`/`-1` updates.
`mods` contains the currently active modifiers.

Inspect the socket interactively:

```sh
socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/sv8-wheelpad.sock"
{"cmd":"status"}
```

## systemd user service

The unit runs the installed binary as a `Type=notify` user service:

```sh
install -Dm644 packaging/sv8-wheelpad.service \
  ~/.config/systemd/user/sv8-wheelpad.service
systemctl --user daemon-reload
systemctl --user enable --now sv8-wheelpad.service
journalctl --user -u sv8-wheelpad -f
```

## Tests

```sh
cargo test --all-targets
cargo build --release
```

Integration tests cover configuration parsing/validation, the touch filter
(palm latch, boundary re-baseline, finger cap, rigid pair), the gesture state
machine, and IPC command/response plus event broadcast over a temporary Unix
socket.
