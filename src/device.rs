use std::fs;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use evdev::raw_stream::RawDevice;
use evdev::{AbsoluteAxisCode, Device, EventType, InputEvent, KeyCode, PropType};

use crate::core::Capabilities;
use crate::raw::ABS_MT_TRACKING_ID;
use crate::uinput::DEFAULT_VIRTUAL_TOUCHPAD_NAME;

nix::ioctl_read_buf!(eviocgmtslots, b'E', 0x0a, u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxisInfo {
    pub min: i32,
    pub max: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Touchpad,
    Touchscreen,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventDeviceCapabilities {
    pub has_mt_slot: bool,
    pub has_mt_tracking_id: bool,
    pub has_mt_position_x: bool,
    pub has_mt_position_y: bool,
    pub has_abs_x: bool,
    pub has_abs_y: bool,
    pub is_pointer: bool,
    pub is_direct: bool,
    pub is_buttonpad: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub path: PathBuf,
    pub name: String,
    pub vendor: u16,
    pub product: u16,
    pub kind: DeviceKind,
    pub slot_range: Option<AxisInfo>,
    pub x_range: Option<AxisInfo>,
    pub y_range: Option<AxisInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryReport {
    pub summaries: Vec<DeviceSummary>,
    pub event_node_count: usize,
    pub unreadable_count: usize,
}

pub fn classify_device(caps: &EventDeviceCapabilities) -> DeviceKind {
    let has_type_b_multitouch = caps.has_mt_slot
        && caps.has_mt_tracking_id
        && caps.has_mt_position_x
        && caps.has_mt_position_y;

    if has_type_b_multitouch && caps.is_direct {
        DeviceKind::Touchscreen
    } else if has_type_b_multitouch && caps.is_pointer {
        DeviceKind::Touchpad
    } else {
        DeviceKind::Other
    }
}

pub fn event_device_paths(input_root: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(input_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };

    let mut paths = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            event_number(&path).map(|number| (number, path))
        })
        .collect::<Vec<_>>();

    paths.sort_by_key(|(number, _)| *number);

    Ok(paths.into_iter().map(|(_, path)| path).collect())
}

pub fn discover_devices(input_root: &Path) -> io::Result<Vec<DeviceSummary>> {
    Ok(discover_device_report(input_root)?.summaries)
}

pub fn discover_device_report(input_root: &Path) -> io::Result<DiscoveryReport> {
    let paths = event_device_paths(input_root)?;
    let event_node_count = paths.len();
    let mut summaries = Vec::new();
    let mut unreadable_count = 0;

    for path in paths {
        match Device::open(&path) {
            Ok(device) => summaries.push(summary_from_device(path, &device)),
            Err(_) => unreadable_count += 1,
        }
    }

    Ok(DiscoveryReport {
        summaries,
        event_node_count,
        unreadable_count,
    })
}

/// Reads keyboards without grabbing them, for the typing lockout. Only the time
/// of the latest key press leaves this type; key codes are never kept.
#[derive(Default)]
pub struct KeyboardMonitor {
    input_root: PathBuf,
    keyboards: Vec<RawDevice>,
}

impl KeyboardMonitor {
    pub fn new(input_root: PathBuf, typing_lockout: Duration) -> Self {
        let mut monitor = Self {
            input_root,
            keyboards: Vec::new(),
        };
        monitor.reconfigure(typing_lockout);
        monitor
    }

    /// A zero lockout closes every keyboard and opens none.
    pub fn reconfigure(&mut self, typing_lockout: Duration) {
        self.keyboards = if typing_lockout.is_zero() {
            Vec::new()
        } else {
            event_device_paths(&self.input_root)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|path| RawDevice::open(path).ok())
                .filter(|device| {
                    is_typing_keyboard(device.name().unwrap_or_default(), device.supported_keys())
                })
                .collect()
        };
    }

    pub(crate) fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.keyboards.iter().map(AsRawFd::as_raw_fd)
    }

    pub fn names(&self) -> Vec<String> {
        self.keyboards
            .iter()
            .map(|device| device.name().unwrap_or("unknown").to_string())
            .collect()
    }

    /// Drains queued events without blocking. A keyboard that fails to read,
    /// such as one that was unplugged, is dropped.
    pub fn latest_press(&mut self) -> Option<Duration> {
        let mut latest = None;
        self.keyboards
            .retain_mut(|device| match latest_queued_press(device) {
                Ok(pressed_at) => {
                    latest = latest.max(pressed_at);
                    true
                }
                Err(_) => false,
            });
        latest
    }
}

