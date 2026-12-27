// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! An Apple Motion scene placed on a lane: the `.motn` it draws, and the
//! published values the person set. The scene file is not copied into the
//! document; a missing file draws nothing and leaves the instance as it is.

use super::motion_text::{MotionSlot, MotionValue};

/// One placed Motion scene.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MotionScene {
    /// The `.motn` file, as an absolute path.
    pub source: String,
    /// Published values, keyed as the scene names them.
    pub slots: Vec<MotionSlot>,
}

impl MotionScene {
    /// The first text slot, for the clip's name.
    pub fn headline(&self) -> &str {
        self.slots
            .iter()
            .find_map(|slot| match &slot.value {
                MotionValue::Text(text) if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or(self.source.as_str())
    }

    /// Sets `key` to `value`, replacing a slot of that key or adding one.
    pub fn set(&mut self, key: String, value: MotionValue) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.key == key) {
            slot.value = value;
        } else {
            self.slots.push(MotionSlot { key, value });
        }
    }
}
