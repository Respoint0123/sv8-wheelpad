#!/usr/bin/env python3
"""Minimal IPC consumer example for sv8-wheelpad Dial detents."""

from __future__ import annotations

import argparse
import json
import os
import socket
import subprocess
import sys
import time


def default_socket_path() -> str:
    runtime_dir = os.environ.get("XDG_RUNTIME_DIR")
    if runtime_dir:
        return os.path.join(runtime_dir, "sv8-wheelpad.sock")
    tmp_dir = os.environ.get("TMPDIR", "/tmp")
    return os.path.join(tmp_dir, f"sv8-wheelpad-{os.getuid()}.sock")


def run_command(cmd: list[str]) -> None:
    try:
        subprocess.run(cmd, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except OSError as exc:
        print(f"failed to run {' '.join(cmd)}: {exc}", file=sys.stderr)


def handle_detent(action: str, detent: int, msg: dict) -> None:
    steps = abs(detent)
    clockwise = detent > 0

    for _ in range(steps):
        if action == "niri":
            target = "focus-column-right" if clockwise else "focus-column-left"
            run_command(["niri", "msg", "action", target])
        elif action == "volume":
            delta = "5%+" if clockwise else "5%-"
            run_command(["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", delta])
        elif action == "print":
            print(
                json.dumps(
                    {
                        "detent": 1 if clockwise else -1,
                        "theta_deg": msg.get("theta_deg"),
                        "omega_deg_s": msg.get("omega_deg_s"),
                        "mods": msg.get("mods"),
                    },
                    ensure_ascii=False,
                ),
                flush=True,
            )


def consume_loop(sock_path: str, action: str) -> None:
    while True:
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.connect(sock_path)
                print(f"connected to {sock_path} (action={action})", file=sys.stderr)
                reader = client.makefile("r", encoding="utf-8", errors="replace")
                for line in reader:
                    line = line.strip()
                    if not line:
                        continue
                    try:
                        msg = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    if (
                        msg.get("event") == "gesture_update"
                        and msg.get("mode") == "dial"
                        and isinstance(msg.get("detent"), int)
                        and msg["detent"] != 0
                    ):
                        handle_detent(action, msg["detent"], msg)
        except OSError as exc:
            print(f"ipc disconnected ({exc}); retrying in 1s...", file=sys.stderr)
            time.sleep(1)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Listen to sv8-wheelpad Dial detents over Unix socket JSONL IPC."
    )
    parser.add_argument(
        "--socket",
        default=default_socket_path(),
        help="Path to sv8-wheelpad Unix socket (default: $XDG_RUNTIME_DIR/sv8-wheelpad.sock)",
    )
    parser.add_argument(
        "--action",
        choices=["niri", "volume", "print"],
        default="print",
        help="Action to trigger on each dial detent (default: print)",
    )
    args = parser.parse_args()

    try:
        consume_loop(args.socket, args.action)
    except KeyboardInterrupt:
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
