//! Pure-Rust Linux `evdev` (`/dev/input/event*`) Xbox/Handheld controller listener.
//!
//! Zero `libudev-sys` C header dependency so it builds and runs natively on immutable Bazzite hosts,
//! supporting InputPlumber / Steam Virtual Xbox 360 pads, ROG Ally built-in controllers, and hotplugging.

use std::collections::HashMap;
use std::fs;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::ui::focus::FocusDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GamepadAction {
    Move(FocusDir),
    RightStick(FocusDir),
    Confirm,         // Xbox A (South) pressed
    ConfirmReleased, // Xbox A (South) released (for press-and-hold safety actions)
    Back,            // Xbox B (East)
    ShortcutX,       // Xbox X (West)
    ShortcutY,       // Xbox Y (North)
    BumperLeft,      // LB (L1)
    BumperRight,     // RB (R1)
    TriggerLeft,     // LT (L2)
    TriggerRight,    // RT (R2)
    Menu,            // Start / Menu (≡)
}

#[cfg(target_os = "linux")]
mod linux_evdev {
    use super::*;

    const EV_KEY: u16 = 0x01;
    const EV_ABS: u16 = 0x03;

    const BTN_SOUTH: u16 = 0x130; // A
    const BTN_EAST: u16 = 0x131;  // B
    const BTN_NORTH: u16 = 0x134; // Y
    const BTN_WEST: u16 = 0x133;  // X
    const BTN_TL: u16 = 0x136;    // LB
    const BTN_TR: u16 = 0x137;    // RB
    const BTN_TL2: u16 = 0x138;   // Digital LT
    const BTN_TR2: u16 = 0x139;   // Digital RT
    const BTN_START: u16 = 0x13b; // Menu

    const BTN_DPAD_UP: u16 = 0x220;
    const BTN_DPAD_DOWN: u16 = 0x221;
    const BTN_DPAD_LEFT: u16 = 0x222;
    const BTN_DPAD_RIGHT: u16 = 0x223;

    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;
    const ABS_Z: u16 = 0x02;     // Analog LT (`xpad` / InputPlumber)
    const ABS_RX: u16 = 0x03;    // Right Stick X
    const ABS_RY: u16 = 0x04;    // Right Stick Y
    const ABS_RZ: u16 = 0x05;    // Analog RT (`xpad` / InputPlumber)
    const ABS_GAS: u16 = 0x09;   // Analog RT (HID / Bluetooth)
    const ABS_BRAKE: u16 = 0x0a; // Analog LT (HID / Bluetooth)
    const ABS_HAT0X: u16 = 0x10;
    const ABS_HAT0Y: u16 = 0x11;

    #[repr(C)]
    struct InputEvent {
        tv_sec: libc::time_t,
        tv_usec: libc::suseconds_t,
        type_: u16,
        code: u16,
        value: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct InputAbsInfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    const fn eviocgbit(ev: u32, len: u32) -> libc::c_ulong {
        ((2u32 << 30) | (len << 16) | ((b'E' as u32) << 8) | (0x20 + ev)) as libc::c_ulong
    }

    const fn eviocgabs(abs: u32) -> libc::c_ulong {
        ((2u32 << 30)
            | ((std::mem::size_of::<InputAbsInfo>() as u32) << 16)
            | ((b'E' as u32) << 8)
            | (0x40 + abs)) as libc::c_ulong
    }

    const DPAD_BIT_UP: u8 = 1 << 0;
    const DPAD_BIT_DOWN: u8 = 1 << 1;
    const DPAD_BIT_LEFT: u8 = 1 << 2;
    const DPAD_BIT_RIGHT: u8 = 1 << 3;

    struct PadDevice {
        fd: RawFd,
        abs_x: InputAbsInfo,
        abs_y: InputAbsInfo,
        abs_rx: InputAbsInfo,
        abs_ry: InputAbsInfo,
        abs_z: InputAbsInfo,
        abs_rz: InputAbsInfo,
        abs_brake: InputAbsInfo,
        abs_gas: InputAbsInfo,
        stick_dir_x: i8,
        stick_dir_y: i8,
        rstick_dir_x: i8,
        rstick_dir_y: i8,
        hat_dir_x: i8,
        hat_dir_y: i8,
        dpad_mask: u8,
        lt_pressed: bool,
        rt_pressed: bool,
    }

