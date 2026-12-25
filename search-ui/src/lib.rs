#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod action;
pub mod canvas;
#[rustfmt::skip]
pub mod data;
pub mod geom;
pub mod icon;
pub mod layout;
pub mod model;
pub mod motion;
pub mod parts;
pub mod settings;
pub mod state;
pub mod theme;
pub mod ui;
pub mod view;
pub mod window;

#[cfg(test)]
extern crate self as search_ui;
#[cfg(test)]
mod tests;