fn latest_queued_press(device: &mut RawDevice) -> io::Result<Option<Duration>> {
    let mut latest = None;
    while wait_for_raw_device_events(device, Duration::ZERO)? {
        latest = latest.max(latest_press_at(device.fetch_events()?));
    }
    Ok(latest)
}

fn latest_press_at(events: impl IntoIterator<Item = InputEvent>) -> Option<Duration> {
    events
        .into_iter()
        .filter(|event| event.event_type() == EventType::KEY && event.value() != 0)
        .filter_map(|event| event.timestamp().duration_since(UNIX_EPOCH).ok())
        .max()
}

// edgepad-keys, the slider's own virtual keyboard, lacks letter keys, but skip
// edgepad devices by name too so a slide can never lock out the next one.
fn is_typing_keyboard(name: &str, keys: Option<&evdev::AttributeSetRef<KeyCode>>) -> bool {
    !name.starts_with("edgepad") && keys.is_some_and(|keys| keys.contains(KeyCode::KEY_A))
}

pub fn wait_for_raw_device_events(device: &RawDevice, timeout: Duration) -> io::Result<bool> {
    wait_for_fd_readable(device.as_raw_fd(), timeout)
}

pub fn physical_touch_is_down(
    device: &RawDevice,
    capabilities: Option<Capabilities>,
) -> io::Result<bool> {
    let key_state = device.get_key_state()?;
    let btn_touch_down = key_state.contains(KeyCode::BTN_TOUCH);
    let Some(capabilities) = capabilities else {
        return Ok(btn_touch_down);
    };
    let tracking_ids = mt_slot_values(device, capabilities, ABS_MT_TRACKING_ID)?;
    Ok(touch_snapshot_is_down(btn_touch_down, &tracking_ids))
}

pub fn mt_slot_values(
    device: &RawDevice,
    capabilities: Capabilities,
    axis_code: u16,
) -> io::Result<Vec<i32>> {
    let slot_count = (capabilities.slot_max - capabilities.slot_min + 1) as usize;
    let mut request = vec![0_i32; slot_count + 1];
    request[0] = axis_code as i32;
    let request_bytes = unsafe {
        std::slice::from_raw_parts_mut(
            request.as_mut_ptr().cast::<u8>(),
            request.len() * std::mem::size_of::<i32>(),
        )
    };
    unsafe { eviocgmtslots(device.as_raw_fd(), request_bytes) }.map_err(io::Error::from)?;
    Ok(request[1..].to_vec())
}

fn touch_snapshot_is_down(btn_touch_down: bool, mt_tracking_ids: &[i32]) -> bool {
    btn_touch_down || mt_tracking_ids.iter().any(|tracking_id| *tracking_id >= 0)
}

pub(crate) fn read_interest(fd: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

pub(crate) fn wait_for_fd_readable(fd: RawFd, timeout: Duration) -> io::Result<bool> {
    let mut fds = [read_interest(fd)];
    poll_readable(&mut fds, Some(timeout))?;
    readable(&fds[0])
}

pub(crate) fn readable(fd: &libc::pollfd) -> io::Result<bool> {
    if fd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return Err(io::Error::from_raw_os_error(libc::ENODEV));
    }
    Ok(fd.revents & libc::POLLIN != 0)
}