    impl PadDevice {
        fn active_left_dir(&self) -> Option<FocusDir> {
            if (self.dpad_mask & DPAD_BIT_UP) != 0 || self.hat_dir_y < 0 || self.stick_dir_y < 0 {
                Some(FocusDir::Up)
            } else if (self.dpad_mask & DPAD_BIT_DOWN) != 0
                || self.hat_dir_y > 0
                || self.stick_dir_y > 0
            {
                Some(FocusDir::Down)
            } else if (self.dpad_mask & DPAD_BIT_LEFT) != 0
                || self.hat_dir_x < 0
                || self.stick_dir_x < 0
            {
                Some(FocusDir::Left)
            } else if (self.dpad_mask & DPAD_BIT_RIGHT) != 0
                || self.hat_dir_x > 0
                || self.stick_dir_x > 0
            {
                Some(FocusDir::Right)
            } else {
                None
            }
        }

        fn active_right_dir(&self) -> Option<FocusDir> {
            if self.rstick_dir_y < 0 {
                Some(FocusDir::Up)
            } else if self.rstick_dir_y > 0 {
                Some(FocusDir::Down)
            } else if self.rstick_dir_x < 0 {
                Some(FocusDir::Left)
            } else if self.rstick_dir_x > 0 {
                Some(FocusDir::Right)
            } else {
                None
            }
        }
    }

    impl Drop for PadDevice {
        fn drop(&mut self) {
            if self.fd >= 0 {
                unsafe {
                    let _ = libc::close(self.fd);
                }
            }
        }
    }

    const CROSS_DEVICE_DEDUP_WINDOW: Duration = Duration::from_millis(45);

    pub struct GamepadPoller {
        devices: HashMap<PathBuf, PadDevice>,
        last_scan: Instant,
        held_dir: Option<(FocusDir, Instant, Instant)>,
        held_rstick: Option<(FocusDir, Instant, Instant)>,
        recent_emitted: Vec<(GamepadAction, PathBuf, Instant)>,
    }

    impl Default for GamepadPoller {
        fn default() -> Self {
            Self::new()
        }
    }

    impl GamepadPoller {
        pub fn new() -> Self {
            let mut poller = Self {
                devices: HashMap::new(),
                last_scan: Instant::now() - Duration::from_secs(10),
                held_dir: None,
                held_rstick: None,
                recent_emitted: Vec::with_capacity(16),
            };
            poller.rescan_devices();
            poller
        }

        pub fn poll_actions(&mut self) -> Vec<GamepadAction> {
            let now = Instant::now();
            if now.duration_since(self.last_scan) >= Duration::from_secs(2) {
                self.last_scan = now;
                self.rescan_devices();
            }

            let mut raw_actions: Vec<(PathBuf, GamepadAction)> = Vec::new();
            let mut disconnected = Vec::new();

            for (path, dev) in &mut self.devices {
                let mut ev_buf = [0u8; std::mem::size_of::<InputEvent>() * 16];
                loop {
                    let n = unsafe {
                        libc::read(
                            dev.fd,
                            ev_buf.as_mut_ptr() as *mut libc::c_void,
                            ev_buf.len(),
                        )
                    };
                    if n < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            || err.kind() == std::io::ErrorKind::Interrupted
                        {
                            break;
                        }
                        disconnected.push(path.clone());
                        break;
                    }
                    let step = std::mem::size_of::<InputEvent>();
                    if (n as usize) < step {
                        break;
                    }
                    let count = (n as usize) / step;
                    for i in 0..count {
                        let ev: InputEvent = unsafe {
                            std::ptr::read_unaligned(
                                ev_buf[i * step..].as_ptr() as *const InputEvent
                            )
                        };
                        if let Some(act) = translate_event(
                            dev,
                            &ev,
                            &mut self.held_dir,
                            &mut self.held_rstick,
                            now,
                        ) {
                            raw_actions.push((path.clone(), act));
                        }
                    }
                }
            }

