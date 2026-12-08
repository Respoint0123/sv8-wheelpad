# sv8-wheelpad

**简体中文** | [English](README.en.md)

面向 **Panasonic Let's Note CF-SV8**（`Synaptics TM3136-020`）圆形触控板的 Linux 用户态驱动守护进程。通过 `EVIOCGRAB` 独占物理触控板，经过滤与状态机处理后，经 `/dev/uinput` 重建干净的 2-slot MT-B 虚拟触控板和虚拟滚轮，并通过 Unix Socket JSONL 接口对外提供模式切换与实时手势遥测。

> 本项目以 CF-SV8 自用开发为主。其他 Let's Note 机型可在配置文件中修改 `device.name`（或通过 `--device` 指定设备路径）自行尝试，不保证开箱即用适配。

## 核心特性

- **高精度连续圆周滚动**：基于增量弦角累加算法，持续输出亚格 `REL_WHEEL_HI_RES` / `REL_HWHEEL_HI_RES`，余数累计满 `120` 触发整格 `REL_WHEEL` / `REL_HWHEEL`；支持垂直/水平方向反转及可配置的底部水平滚动弧段。
- **触控过滤层（`TouchFilter`）**：
  - **防手掌锁存**：触点压力达到 `palm_pressure` 或接触面积达到 `palm_major` 时锁存为手掌，直至该物理 `tracking_id` 抬起。
  - **边界防跳变（`boundary_guard`）**：新触点落在坐标极值边界时抑制首帧，以下一帧重新建立基准点。
  - **禁用双指捏合（`disable_pinch`）**：双指接触时通过 `PairLock` 保持两指相对偏移刚体平移，避免误触缩放；双指抬起剩单指时分配新虚拟 `tracking_id` 防止光标瞬移。
  - **手指数上限**：`max_fingers` 上限为 `2`，丢弃第 3 指及更多触点。
- **干净的 2-slot MT-B 虚拟触控板重建**：
  - 仅暴露 2 个 MT slot（`0..=1`）与单/双指工具键（`BTN_TOOL_FINGER`、`BTN_TOOL_DOUBLETAP`），同时过滤 `INPUT_PROP_SEMI_MT`。**因防误触策略刻意不暴露 `BTN_TOOL_TRIPLETAP` 及第 3 槽位，因此不支持系统级三指/四指触控板手势（此为刻意设计，非 Bug）。**
  - 同帧槽位替换时自动拆分为两个独立 `SYN_REPORT` 批次，避免 libinput 报告同帧结束并开始触点。
  - 进入 `Scrolling` / `Dialing` 状态瞬间发送合成抬指（`synthetic_lift`）冻结光标，并在手势期间保留物理左右键状态。
  - 支持 `SYN_DROPPED` 状态重置与 5 秒无包 Watchdog 保护。
- **Dial 外环转盘模式**：只读监听内置键盘（`AT Translated Set 2 keyboard`），按住修饰键（默认 `Super + Alt`）或通过 IPC 切换进入转盘模式，按物理极角积分以 `detent_deg`（默认 `15°`）输出离散 `±1` 刻度事件（默认不发射滚轮，仅广播 IPC 事件）。
- **Unix Socket JSONL IPC 协议**：支持运行时查询状态、切换模式（`auto` / `pointer` / `scroll` / `dial`）、热调整配置以及订阅实时手势事件流。

## 架构简述

```text
物理触控板 (evdev EVIOCGRAB) ──▶ TouchFilter (防手掌/边界/双指锁) ──▶ Fsm (Scrolling / Dialing)
                                                                            │
内置键盘 (只读 ModifierTracker) ─────────────────────────────────────────────┤
                                                                            ▼
                     ┌──────────────────────────────────────────────────────┴────────────────────────┐
                     ▼                                                                               ▼
        /dev/uinput 虚拟设备                                                            Unix Socket JSONL IPC
  - SV8 WheelPad 虚拟触控板 (2-slot MT-B)                                                - 命令：ping / status / set_mode / set_config
  - SV8 WheelPad 虚拟滚轮 (HI_RES)                                                       - 广播：gesture_{start,update,end} / mode_changed
```

## 编译与安装

### 依赖要求

- Linux 内核启用 `evdev` 与 `uinput`
- Rust `1.85+`
- `libsystemd` 开发库（用于 `systemd` `Type=notify` 就绪通知）

### 编译与部署

```sh
cargo build --release
install -Dm755 target/release/sv8-wheelpad ~/.local/bin/sv8-wheelpad
sudo modprobe uinput
```

### 安装 udev 规则

守护进程需要读取物理 Synaptics 触控板、读写 `/dev/uinput` 以及（可选，用于 Dial 修饰键检测）只读访问内置键盘的权限，并为虚拟触控板设置内置属性标签：

