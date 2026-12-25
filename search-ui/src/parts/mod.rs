//! The parts of the interface, each a function from what is known to a [`crate::view::View`].
pub mod controls;
pub mod library;
pub mod menus;
pub mod omnibox;
pub mod pages;
pub mod peek;
pub mod prompts;
pub mod settings;
pub mod sidebar;
pub mod spaces;
pub mod split;
pub mod tabbar;
pub mod welcome;

use crate::action::Action;
use crate::model::Model;
use crate::state::State;
use crate::theme::{Ground, Theme};

/// What every part is drawn from.
#[derive(Clone, Copy, Debug)]
pub struct Cx<'a> {
    pub model: &'a Model,
    pub state: &'a State,
    pub theme: Theme,
}

impl<'a> Cx<'a> {
    pub const fn new(model: &'a Model, state: &'a State, theme: Theme) -> Self {
        Self { model, state, theme }
    }

    pub fn offered(&self, act: &Action) -> bool {
        self.model.offers.is_none_or(|offers| (offers.0)(act))
    }

    pub const fn on(self, ground: Ground) -> Self {
        Self { theme: self.theme.on(ground), ..self }
    }
}