            for dead in disconnected {
                self.devices.remove(&dead);
            }

            // Reconcile global held repeat slots against still-connected devices so unplugging a pad
            // mid-hold stops auto-repeat immediately while an idle virtual pad never cancels an active pad.
            reconcile_held_slot_with_devices(
                &mut self.held_dir,
                self.devices.values().find_map(PadDevice::active_left_dir),
                now,
            );
            reconcile_held_slot_with_devices(
                &mut self.held_rstick,
                self.devices.values().find_map(PadDevice::active_right_dir),
                now,
            );

            // Deduplicate identical simultaneous events across distinct physical + InputPlumber virtual nodes
            let mut deduped = dedup_cross_device_actions(&mut self.recent_emitted, raw_actions, now);

            // Key-repeat for held D-Pad / Left Stick
            if let Some((dir, pressed_at, ref mut last_rep)) = self.held_dir {
                if now.duration_since(pressed_at) >= Duration::from_millis(320)
                    && now.duration_since(*last_rep) >= Duration::from_millis(125)
                {
                    *last_rep = now;
                    deduped.push(GamepadAction::Move(dir));
                }
            }

            // Key-repeat for held Right Stick (carousel paging & news row scrolling)
            if let Some((dir, pressed_at, ref mut last_rep)) = self.held_rstick {
                if now.duration_since(pressed_at) >= Duration::from_millis(320)
                    && now.duration_since(*last_rep) >= Duration::from_millis(125)
                {
                    *last_rep = now;
                    deduped.push(GamepadAction::RightStick(dir));
                }
            }

            deduped
        }

        fn rescan_devices(&mut self) {
            let Ok(rd) = fs::read_dir("/dev/input") else {
                return;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !fname.starts_with("event") || self.devices.contains_key(&path) {
                    continue;
                }
                if let Some(dev) = try_open_gamepad(&path) {
                    self.devices.insert(path, dev);
                }
            }
        }
    }

