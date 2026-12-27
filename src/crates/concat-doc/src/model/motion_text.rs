// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A motion-text template placed on a lane: the package it draws, and the
//! slot values the person set. The package itself is not in the document;
//! a missing package draws a placeholder and leaves the instance as it is.

use super::sequence::Color;

/// One placed motion-text template.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MotionText {
    /// The package id, `author.name`.
    pub template: String,
    /// The package version the instance was placed from.
    pub version: u32,
    /// Published slot values, in the package's order where it has one.
    pub slots: Vec<MotionSlot>,
}

/// One published control and the value set on this instance.
#[derive(Clone, PartialEq, Debug)]
pub struct MotionSlot {
    /// The slot's key in the package.
    pub key: String,
    /// What was set.
    pub value: MotionValue,
}

/// A slot's value.
#[derive(Clone, PartialEq, Debug)]
pub enum MotionValue {
    /// Words.
    Text(String),
    /// A colour.
    Color(Color),
    /// A size factor, 1 as the package designed it.
    Size(f64),
}

impl MotionText {
    /// The text of `key`, if that slot holds words.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.slots.iter().find_map(|slot| match &slot.value {
            MotionValue::Text(text) if slot.key == key => Some(text.as_str()),
            _ => None,
        })
    }

    /// The first text slot, for the clip's name.
    pub fn headline(&self) -> &str {
        self.slots
            .iter()
            .find_map(|slot| match &slot.value {
                MotionValue::Text(text) if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or(self.template.as_str())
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
