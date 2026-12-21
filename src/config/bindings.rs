//! Bindings describe actions. The actions module runs them.
//! Slider directions map onto negative/positive actions along the zone's axis.

use evdev::KeyCode;

use crate::core::{Gesture, GestureDirection, SliderAxis, SliderDirection, Zone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GestureBindingConfig {
    pub zone: Zone,
    pub direction: GestureDirection,
    pub action: GestureActionConfig,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SliderBindingConfig {
    pub zone: Zone,
    pub axis: SliderAxis,
    pub step: f32,
    pub negative: SliderActionConfig,
    pub positive: SliderActionConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliderActionConfig {
    Command { argv: Vec<String> },
    Keys(MediaKeys),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaKeys {
    key: KeyCode,
    shift: bool,
}

impl MediaKeys {
    pub(crate) const SUPPORTED: [KeyCode; 4] = [
        KeyCode::KEY_VOLUMEUP,
        KeyCode::KEY_VOLUMEDOWN,
        KeyCode::KEY_BRIGHTNESSUP,
        KeyCode::KEY_BRIGHTNESSDOWN,
    ];

    pub fn new(key: KeyCode, shift: bool) -> Result<Self, String> {
        if !Self::SUPPORTED.contains(&key) {
            return Err(format!("expected a volume or brightness key, got {key:?}"));
        }
        Ok(Self { key, shift })
    }

    pub fn key(self) -> KeyCode {
        self.key
    }

    pub fn shift(self) -> bool {
        self.shift
    }
}

fn command_argv<I, S>(argv: I) -> Result<Vec<String>, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let argv = argv.into_iter().map(Into::into).collect::<Vec<_>>();
    if argv.is_empty() {
        return Err("command action requires at least a program".to_string());
    }
    Ok(argv)
}

impl SliderActionConfig {
    pub fn command<I, S>(argv: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Ok(Self::Command {
            argv: command_argv(argv)?,
        })
    }

    pub(super) fn keys(names: &[String]) -> Result<Self, String> {
        let (name, shift) =
            match names {
                [key] => (key, false),
                [modifier, key] if modifier == "KEY_LEFTSHIFT" => (key, true),
                _ => return Err(
                    "expected one volume or brightness key, optionally preceded by KEY_LEFTSHIFT"
                        .to_string(),
                ),
            };
        let key = name.parse().map_err(|_| format!("unknown key {name:?}"))?;
        MediaKeys::new(key, shift).map(Self::Keys)
    }

    pub fn program(&self) -> Option<&str> {
        match self {
            Self::Command { argv } => argv.first().map(String::as_str),
            Self::Keys(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GestureActionConfig {
    Log,
    Command { argv: Vec<String> },
}

impl SliderBindingConfig {
    pub(crate) fn uses_keys(&self) -> bool {
        matches!(self.negative, SliderActionConfig::Keys(_))
            || matches!(self.positive, SliderActionConfig::Keys(_))
    }

    pub fn action_for(&self, direction: SliderDirection) -> &SliderActionConfig {
        match direction {
            SliderDirection::Up | SliderDirection::Left => &self.negative,
            SliderDirection::Down | SliderDirection::Right => &self.positive,
        }
    }

    pub fn direction_is_valid(&self, direction: SliderDirection) -> bool {
        match self.axis {
            SliderAxis::Vertical => {
                matches!(direction, SliderDirection::Up | SliderDirection::Down)
            }
            SliderAxis::Horizontal => {
                matches!(direction, SliderDirection::Left | SliderDirection::Right)
            }
        }
    }
}

impl GestureBindingConfig {
    pub fn matches(&self, gesture: &Gesture) -> bool {
        self.zone == gesture.zone && self.direction == gesture.direction
    }
}

impl GestureActionConfig {
    pub fn command<I, S>(argv: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Ok(Self::Command {
            argv: command_argv(argv)?,
        })
    }
}

#[cfg(test)]
mod tests;
