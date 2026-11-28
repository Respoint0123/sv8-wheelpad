use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::Parser;
use nix::poll::{poll, PollFd, PollFlags};
use serde_json::json;
use tracing::{debug, info, warn};
use tracing_subscriber::EnvFilter;

use sv8_wheelpad::config::Config;
use sv8_wheelpad::error::{Error, Result};
use sv8_wheelpad::filter::{FilterSettings, TouchFilter};
use sv8_wheelpad::fsm::{Fsm, FsmConfig, GestureEventKind, ModifierFlags};
use sv8_wheelpad::input::{InputDevice, ModifierTracker};
use sv8_wheelpad::ipc::IpcServer;
use sv8_wheelpad::ipc_protocol::{
    encode_jsonl, Command, CommandResponse, EventMessage, PROTOCOL_VERSION,
};
use sv8_wheelpad::uinput::{UinputTouchpad, UinputWheel};

const WATCHDOG: Duration = Duration::from_secs(5);

static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Parser, Debug)]
#[command(
    name = "sv8-wheelpad",
    version,
    about = "Panasonic Let's Note CF-SV8 circular touchpad userland driver"
)]
struct Args {
    /// Config file (default: ~/.config/sv8-wheelpad/config.toml).
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override the physical touchpad evdev path.
    #[arg(long)]
    device: Option<PathBuf>,

    /// Force debug logging.
    #[arg(long)]
    debug: bool,
}

