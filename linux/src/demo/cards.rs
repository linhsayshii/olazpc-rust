//! Demo of `ui/cards`.

use olaz_core::Command;

use crate::model::Model;
use crate::ui::images::Frame;

/// A moving picture: `None` for a name that is a still one.
pub fn frames(_name: &str) -> Option<Vec<Frame>> {
    None
}

pub fn page(_name: &str) -> Option<String> {
    None
}

pub fn fill(_model: &mut Model) {}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(_model: &mut Model, command: Command) -> Option<Command> {
    Some(command)
}
