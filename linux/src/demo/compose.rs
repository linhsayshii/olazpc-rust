//! Demo of `ui/compose`.

use olaz_core::Command;

use crate::model::Model;

pub fn fill(_model: &mut Model) {}

/// Does what the core would do. Gives back a command that is not of this part.
pub fn act(_model: &mut Model, command: Command) -> Option<Command> {
    Some(command)
}