fn main() {
    let args = Args::parse();
    if let Err(error) = run(args) {
        eprintln!("sv8-wheelpad: {error}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<()> {
    let config_path = args.config.clone().unwrap_or_else(Config::default_path);
    let (mut config, from_file) = Config::load_with_source(&config_path)?;
    if let Some(device) = &args.device {
        config.device.path = Some(device.clone());
    }
    init_tracing(&config, args.debug);
    if from_file {
        info!(path = %config_path.display(), "configuration loaded");
    } else {
        info!(path = %config_path.display(), "config file not found; using built-in defaults");
    }
    debug!(?config, "effective configuration");

    let device_path = match &config.device.path {
        Some(path) => path.clone(),
        None => InputDevice::find_touchpad(&config.device.name)?,
    };
    info!(path = %device_path.display(), "opening physical touchpad");
    let mut input = InputDevice::open(&device_path)?;
    info!(
        x_min = input.abs_x_min,
        x_max = input.abs_x_max,
        y_min = input.abs_y_min,
        y_max = input.abs_y_max,
        res_x = input.resolution_x,
        res_y = input.resolution_y,
        "touchpad geometry"
    );

    let mut virtual_touchpad = UinputTouchpad::create_from_physical(input.device())?;
    let mut virtual_wheel = UinputWheel::create()?;

    let mut ipc = if config.ipc.enable {
        let path = config.socket_path();
        let server = IpcServer::bind(&path)?;
        info!(path = %path.display(), "IPC socket listening");
        Some(server)
    } else {
        None
    };

    let mut keyboard = match &config.device.keyboard_name {
        Some(name) => ModifierTracker::open(name)?,
        None => None,
    };

    input.grab()?;
    info!("physical touchpad grabbed");

    let settings = FilterSettings::from(&config.filter);
    let mut touch_filter = TouchFilter::new(
        settings,
        input.abs_x_min,
        input.abs_x_max,
        input.abs_y_min,
        input.abs_y_max,
    );
    let hardware_res = (input.resolution_x > 0).then_some(input.resolution_x as f64);
    let mut fsm_config = FsmConfig::from_config(
        &config,
        input.abs_x_min,
        input.abs_x_max,
        input.abs_y_min,
        input.abs_y_max,
        hardware_res,
    );
    let mut fsm = Fsm::new();
    let mut sequence = 0_u64;
    let mut last_frame_at = Instant::now();

    install_signal_handlers()?;
    if let Err(error) = notify_ready() {
        warn!(%error, "sd_notify Ready failed (not running under systemd?)");
    }

    info!("sv8-wheelpad ready");
    while !STOP.load(Ordering::Relaxed) {
        let timeout_ms = poll_timeout(&fsm, last_frame_at);
        let touchpad_fd = unsafe { BorrowedFd::borrow_raw(input.as_raw_fd()) };
        let keyboard_fd = keyboard
            .as_ref()
            .map(|tracker| unsafe { BorrowedFd::borrow_raw(tracker.as_raw_fd()) });
        let listener_fd = ipc
            .as_ref()
            .map(|server| unsafe { BorrowedFd::borrow_raw(server.listener_fd()) });
        let client_info = ipc
            .as_ref()
            .map(IpcServer::client_poll_info)
            .unwrap_or_default();
        let client_fds: Vec<BorrowedFd> = client_info
            .iter()
            .map(|client| unsafe { BorrowedFd::borrow_raw(client.fd) })
            .collect();

        let mut pollfds = Vec::with_capacity(2 + client_info.len());
        pollfds.push(PollFd::new(&touchpad_fd, PollFlags::POLLIN));
        if let Some(fd) = &keyboard_fd {
            pollfds.push(PollFd::new(fd, PollFlags::POLLIN));
        }
        if let Some(fd) = &listener_fd {
            pollfds.push(PollFd::new(fd, PollFlags::POLLIN));
        }
        for (index, fd) in client_fds.iter().enumerate() {
            let mut flags = PollFlags::POLLIN;
            if client_info[index].wants_write {
                flags |= PollFlags::POLLOUT;
            }
            pollfds.push(PollFd::new(fd, flags));
        }

        let ready = match poll(&mut pollfds, timeout_ms) {
            Ok(ready) => ready,
            Err(nix::errno::Errno::EINTR) => continue,
            Err(source) => return Err(Error::Poll { source }),
        };
        if STOP.load(Ordering::Relaxed) {
            break;
        }

        let mut index = 0;
        let touchpad_ready = pollfds[index].revents().unwrap_or(PollFlags::empty());
        index += 1;
        let keyboard_ready = keyboard_fd
            .as_ref()
            .map(|_| {
                let flags = pollfds[index].revents().unwrap_or_else(PollFlags::empty);
                index += 1;
                flags
            })
            .unwrap_or_else(PollFlags::empty);
        let listener_ready = listener_fd
            .as_ref()
            .map(|_| {
                let flags = pollfds[index].revents().unwrap_or_else(PollFlags::empty);
                index += 1;
                flags
            })
            .unwrap_or_else(PollFlags::empty);
        let client_ready: Vec<PollFlags> = client_info
            .iter()
            .map(|_| {
                let flags = pollfds[index].revents().unwrap_or(PollFlags::empty());
                index += 1;
                flags
            })
            .collect();

        if keyboard_ready.intersects(PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR) {
            if let Some(tracker) = keyboard.as_mut() {
                if let Err(error) = tracker.update() {
                    warn!(%error, "keyboard read failed; modifier tracking disabled");
                    keyboard = None;
                }
            }
        }

        if listener_ready.intersects(PollFlags::POLLIN) {
            if let Some(server) = ipc.as_mut() {
                server.accept_pending();
            }
        }

        if let Some(server) = ipc.as_mut() {
            for (client, flags) in client_info.iter().zip(client_ready.iter()) {
                if flags.intersects(PollFlags::POLLIN) {
                    server.read_client(client.client_id);
                }
                if flags.intersects(PollFlags::POLLOUT) {
                    server.flush_client(client.client_id);
                }
                if flags.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
                    && !flags.intersects(PollFlags::POLLIN)
                {
                    server.disconnect(client.client_id);
                }
            }
        }

        let mods = keyboard
            .as_ref()
            .map(ModifierTracker::flags)
            .unwrap_or_default();

        if let Some(server) = ipc.as_mut() {
            let commands = server.take_commands();
            for command in commands {
                let mut mode_event = None;
                let response = match Command::parse(&command.line) {
                    Ok(command) => {
                        let previous_mode = fsm.mode_override();
                        let changes_mode = matches!(&command, Command::SetMode { .. });
                        let response =
                            handle_command(command, &mut config, &mut fsm_config, &mut fsm, mods);
                        if changes_mode && fsm.mode_override() != previous_mode {
                            sequence = sequence.wrapping_add(1);
                            mode_event = Some(EventMessage {
                                v: PROTOCOL_VERSION,
                                seq: sequence,
                                ts_ms: input.now_ms(),
                                event: "mode_changed".to_string(),
                                mode: fsm.mode_override().as_str().to_string(),
                                state: fsm.state().name().to_string(),
                                theta_deg: 0.0,
                                dtheta_deg: 0.0,
                                omega_deg_s: 0.0,
                                detent: 0,
                                r_mm: 0.0,
                                quadrant: "N".to_string(),
                                mods: mods.active_names(),
                                fingers: 0,
                            });
                        }
                        response
                    }
                    Err(message) => CommandResponse::error(message),
                };
                match encode_jsonl(&response) {
                    Ok(line) => server.send_response(command.client_id, &line),
                    Err(message) => {
                        warn!(%message, "cannot encode IPC response");
                    }
                }
                if let Some(event) = mode_event {
                    match encode_jsonl(&event) {
                        Ok(line) => server.broadcast(&line),
                        Err(error) => warn!(%error, "cannot encode IPC event"),
                    }
                }
            }
        }

        if touchpad_ready.intersects(PollFlags::POLLIN) {
            let frames = input.poll_frames()?;
            if !frames.is_empty() {
                last_frame_at = Instant::now();
            }
            for raw in frames {
                let filtered = touch_filter.process(&raw);
                let output = fsm.step(&filtered, &fsm_config, mods);

                if output.synthetic_lift {
                    if let Err(error) = virtual_touchpad.synthetic_lift(raw.buttons) {
                        warn!(%error, "synthetic lift failed");
                    }
                } else if fsm.suppresses_touch() {
                    if let Err(error) = virtual_touchpad.emit_buttons(raw.buttons) {
                        warn!(%error, "button forwarding failed");
                    }
                } else if let Err(error) =
                    virtual_touchpad.emit_touch(&filtered.touches, raw.buttons)
                {
                    warn!(%error, "virtual touchpad emit failed");
                }

                if output.wheel.vertical_hi_res != 0 {
                    if let Err(error) = virtual_wheel.emit_v(output.wheel.vertical_hi_res) {
                        warn!(%error, "vertical wheel emit failed");
                    }
                }
                if output.wheel.horizontal_hi_res != 0 {
                    if let Err(error) = virtual_wheel.emit_h(output.wheel.horizontal_hi_res) {
                        warn!(%error, "horizontal wheel emit failed");
                    }
                }
                if output
                    .events
                    .iter()
                    .any(|event| event.event == GestureEventKind::End)
                {
                    virtual_wheel.reset_remainders();
                }

                if let Some(server) = ipc.as_mut() {
                    for event in &output.events {
                        sequence = sequence.wrapping_add(1);
                        let message = EventMessage::from_gesture(sequence, event);
                        match encode_jsonl(&message) {
                            Ok(line) => server.broadcast(&line),
                            Err(error) => warn!(%error, "cannot encode IPC event"),
                        }
                    }
                }
            }
        }

        if fsm.is_gesture() && last_frame_at.elapsed() >= WATCHDOG {
            warn!("gesture watchdog fired; returning to idle");
            let output = fsm.force_idle(input.now_ms(), 0, mods);
            virtual_wheel.reset_remainders();
            if let Some(server) = ipc.as_mut() {
                for event in &output.events {
                    sequence = sequence.wrapping_add(1);
                    let message = EventMessage::from_gesture(sequence, event);
                    if let Ok(line) = encode_jsonl(&message) {
                        server.broadcast(&line);
                    }
                }
            }
        }

        if ready == 0 && !fsm.is_gesture() {
            continue;
        }
    }

    info!("shutting down");
    Ok(())
}

fn poll_timeout(fsm: &Fsm, last_frame_at: Instant) -> i32 {
    if !fsm.is_gesture() {
        return -1;
    }
    let remaining = WATCHDOG.saturating_sub(last_frame_at.elapsed());
    remaining.as_millis().min(i32::MAX as u128) as i32
}

fn handle_command(
    command: Command,
    config: &mut Config,
    fsm_config: &mut FsmConfig,
    fsm: &mut Fsm,
    mods: ModifierFlags,
) -> CommandResponse {
    match command {
        Command::Ping {} => {
            let mut response = CommandResponse::ok();
            response.data.insert("pong".into(), json!(true));
            response.data.insert("v".into(), json!(PROTOCOL_VERSION));
            response
        }
        Command::Status {} => {
            let mut response = CommandResponse::ok();
            response.data.insert("v".into(), json!(PROTOCOL_VERSION));
            response
                .data
                .insert("mode".into(), json!(fsm.mode_override().as_str()));
            response.data.insert(
                "effective_mode".into(),
                json!(fsm.effective_mode(fsm_config, mods).as_str()),
            );
            response
                .data
                .insert("state".into(), json!(fsm.state().name()));
            response.data.insert(
                "config".into(),
                json!({
                    "sensitivity": config.scroll.sensitivity,
                    "detent_deg": config.dial.detent_deg,
                    "reverse_vertical": config.scroll.reverse_vertical,
                }),
            );
            response
        }
        Command::SetMode { mode } => {
            fsm.set_mode_override(mode);
            let mut response = CommandResponse::ok();
            response.data.insert("mode".into(), json!(mode.as_str()));
            response
        }
        Command::SetConfig {
            sensitivity,
            detent_deg,
            reverse_vertical,
        } => {
            if let Some(value) = sensitivity {
                if !(-2..=2).contains(&value) {
                    return CommandResponse::error("sensitivity must be in -2..=2");
                }
            }
            if let Some(value) = detent_deg {
                if !value.is_finite() || value <= 0.0 {
                    return CommandResponse::error("detent_deg must be finite and > 0");
                }
            }

            if let Some(value) = sensitivity {
                config.scroll.sensitivity = value;
                fsm_config.sensitivity = value;
            }
            if let Some(value) = detent_deg {
                config.dial.detent_deg = value;
                fsm_config.detent_deg = value;
            }
            if let Some(value) = reverse_vertical {
                config.scroll.reverse_vertical = value;
                fsm_config.reverse_vertical = value;
            }

            let mut response = CommandResponse::ok();
            response.data.insert(
                "config".into(),
                json!({
                    "sensitivity": config.scroll.sensitivity,
                    "detent_deg": config.dial.detent_deg,
                    "reverse_vertical": config.scroll.reverse_vertical,
                }),
            );
            response
        }
    }
}

fn init_tracing(config: &Config, debug: bool) {
    let level = if debug {
        "debug".to_string()
    } else {
        config.log.level.clone()
    };
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("sv8_wheelpad={level}")));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .try_init();
}

fn notify_ready() -> std::io::Result<()> {
    use libsystemd::daemon::{notify, NotifyState};
    notify(false, &[NotifyState::Ready])
        .map(|_| ())
        .map_err(|error| std::io::Error::other(error.to_string()))
}

fn install_signal_handlers() -> Result<()> {
    use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};

    extern "C" fn stop(_signal: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }

    let action = SigAction::new(
        SigHandler::Handler(stop),
        SaFlags::empty(),
        SigSet::empty(),
    );
    unsafe {
        sigaction(Signal::SIGTERM, &action).map_err(|source| Error::Signal { source })?;
        sigaction(Signal::SIGINT, &action).map_err(|source| Error::Signal { source })?;
    }
    Ok(())
}