pub(crate) fn poll_readable(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<()> {
    let started = timeout.filter(|t| !t.is_zero()).map(|_| Instant::now());
    loop {
        let timeout_ms = timeout.map_or(-1, |timeout| {
            let remaining =
                started.map_or(timeout, |start| timeout.saturating_sub(start.elapsed()));
            remaining
                .as_nanos()
                .div_ceil(1_000_000)
                .min(i32::MAX as u128) as i32
        });
        let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if result >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

pub fn touchpad_candidates(summaries: &[DeviceSummary]) -> Vec<&DeviceSummary> {
    summaries
        .iter()
        .filter(|summary| {
            summary.kind == DeviceKind::Touchpad && !is_edgepad_virtual_touchpad(summary)
        })
        .collect()
}

fn is_edgepad_virtual_touchpad(summary: &DeviceSummary) -> bool {
    summary.name == DEFAULT_VIRTUAL_TOUCHPAD_NAME
}

pub fn format_device_line(summary: &DeviceSummary) -> String {
    format!(
        "{} kind={} name={:?} id={:04x}:{:04x} slots={} x={} y={}",
        summary.path.display(),
        kind_name(summary.kind),
        summary.name,
        summary.vendor,
        summary.product,
        format_axis(summary.slot_range),
        format_axis(summary.x_range),
        format_axis(summary.y_range)
    )
}

fn summary_from_device(path: PathBuf, device: &Device) -> DeviceSummary {
    let caps = capabilities_from_device(device);
    let input_id = device.input_id();

    DeviceSummary {
        path,
        name: device.name().unwrap_or("unknown").to_string(),
        vendor: input_id.vendor(),
        product: input_id.product(),
        kind: classify_device(&caps),
        slot_range: axis_info(device, AbsoluteAxisCode::ABS_MT_SLOT),
        x_range: axis_info(device, AbsoluteAxisCode::ABS_MT_POSITION_X),
        y_range: axis_info(device, AbsoluteAxisCode::ABS_MT_POSITION_Y),
    }
}

fn capabilities_from_device(device: &Device) -> EventDeviceCapabilities {
    let axes = device.supported_absolute_axes();
    let props = device.properties();

    EventDeviceCapabilities {
        has_mt_slot: axes.is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_MT_SLOT)),
        has_mt_tracking_id: axes
            .is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_MT_TRACKING_ID)),
        has_mt_position_x: axes
            .is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_MT_POSITION_X)),
        has_mt_position_y: axes
            .is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_MT_POSITION_Y)),
        has_abs_x: axes.is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_X)),
        has_abs_y: axes.is_some_and(|axes| axes.contains(AbsoluteAxisCode::ABS_Y)),
        is_pointer: props.contains(PropType::POINTER),
        is_direct: props.contains(PropType::DIRECT),
        is_buttonpad: props.contains(PropType::BUTTONPAD),
    }
}

fn axis_info(device: &Device, wanted: AbsoluteAxisCode) -> Option<AxisInfo> {
    device.get_absinfo().ok()?.find_map(|(axis, info)| {
        (axis == wanted).then_some(AxisInfo {
            min: info.minimum(),
            max: info.maximum(),
        })
    })
}

fn event_number(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?;
    let number = name.strip_prefix("event")?;
    if number.is_empty() {
        return None;
    }
    number.parse::<u32>().ok()
}

fn kind_name(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Touchpad => "touchpad",
        DeviceKind::Touchscreen => "touchscreen",
        DeviceKind::Other => "other",
    }
}

fn format_axis(axis: Option<AxisInfo>) -> String {
    match axis {
        Some(axis) => format!("{}..={}", axis.min, axis.max),
        None => "n/a".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn wait_for_fd_readable_reports_timeout_and_ready_data() {
        let (reader, mut writer) = UnixStream::pair().expect("socket pair should be created");

        assert!(!wait_for_fd_readable(reader.as_raw_fd(), Duration::ZERO)
            .expect("empty socket should be polled"));

        writer
            .write_all(b"x")
            .expect("socket should accept test data");

        assert!(
            wait_for_fd_readable(reader.as_raw_fd(), Duration::from_millis(100))
                .expect("readable socket should be polled")
        );
    }

    #[test]
    fn typing_lockout_reads_letter_keyboards_but_not_edgepad_devices() {
        let mut letters = evdev::AttributeSet::<KeyCode>::new();
        letters.insert(KeyCode::KEY_A);
        let mut media = evdev::AttributeSet::<KeyCode>::new();
        media.insert(KeyCode::KEY_VOLUMEUP);

        assert!(is_typing_keyboard(
            "AT Translated Set 2 keyboard",
            Some(&letters)
        ));
        assert!(!is_typing_keyboard("edgepad-keys", Some(&letters)));
        assert!(!is_typing_keyboard("Asus WMI hotkeys", Some(&media)));
        assert!(!is_typing_keyboard("Power Button", None));
    }

    #[test]
    fn typing_lockout_keeps_only_the_latest_press_time() {
        let event = |sec, type_: EventType, value| {
            InputEvent::from(libc::input_event {
                time: libc::timeval {
                    tv_sec: sec,
                    tv_usec: 0,
                },
                type_: type_.0,
                code: KeyCode::KEY_A.0,
                value,
            })
        };

        assert_eq!(
            latest_press_at([
                event(10, EventType::KEY, 1),
                event(11, EventType::KEY, 2),
                event(12, EventType::KEY, 0),
                event(13, EventType::MISC, 1),
            ]),
            Some(Duration::from_secs(11))
        );
        assert_eq!(latest_press_at([event(12, EventType::KEY, 0)]), None);
    }

    #[test]
    fn touch_snapshot_treats_active_mt_tracking_id_as_touch_down() {
        assert!(touch_snapshot_is_down(false, &[42, -1, -1]));
    }

    #[test]
    fn touch_snapshot_treats_all_released_slots_as_idle() {
        assert!(!touch_snapshot_is_down(false, &[-1, -1, -1]));
    }
}