```sh
sudo install -Dm644 packaging/70-sv8-wheelpad.rules /etc/udev/rules.d/70-sv8-wheelpad.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

> 若仅通过 IPC 切换模式而不希望授予内置键盘的 evdev 读权限，可注释 `packaging/70-sv8-wheelpad.rules` 中 `AT Translated Set 2 keyboard` 对应规则。

### 配置 systemd 用户服务

```sh
install -Dm644 packaging/sv8-wheelpad.service ~/.config/systemd/user/sv8-wheelpad.service
systemctl --user daemon-reload
systemctl --user enable --now sv8-wheelpad.service
journalctl --user -u sv8-wheelpad -f
```

## 运行与配置

```sh
sv8-wheelpad --config ~/.config/sv8-wheelpad/config.toml
sv8-wheelpad --device /dev/input/event7
sv8-wheelpad --debug
```

- 默认配置路径：`$XDG_CONFIG_HOME/sv8-wheelpad/config.toml`，未设置则回退到 `~/.config/sv8-wheelpad/config.toml`。
- 可直接复制示例配置按需修改：`install -Dm644 packaging/config.example.toml ~/.config/sv8-wheelpad/config.toml`。
- 配置文件不存在时自动使用内建默认值；存在但语法错误、包含未知字段或数值越界时会直接报错并拒绝启动。

以下为全部内建默认值（与 [packaging/config.example.toml](packaging/config.example.toml) 一致）：

```toml
[device]
name = "Synaptics TM3136-020"       # 物理触控板名称子串
# path = "/dev/input/event7"        # 可选：显式固定 evdev 路径；留空按名称自动匹配
keyboard_name = "AT Translated Set 2 keyboard"

[filter]
palm_pressure = 120                 # 压力 >= 此值判为手掌（0 表示禁用）
palm_major = 12                     # 接触长轴 >= 此值判为手掌（0 表示禁用）
boundary_guard = true               # 边界首帧抑制
disable_pinch = true                # 双指刚体锁定，禁用捏合缩放
max_fingers = 2                     # 虚拟触控板最大槽位数，上限为 2

[zones]
outer_ring_min_mm = 10.0            # 外环触发半径起点（mm）
resolution_per_mm = 20.0            # 硬件未上报分辨率时的回退分辨率
start_arc_enable = false            # 是否限制起始角度弧段
start_arc_min_deg = 45.0
start_arc_max_deg = 135.0

[scroll]
enable = true
reverse_vertical = false            # true = 自然滚动
horizontal_enable = false
reverse_horizontal = false
sensitivity = -1                    # -2..=2
horizontal_start = 2                # 水平滚动起止扇区（0..=15，单位 π/8）
horizontal_end = 6

[dial]
enable = true
modifiers = ["super", "alt"]        # 支持 super/meta/logo、alt/option、ctrl/control、shift
detent_deg = 15.0                   # 每格转盘刻度角度（> 0）
emit_wheel = false                  # true 时转盘刻度同步发射垂直滚轮事件

[ipc]
enable = true
# socket_path = "/run/user/1000/sv8-wheelpad.sock"

[log]
level = "info"
```

## IPC JSONL 协议

启用 `ipc.enable = true` 后，守护进程在以下路径按顺序解析并监听 Unix Stream Socket：
1. 配置项 `ipc.socket_path`
2. `$XDG_RUNTIME_DIR/sv8-wheelpad.sock`
3. `$TMPDIR/sv8-wheelpad-$UID.sock`

协议采用按行分隔的 JSON（JSONL），每行一条请求对应一行响应，已连接的客户端同时会收到事件广播。已知命令中包含未知字段会被拒绝。

### 命令示例

```json
{"cmd":"ping"}
{"cmd":"status"}
{"cmd":"set_mode","mode":"dial"}
{"cmd":"set_config","sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}
```

- `mode` 可选值：`auto`、`pointer`、`scroll`、`dial`
- `set_config` 中所有字段均为可选

成功与错误响应示例：

```json
{"ok":true,"mode":"dial"}
{"ok":true,"config":{"sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}}
{"ok":false,"error":"..."}
```

### 广播事件格式

`set_mode` 改变模式时会广播 `mode_changed`；手势过程中会广播 `gesture_start`、`gesture_update`、`gesture_end`（Dial 模式每次跨越刻度拆分为独立的 `detent: ±1` 更新）：

```json
{"v":1,"seq":12,"ts_ms":34567,"event":"gesture_update","mode":"scroll","state":"scrolling","theta_deg":90.0,"dtheta_deg":4.2,"omega_deg_s":420.0,"detent":0,"r_mm":12.3,"quadrant":"S","mods":["super","alt"],"fingers":1}
```

使用 `socat` 交互调试：

```sh
socat - UNIX-CONNECT:"$XDG_RUNTIME_DIR/sv8-wheelpad.sock"
{"cmd":"status"}
```

### Dial 消费端示例脚本

仓库提供零第三方依赖的 Python 示例脚本 [examples/dial-niri.py](examples/dial-niri.py)，可直接监听 `detent: ±1` 事件并绑定到窗口切换或音量调节：

```sh
python3 examples/dial-niri.py --action print   # 打印实时刻度事件
python3 examples/dial-niri.py --action niri    # 映射到 niri 左右切列
python3 examples/dial-niri.py --action volume  # 映射到 wpctl 调节系统音量
```

## 测试

```sh
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo build --release
```

集成测试位于 `tests/`，覆盖配置解析与校验、触控过滤策略（防手掌锁存、边界重设基准、指数量上限、刚体双指锁）、手势状态机（Scroll/Dial 转换、连续高精度滚轮输出、静止回退、双指退出）以及 IPC 命令与事件广播。

## 致谢与开源协议

- 增量弦角圆周滚动算法与双 `uinput` 架构设计参考了 [reAAAq/panasonic_letsnote_wheelpad_linux_driver](https://github.com/reAAAq/panasonic_letsnote_wheelpad_linux_driver) 与 [Nerahikada/letsnote-wheelpad](https://github.com/Nerahikada/letsnote-wheelpad)。
- 本项目采用 MIT 协议开源，详见 [LICENSE](LICENSE)。

[![Stone Badge](https://stone.professorlee.work/api/stone/Respoint0123/sv8-wheelpad)](https://github.com/professor-lee/StoneBadge)