    fn try_open_gamepad(path: &Path) -> Option<PadDevice> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }

        let mut key_bits = [0u8; 96];
        let rc = unsafe {
            libc::ioctl(
                fd,
                eviocgbit(EV_KEY as u32, key_bits.len() as u32),
                key_bits.as_mut_ptr(),
            )
        };
        let has_bit = |code: u16| -> bool {
            let byte_idx = (code as usize) / 8;
            let bit_idx = (code as usize) % 8;
            byte_idx < key_bits.len() && (key_bits[byte_idx] & (1 << bit_idx)) != 0
        };
        // Require Xbox South (A) + East (B) and exclude full QWERTY keyboard nodes (`KEY_Q = 16`).
        let is_gamepad_keys = rc >= 0 && has_bit(BTN_SOUTH) && has_bit(BTN_EAST) && !has_bit(16);

        if !is_gamepad_keys {
            unsafe {
                let _ = libc::close(fd);
            }
            return None;
        }

        let mut abs_x = InputAbsInfo::default();
        let mut abs_y = InputAbsInfo::default();
        let mut abs_rx = InputAbsInfo::default();
        let mut abs_ry = InputAbsInfo::default();
        let mut abs_z = InputAbsInfo::default();
        let mut abs_rz = InputAbsInfo::default();
        let mut abs_brake = InputAbsInfo::default();
        let mut abs_gas = InputAbsInfo::default();
        unsafe {
            let _ = libc::ioctl(fd, eviocgabs(ABS_X as u32), &mut abs_x);
            let _ = libc::ioctl(fd, eviocgabs(ABS_Y as u32), &mut abs_y);
            let _ = libc::ioctl(fd, eviocgabs(ABS_RX as u32), &mut abs_rx);
            let _ = libc::ioctl(fd, eviocgabs(ABS_RY as u32), &mut abs_ry);
            let _ = libc::ioctl(fd, eviocgabs(ABS_Z as u32), &mut abs_z);
            let _ = libc::ioctl(fd, eviocgabs(ABS_RZ as u32), &mut abs_rz);
            let _ = libc::ioctl(fd, eviocgabs(ABS_BRAKE as u32), &mut abs_brake);
            let _ = libc::ioctl(fd, eviocgabs(ABS_GAS as u32), &mut abs_gas);
        }
        if abs_x.maximum <= abs_x.minimum || abs_y.maximum <= abs_y.minimum {
            unsafe {
                let _ = libc::close(fd);
            }
            return None;
        }

        // Seed initial stick & trigger state so resting offsets never trigger phantom actions
        let init_sx = {
            let d = normalize_axis(abs_x.value, &abs_x);
            if d == 99 { 0 } else { d }
        };
        let init_sy = {
            let d = normalize_axis(abs_y.value, &abs_y);
            if d == 99 { 0 } else { d }
        };
        let init_rx = {
            let d = normalize_axis(abs_rx.value, &abs_rx);
            if d == 99 { 0 } else { d }
        };
        let init_ry = {
            let d = normalize_axis(abs_ry.value, &abs_ry);
            if d == 99 { 0 } else { d }
        };
        let init_lt = normalize_trigger(abs_z.value, &abs_z)
            .or_else(|| normalize_trigger(abs_brake.value, &abs_brake))
            .unwrap_or(false);
        let init_rt = normalize_trigger(abs_rz.value, &abs_rz)
            .or_else(|| normalize_trigger(abs_gas.value, &abs_gas))
            .unwrap_or(false);

        Some(PadDevice {
            fd,
            abs_x,
            abs_y,
            abs_rx,
            abs_ry,
            abs_z,
            abs_rz,
            abs_brake,
            abs_gas,
            stick_dir_x: init_sx,
            stick_dir_y: init_sy,
            rstick_dir_x: init_rx,
            rstick_dir_y: init_ry,
            hat_dir_x: 0,
            hat_dir_y: 0,
            dpad_mask: 0,
            lt_pressed: init_lt,
            rt_pressed: init_rt,
        })
    }

    fn reconcile_held_slot_with_devices(
        slot: &mut Option<(FocusDir, Instant, Instant)>,
        any_device_dir: Option<FocusDir>,
        now: Instant,
    ) {
        match (*slot, any_device_dir) {
            (_, None) => *slot = None,
            (Some((cur_dir, _, _)), Some(dev_dir)) if cur_dir != dev_dir => {
                *slot = Some((dev_dir, now, now));
            }
            (None, Some(dev_dir)) => {
                *slot = Some((dev_dir, now, now));
            }
            _ => {}
        }
    }

    fn dedup_cross_device_actions(
        recent_emitted: &mut Vec<(GamepadAction, PathBuf, Instant)>,
        raw_actions: Vec<(PathBuf, GamepadAction)>,
        now: Instant,
    ) -> Vec<GamepadAction> {
        recent_emitted.retain(|(_, _, t)| now.saturating_duration_since(*t) < CROSS_DEVICE_DEDUP_WINDOW);
        let mut deduped = Vec::with_capacity(raw_actions.len());
        for (dev_path, act) in raw_actions {
            let suppress = recent_emitted.iter().any(|(prev_act, prev_path, prev_t)| {
                *prev_act == act
                    && *prev_path != dev_path
                    && now.saturating_duration_since(*prev_t) < CROSS_DEVICE_DEDUP_WINDOW
            });
            if !suppress {
                if let Some(existing) = recent_emitted
                    .iter_mut()
                    .find(|(a, p, _)| *a == act && *p == dev_path)
                {
                    existing.2 = now;
                } else {
                    recent_emitted.push((act, dev_path, now));
                }
                deduped.push(act);
            }
        }
        deduped
    }

    fn normalize_trigger(val: i32, info: &InputAbsInfo) -> Option<bool> {
        if info.maximum <= info.minimum {
            return None;
        }
        let span = (info.maximum as i64 - info.minimum as i64).max(1);
        let pct = ((val as i64 - info.minimum as i64) * 100) / span;
        if pct >= 45 {
            Some(true)
        } else if pct <= 20 {
            Some(false)
        } else {
            None
        }
    }

    fn normalize_axis(val: i32, info: &InputAbsInfo) -> i8 {
        if info.maximum <= info.minimum {
            return 0;
        }
        let mid = (info.minimum as i64 + info.maximum as i64) / 2;
        let half = ((info.maximum as i64 - info.minimum as i64) / 2).max(1);
        let norm = ((val as i64 - mid) * 100) / half;
        if norm <= -50 {
            -1
        } else if norm >= 50 {
            1
        } else if norm.abs() <= 30 {
            0
        } else {
            99 // hysteresis band
        }
    }

    fn translate_event(
        dev: &mut PadDevice,
        ev: &InputEvent,
        held_dir: &mut Option<(FocusDir, Instant, Instant)>,
        held_rstick: &mut Option<(FocusDir, Instant, Instant)>,
        now: Instant,
    ) -> Option<GamepadAction> {
        match ev.type_ {
            EV_KEY => {
                if ev.value == 0 {
                    if ev.code == BTN_SOUTH {
                        return Some(GamepadAction::ConfirmReleased);
                    }
                    // Release D-Pad button repeat if matching
                    let rel_bit_and_dir = match ev.code {
                        BTN_DPAD_UP => Some((DPAD_BIT_UP, FocusDir::Up)),
                        BTN_DPAD_DOWN => Some((DPAD_BIT_DOWN, FocusDir::Down)),
                        BTN_DPAD_LEFT => Some((DPAD_BIT_LEFT, FocusDir::Left)),
                        BTN_DPAD_RIGHT => Some((DPAD_BIT_RIGHT, FocusDir::Right)),
                        _ => None,
                    };
                    if let Some((bit, rd)) = rel_bit_and_dir {
                        dev.dpad_mask &= !bit;
                        if let Some((cur, _, _)) = *held_dir {
                            if rd == cur {
                                *held_dir = dev.active_left_dir().map(|d| (d, now, now));
                            }
                        }
                    }
                    return None;
                }
                if ev.value != 1 {
                    return None;
                }
                match ev.code {
                    BTN_SOUTH => Some(GamepadAction::Confirm),
                    BTN_EAST => Some(GamepadAction::Back),
                    BTN_WEST => Some(GamepadAction::ShortcutX),
                    BTN_NORTH => Some(GamepadAction::ShortcutY),
                    BTN_TL => Some(GamepadAction::BumperLeft),
                    BTN_TR => Some(GamepadAction::BumperRight),
                    BTN_TL2 => Some(GamepadAction::TriggerLeft),
                    BTN_TR2 => Some(GamepadAction::TriggerRight),
                    BTN_START => Some(GamepadAction::Menu),
                    BTN_DPAD_UP => {
                        dev.dpad_mask |= DPAD_BIT_UP;
                        *held_dir = Some((FocusDir::Up, now, now));
                        Some(GamepadAction::Move(FocusDir::Up))
                    }
                    BTN_DPAD_DOWN => {
                        dev.dpad_mask |= DPAD_BIT_DOWN;
                        *held_dir = Some((FocusDir::Down, now, now));
                        Some(GamepadAction::Move(FocusDir::Down))
                    }
                    BTN_DPAD_LEFT => {
                        dev.dpad_mask |= DPAD_BIT_LEFT;
                        *held_dir = Some((FocusDir::Left, now, now));
                        Some(GamepadAction::Move(FocusDir::Left))
                    }
                    BTN_DPAD_RIGHT => {
                        dev.dpad_mask |= DPAD_BIT_RIGHT;
                        *held_dir = Some((FocusDir::Right, now, now));
                        Some(GamepadAction::Move(FocusDir::Right))
                    }
                    _ => None,
                }
            }
            EV_ABS => match ev.code {
                ABS_HAT0X => {
                    let d = ev.value.signum() as i8;
                    if d == dev.hat_dir_x {
                        return None;
                    }
                    dev.hat_dir_x = d;
                    match d {
                        -1 => {
                            *held_dir = Some((FocusDir::Left, now, now));
                            Some(GamepadAction::Move(FocusDir::Left))
                        }
                        1 => {
                            *held_dir = Some((FocusDir::Right, now, now));
                            Some(GamepadAction::Move(FocusDir::Right))
                        }
                        _ => {
                            if matches!(held_dir, Some((FocusDir::Left | FocusDir::Right, _, _))) {
                                *held_dir = None;
                            }
                            None
                        }
                    }
                }
                ABS_HAT0Y => {
                    let d = ev.value.signum() as i8;
                    if d == dev.hat_dir_y {
                        return None;
                    }
                    dev.hat_dir_y = d;
                    match d {
                        -1 => {
                            *held_dir = Some((FocusDir::Up, now, now));
                            Some(GamepadAction::Move(FocusDir::Up))
                        }
                        1 => {
                            *held_dir = Some((FocusDir::Down, now, now));
                            Some(GamepadAction::Move(FocusDir::Down))
                        }
                        _ => {
                            if matches!(held_dir, Some((FocusDir::Up | FocusDir::Down, _, _))) {
                                *held_dir = None;
                            }
                            None
                        }
                    }
                }
                ABS_X => {
                    let d = normalize_axis(ev.value, &dev.abs_x);
                    if d == 99 || d == dev.stick_dir_x {
                        return None;
                    }
                    dev.stick_dir_x = d;
                    match d {
                        -1 => {
                            *held_dir = Some((FocusDir::Left, now, now));
                            Some(GamepadAction::Move(FocusDir::Left))
                        }
                        1 => {
                            *held_dir = Some((FocusDir::Right, now, now));
                            Some(GamepadAction::Move(FocusDir::Right))
                        }
                        _ => {
                            if matches!(held_dir, Some((FocusDir::Left | FocusDir::Right, _, _))) {
                                *held_dir = None;
                            }
                            None
                        }
                    }
                }
                ABS_Y => {
                    let d = normalize_axis(ev.value, &dev.abs_y);
                    if d == 99 || d == dev.stick_dir_y {
                        return None;
                    }
                    dev.stick_dir_y = d;
                    match d {
                        -1 => {
                            *held_dir = Some((FocusDir::Up, now, now));
                            Some(GamepadAction::Move(FocusDir::Up))
                        }
                        1 => {
                            *held_dir = Some((FocusDir::Down, now, now));
                            Some(GamepadAction::Move(FocusDir::Down))
                        }
                        _ => {
                            if matches!(held_dir, Some((FocusDir::Up | FocusDir::Down, _, _))) {
                                *held_dir = None;
                            }
                            None
                        }
                    }
                }
                ABS_RX => {
                    let d = normalize_axis(ev.value, &dev.abs_rx);
                    if d == 99 || d == dev.rstick_dir_x {
                        return None;
                    }
                    dev.rstick_dir_x = d;
                    match d {
                        -1 => {
                            *held_rstick = Some((FocusDir::Left, now, now));
                            Some(GamepadAction::RightStick(FocusDir::Left))
                        }
                        1 => {
                            *held_rstick = Some((FocusDir::Right, now, now));
                            Some(GamepadAction::RightStick(FocusDir::Right))
                        }
                        _ => {
                            if matches!(held_rstick, Some((FocusDir::Left | FocusDir::Right, _, _)))
                            {
                                *held_rstick = None;
                            }
                            None
                        }
                    }
                }
                ABS_RY => {
                    let d = normalize_axis(ev.value, &dev.abs_ry);
                    if d == 99 || d == dev.rstick_dir_y {
                        return None;
                    }
                    dev.rstick_dir_y = d;
                    match d {
                        -1 => {
                            *held_rstick = Some((FocusDir::Up, now, now));
                            Some(GamepadAction::RightStick(FocusDir::Up))
                        }
                        1 => {
                            *held_rstick = Some((FocusDir::Down, now, now));
                            Some(GamepadAction::RightStick(FocusDir::Down))
                        }
                        _ => {
                            if matches!(held_rstick, Some((FocusDir::Up | FocusDir::Down, _, _))) {
                                *held_rstick = None;
                            }
                            None
                        }
                    }
                }
                ABS_Z | ABS_BRAKE => {
                    let info = if ev.code == ABS_Z {
                        &dev.abs_z
                    } else {
                        &dev.abs_brake
                    };
                    let state = normalize_trigger(ev.value, info)?;
                    if state == dev.lt_pressed {
                        return None;
                    }
                    dev.lt_pressed = state;
                    state.then_some(GamepadAction::TriggerLeft)
                }
                ABS_RZ | ABS_GAS => {
                    let info = if ev.code == ABS_RZ {
                        &dev.abs_rz
                    } else {
                        &dev.abs_gas
                    };
                    let state = normalize_trigger(ev.value, info)?;
                    if state == dev.rt_pressed {
                        return None;
                    }
                    dev.rt_pressed = state;
                    state.then_some(GamepadAction::TriggerRight)
                }
                _ => None,
            },
            _ => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn axis_and_trigger_hysteresis_and_cross_device_dedup_hold() {
            let stick_info = InputAbsInfo {
                value: 0,
                minimum: -32768,
                maximum: 32767,
                fuzz: 0,
                flat: 0,
                resolution: 0,
            };
            assert_eq!(normalize_axis(0, &stick_info), 0);
            assert_eq!(normalize_axis(-20000, &stick_info), -1);
            assert_eq!(normalize_axis(20000, &stick_info), 1);
            // 40% deflection sits in hysteresis band (`99`)
            assert_eq!(normalize_axis(13100, &stick_info), 99);

            let trig_info = InputAbsInfo {
                value: 0,
                minimum: 0,
                maximum: 255,
                fuzz: 0,
                flat: 0,
                resolution: 0,
            };
            assert_eq!(normalize_trigger(10, &trig_info), Some(false));
            assert_eq!(normalize_trigger(80, &trig_info), None);
            assert_eq!(normalize_trigger(180, &trig_info), Some(true));

            // Cross-device 45ms dedup:
            // 1. Interleaved Confirm + ConfirmReleased from physical (`event4`) + virtual (`event19`)
            //    suppresses ONLY the virtual duplicate while keeping same-node rapid double-taps!
            let t0 = Instant::now();
            let mut recent = Vec::new();
            let phys = PathBuf::from("/dev/input/event4");
            let virt = PathBuf::from("/dev/input/event19");

            let batch1 = dedup_cross_device_actions(
                &mut recent,
                vec![
                    (phys.clone(), GamepadAction::Confirm),
                    (phys.clone(), GamepadAction::ConfirmReleased),
                    (virt.clone(), GamepadAction::Confirm),
                    (virt.clone(), GamepadAction::ConfirmReleased),
                ],
                t0,
            );
            assert_eq!(
                batch1,
                vec![GamepadAction::Confirm, GamepadAction::ConfirmReleased]
            );

            // 2. Rapid second tap on the SAME physical node within 20ms (< 45ms) MUST NOT be swallowed!
            let batch2 = dedup_cross_device_actions(
                &mut recent,
                vec![(phys.clone(), GamepadAction::Confirm)],
                t0 + Duration::from_millis(20),
            );
            assert_eq!(batch2, vec![GamepadAction::Confirm]);

            // 3. Disconnecting a held device clears `held_dir` while an active second device preserves it
            let mut held = Some((FocusDir::Down, t0, t0));
            reconcile_held_slot_with_devices(&mut held, Some(FocusDir::Down), t0);
            assert!(held.is_some());
            reconcile_held_slot_with_devices(&mut held, None, t0);
            assert!(held.is_none());
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_evdev::GamepadPoller;

#[cfg(not(target_os = "linux"))]
#[derive(Default)]
pub struct GamepadPoller;

#[cfg(not(target_os = "linux"))]
impl GamepadPoller {
    pub fn new() -> Self {
        Self
    }
    pub fn poll_actions(&mut self) -> Vec<GamepadAction> {
        Vec::new()
    }
}
