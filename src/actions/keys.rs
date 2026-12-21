use std::io;
use std::sync::{Arc, Mutex};

use evdev::{uinput::VirtualDevice, AttributeSet, KeyCode, KeyEvent};

use crate::config::MediaKeys;

#[derive(Debug, Clone)]
pub(super) struct MediaKeyboard(Arc<Mutex<Option<VirtualDevice>>>);

impl MediaKeyboard {
    pub(super) fn open() -> io::Result<Self> {
        Ok(Self(Arc::new(Mutex::new(Some(create_device()?)))))
    }

    pub(super) fn tap(&self, keys: MediaKeys) -> io::Result<()> {
        let mut device = self.0.lock().expect("media keyboard lock poisoned");
        let keyboard = match device.as_mut() {
            Some(keyboard) => keyboard,
            None => device.insert(create_device()?),
        };
        let result = emit_chord(keys, |key, value| {
            keyboard.emit(&[*KeyEvent::new(key, value)])
        });
        if result.is_err() {
            // Dropping the device releases any keys whose key-up write failed.
            *device = None;
        }
        result
    }
}

fn create_device() -> io::Result<VirtualDevice> {
    let mut keys: AttributeSet<KeyCode> = MediaKeys::SUPPORTED.into_iter().collect();
    keys.insert(KeyCode::KEY_LEFTSHIFT);
    VirtualDevice::builder()?
        .name("edgepad-keys")
        .with_keys(&keys)?
        .build()
}

fn emit_chord(
    keys: MediaKeys,
    mut emit: impl FnMut(KeyCode, i32) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    if keys.shift() {
        result = emit(KeyCode::KEY_LEFTSHIFT, 1);
    }
    if result.is_ok() {
        result = emit(keys.key(), 1).and(emit(keys.key(), 0));
    }
    if keys.shift() {
        result = result.and(emit(KeyCode::KEY_LEFTSHIFT, 0));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EdgepadConfig, SliderActionConfig};
    use crate::core::SliderDirection;

    #[test]
    fn failed_press_or_release_still_attempts_to_release_shift() {
        let keys = MediaKeys::new(KeyCode::KEY_VOLUMEUP, true).unwrap();
        for failure in [1, 2, 3] {
            let mut reports = Vec::new();
            let result = emit_chord(keys, |key, value| {
                reports.push((key, value));
                if reports.len() == failure {
                    return Err(io::Error::other("write failed"));
                }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(reports.last(), Some(&(KeyCode::KEY_LEFTSHIFT, 0)));
        }
    }

    #[test]
    fn zenbook_sliders_emit_one_transition_per_report_and_release_shift_last() {
        let config = EdgepadConfig::parse(include_str!("../../examples/zenbook-s14.toml")).unwrap();
        for (slider, direction, key, shifted) in [
            (0, SliderDirection::Up, KeyCode::KEY_VOLUMEUP, true),
            (0, SliderDirection::Down, KeyCode::KEY_VOLUMEDOWN, true),
            (1, SliderDirection::Up, KeyCode::KEY_BRIGHTNESSUP, false),
            (1, SliderDirection::Down, KeyCode::KEY_BRIGHTNESSDOWN, false),
        ] {
            let SliderActionConfig::Keys(keys) = config.sliders[slider].action_for(direction)
            else {
                panic!("expected native keys")
            };
            let mut reports = Vec::new();
            emit_chord(*keys, |key, value| {
                reports.push((key, value));
                Ok(())
            })
            .unwrap();
            let shift = KeyCode::KEY_LEFTSHIFT;
            let expected = if shifted {
                vec![(shift, 1), (key, 1), (key, 0), (shift, 0)]
            } else {
                vec![(key, 1), (key, 0)]
            };
            assert_eq!(reports, expected);
        }
    }
}
