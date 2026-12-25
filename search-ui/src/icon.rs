//! Simple line symbols under the names Search uses. SF Symbols belong to Apple and can't be
//! copied, so these are drawn afresh on a grid of 24.
//!
//! Each letter starts a shape: `L` a line through points, `P` a filled polygon, `C` a circle and
//! `D` a disc (x y r), `R` a rounded box and `F` a filled one (x y w h r), `A` an arc (x y r from
//! to, degrees clockwise from the right), and `X` a hole cut in what came before (x y r).
use alloc::vec::Vec;

use crate::canvas::Weight;
use crate::geom::{Corners, Rect};

/// Larger symbols are drawn this large.
pub const MOST_SIDE: i32 = 256;
/// Units to a step of the grid.
const UNIT: i32 = 64;

pub fn shape(name: &str) -> &'static str {
    known(name).unwrap_or("A12 12 8 0 40A12 12 8 90 130A12 12 8 180 220A12 12 8 270 310")
}

pub fn known(name: &str) -> Option<&'static str> {
    Some(match name {
        "xmark" => "L6 6 18 18L18 6 6 18",
        "plus" => "L12 4 12 20L4 12 20 12",
        "minus" => "L4 12 20 12",
        "checkmark" => "L4 13 10 19 20 5",
        "chevron.right" => "L9 5 16 12 9 19",
        "chevron.left" => "L15 5 8 12 15 19",
        "chevron.down" => "L5 9 12 16 19 9",
        "chevron.up" => "L5 15 12 8 19 15",
        "chevron.right.2" => "L6 5 13 12 6 19L12 5 19 12 12 19",
        "chevron.up.chevron.down" => "L7 9 12 4 17 9L7 15 12 20 17 15",
        "chevron.left.forwardslash.chevron.right" => "L7 7 2 12 7 17L17 7 22 12 17 17L14 4 10 20",
        "arrow.left" => "L20 12 4 12L10 6 4 12 10 18",
        "arrow.right" => "L4 12 20 12L14 6 20 12 14 18",
        "arrow.up" => "L12 20 12 4L6 10 12 4 18 10",
        "arrow.down" => "L12 4 12 20L6 14 12 20 18 14",
        "arrow.up.right" => "L6 18 18 6L9 6 18 6 18 15",
        "arrow.down.right" => "L6 6 18 18L9 18 18 18 18 9",
        "arrow.down.left" => "L18 6 6 18L6 9 6 18 15 18",
        "arrow.up.left" => "L18 18 6 6L6 15 6 6 15 6",
        "arrow.up.to.line" => "L4 4 20 4L12 21 12 9L7 13 12 8 17 13",
        "arrow.down.to.line" => "L4 20 20 20L12 3 12 15L7 11 12 16 17 11",
        "arrow.right.to.line" | "arrow.right.to.line.compact" => "L20 4 20 20L3 12 15 12L11 7 16 12 11 17",
        "arrow.left.and.right" => "L3 12 21 12L7 8 3 12 7 16L17 8 21 12 17 16",
        "arrow.left.arrow.right" => "L4 8 20 8L16 4 20 8 16 12L20 16 4 16L8 12 4 16 8 20",
        "arrow.up.and.down.and.arrow.left.and.right" => {
            "L3 12 21 12L12 3 12 21L6 9 3 12 6 15L18 9 21 12 18 15L9 6 12 3 15 6L9 18 12 21 15 18"
        }
        "arrow.up.left.and.arrow.down.right" => "L13 11 20 4L14 4 20 4 20 10L11 13 4 20L4 14 4 20 10 20",
        "arrow.down.right.and.arrow.up.left" => "L13 11 20 4L13 5 13 11 19 11L11 13 4 20L5 13 11 13 11 19",
        "arrow.down.left.and.arrow.up.right" => "L5 19 19 5L12 5 19 5 19 12L5 12 5 19 12 19",
        "arrow.clockwise" => "A12 13 8 -30 250L19 3 19 9 13 9",
        "arrow.uturn.backward" => "L9 4 4 9 9 14L4 9 14 9A14 14 5 -90 90L14 19 8 19",
        "arrow.triangle.2.circlepath" => "A12 12 8 190 330L19 3 19 8 14 8A12 12 8 10 150L5 21 5 16 10 16",
        "arrow.triangle.branch" => "C6 5 2C6 19 2C18 7 2L6 7 6 17L18 9 18 10 6 15",
        "arrow.turn.down.right" => "L5 4 5 14 20 14L15 9 20 14 15 19",
        "return" => "L20 5 20 13 4 13L9 8 4 13 9 18",
        "escape" => "A12 13 8 -50 220L12 13 4 5L4 11 4 5 10 5",
        "shift" => "L12 3 3 13 8 13 8 20 16 20 16 13 21 13 12 3",
        "space" => "L4 10 4 16 20 16 20 10",
        "command" => "R9 9 6 6 0C6 6 3C18 6 3C6 18 3C18 18 3",
        "delete.left" => "L9 5 3 12 9 19 21 19 21 5 9 5L12 9 17 15L17 9 12 15",
        "magnifyingglass" => "C10 10 6L15 15 21 21",
        "plus.magnifyingglass" => "C10 10 6L15 15 21 21L10 7 10 13L7 10 13 10",
        "text.magnifyingglass" | "rectangle.and.text.magnifyingglass" => {
            "L4 5 20 5L4 10 9 10L4 15 8 15C15 14 4L18 17 21 21"
        }
        "ellipsis" => "D5 12 2D12 12 2D19 12 2",
        "circle.dotted" | "circle.dashed" => {
            "A12 12 8 0 25A12 12 8 45 70A12 12 8 90 115A12 12 8 135 160A12 12 8 180 205A12 12 8 225 250A12 12 8 270 295A12 12 8 315 340"
        }
        "circle.lefthalf.filled" => "C12 12 8P12 4 9 5 6 7 4 10 4 14 6 17 9 19 12 20",
        "circle.righthalf.filled" => "C12 12 8P12 4 15 5 18 7 20 10 20 14 18 17 15 19 12 20",
        "circle.grid.2x1" => "C7 12 4C17 12 4",
        "circle.grid.3x3.circle" => "C12 12 9D8 8 1D12 8 1D16 8 1D8 12 1D12 12 1D16 12 1D8 16 1D12 16 1D16 16 1",
        "arrow.up.circle.fill" => "D12 12 10H12 17 12 7H8 11 12 7 16 11",
        "pause.circle" => "C12 12 9L10 9 10 15L14 9 14 15",
        "bell" => "L5 17 19 17 17 14 17 9A12 9 5 180 360L7 9 7 14 5 17L10 20 14 20",
        "doc" => "L14 3 5 3 5 21 19 21 19 8 14 3L14 3 14 8 19 8",
        "video" => "R2 6 13 12 3L15 11 21 7 21 17 15 13",
        "mic" => "R9 2 6 12 3A12 11 7 0 180L12 18 12 22",
        "location" => "L20 4 4 11 12 12 13 20 20 4",
        "exclamationmark.shield" => "L12 3 4 6 4 12 6 17 12 21 18 17 20 12 20 6 12 3L12 8 12 13D12 16 1",
        "laptopcomputer.and.iphone" => "L15 6 4 6 4 16 14 16L1 19 14 19R17 9 6 12 2",
        "rectangle.righthalf.inset.filled" => "R3 5 18 14 3F12 7 7 10 1",
        "record.circle" => "C12 12 9D12 12 5",
        "stop.circle" => "C12 12 9F9 9 6 6 1",
        "slash.circle" => "C12 12 9L6 6 18 18",
        "plus.circle" => "C12 12 9L12 8 12 16L8 12 16 12",
        "minus.circle" => "C12 12 9L8 12 16 12",
        "xmark.circle" => "C12 12 9L9 9 15 15L15 9 9 15",
        "xmark.circle.fill" => "D12 12 10H9 9 15 15H15 9 9 15",
        "checkmark.circle" => "C12 12 9L8 12 11 15 16 9",
        "checkmark.circle.fill" => "D12 12 10H8 12 11 15 16 9",
        "info.circle" => "C12 12 9D12 8 1L12 11 12 17",
        "info.circle.fill" => "D12 12 10X12 8 1H12 11 12 17",
        "exclamationmark.circle" => "C12 12 9L12 7 12 13D12 16 1",
        "arrow.down.circle" => "C12 12 9L12 7 12 17L8 13 12 17 16 13",
        "arrow.up.and.down.circle" => "C12 12 9L12 7 12 17L9 9 12 7 15 9L9 15 12 17 15 15",
        "arrow.uturn.backward.circle" => "C12 12 9L10 7 7 10 10 13L7 10 14 10 16 12 16 14 14 16 10 16",
        "play.circle" => "C12 12 9P10 8 16 12 10 16",
        "pin.circle" => "C12 12 9L10 7 14 7L9 13 15 13 14 10 14 7L10 7 10 10 9 13L12 13 12 17",
        "eye.slash.circle" => "C12 12 9L7 12 9 10 12 9 15 10 17 12 15 14 12 15 9 14 7 12L7 7 17 17",
        "exclamationmark.triangle" => "L12 4 3 20 21 20 12 4L12 10 12 14D12 17 1",
        "exclamationmark.bubble" => "R3 4 18 13 4L8 17 8 21 12 17L12 7 12 11D12 14 1",
        "text.bubble" => "R3 4 18 13 4L8 17 8 21 12 17L8 9 16 9L8 12 13 12",
        "message" => "R3 4 18 14 6L7 18 5 21 11 18",
        "xmark.square" => "R4 4 16 16 3L9 9 15 15L15 9 9 15",
        "plus.square" => "R4 4 16 16 3L12 8 12 16L8 12 16 12",
        "chevron.right.square" => "R4 4 16 16 3L10 8 14 12 10 16",
        "arrow.right.square" => "R4 4 16 16 3L8 12 16 12L13 9 16 12 13 15",
        "arrow.down.forward.square" => "R4 4 16 16 3L8 8 16 16L10 16 16 16 16 10",
        "arrow.up.forward.square" => "R4 4 16 16 3L8 16 16 8L10 8 16 8 16 14",
        "arrow.left.arrow.right.square" => "R4 4 16 16 3L7 10 17 10L14 8 17 10L17 14 7 14L10 16 7 14",
        "arrow.down.app" | "square.and.arrow.down" => "L8 9 4 9 4 21 20 21 20 9 16 9L12 2 12 15L8 11 12 15 16 11",
        "tray.and.arrow.down" => "L4 13 4 20 20 20 20 13L4 15 8 15 9 17 15 17 16 15 20 15L12 3 12 13L9 10 12 13 15 10",
        "square.and.arrow.down.on.square" => "R3 9 13 12 2L20 16 21 16 21 5 8 5 8 6L9 12 12 15 15 12L12 3 12 15",
        "square.and.arrow.up" => "L8 9 4 9 4 21 20 21 20 9 16 9L12 15 12 2L8 6 12 2 16 6",
        "square.and.arrow.up.on.square" => "R3 9 13 12 2L20 16 21 16 21 5 15 5L6 6 9 3 12 6L9 3 9 15",
        "square" => "R4 4 16 16 3",
        "checkmark.square.fill" => "F3 3 18 18 4H7 12 11 16 17 8",
        "app" => "R4 4 16 16 5",
        "app.badge" => "R4 5 15 15 5X19 5 5D19 5 3",
        "capsule" => "R2 7 20 10 5",
        "square.on.square" | "square.stack" | "doc.on.doc" => "R8 8 13 13 3L5 16 3 16 3 3 16 3 16 5",
        "plus.square.on.square" => "R8 8 13 13 3L5 16 3 16 3 3 16 3 16 5L14 11 14 18L11 14 18 14",
        "square.on.square.intersection.dashed" => "R3 3 12 12 2R9 9 12 12 2",
        "square.stack.3d.up" => "L12 3 3 8 12 13 21 8 12 3L3 12 12 17 21 12L3 16 12 21 21 16",
        "square.split.1x2" | "rectangle.split.1x2" => "R4 4 16 16 3L4 12 20 12",
        "square.grid.2x2" => "R4 4 7 7 1R13 4 7 7 1R4 13 7 7 1R13 13 7 7 1",
        "square.grid.3x2" => "R3 5 18 14 2L9 5 9 19L15 5 15 19L3 12 21 12",
        "square.grid.4x3.fill" => {
            "F3 5 4 4 1F8 5 4 4 1F13 5 4 4 1F18 5 4 4 1F3 10 4 4 1F8 10 4 4 1F13 10 4 4 1F18 10 4 4 1F3 15 4 4 1F8 15 4 4 1F13 15 4 4 1F18 15 4 4 1"
        }
        "square.grid.3x1.below.line.grid.1x2" => "L4 5 20 5L4 10 20 10R3 14 5 6 1R10 14 5 6 1R16 14 5 6 1",
        "rectangle.split.2x1" => "R3 5 18 14 3L12 5 12 19",
        "rectangle.split.2x1.fill" => "F3 5 8 14 2F13 5 8 14 2",
        "rectangle.split.3x1" => "R3 5 18 14 3L9 5 9 19L15 5 15 19",
        "rectangle.3.group" => "R3 5 8 14 2R14 5 7 6 2R14 13 7 6 2",
        "rectangle.on.rectangle" | "macwindow.on.rectangle" => "R7 8 14 11 2L4 14 3 14 3 4 17 4 17 5",
        "plus.rectangle.on.rectangle" => "R7 8 14 11 2L4 14 3 14 3 4 17 4 17 5L14 10 14 17L10 13 18 13",
        "rectangle.on.rectangle.slash" => "R7 8 14 11 2L4 14 3 14 3 4 17 4 17 5L3 21 21 3",
        "rectangle.stack" => "R3 10 18 10 2L5 7 19 7L7 4 17 4",
        "rectangle.portrait" => "R6 3 12 18 2",
        "rectangle.portrait.and.arrow.right" => "L14 8 14 4 4 4 4 20 14 20 14 16L9 12 21 12L18 9 21 12 18 15",
        "rectangle.compress.vertical" => "R4 9 16 6 2L12 1 12 6L9 4 12 6 15 4L12 23 12 18L9 20 12 18 15 20",
        "rectangle.center.inset.filled" | "rectangle.inset.filled" => "R3 5 18 14 3F7 9 10 6 1",
        "rectangle.topthird.inset.filled" => "R3 5 18 14 3F6 8 12 3 1",
        "rectangle.bottomthird.inset.filled" => "R3 5 18 14 3F6 13 12 3 1",
        "rectangle.leftthird.inset.filled" => "R3 5 18 14 3F6 8 4 8 1",
        "rectangle.lefthalf.inset.filled.arrow.left" => "R3 5 18 14 3F6 8 5 8 1L19 12 14 12L16 10 14 12 16 14",
        "rectangle.and.pencil.and.ellipsis" => "L12 18 3 18 3 6 21 6 21 9D7 12 1D11 12 1L15 18 21 12",
        "xmark.rectangle" => "R3 5 18 14 3L9 9 15 15L15 9 9 15",
        "play.rectangle" => "R3 5 18 14 3P10 9 15 12 10 15",
        "menubar.rectangle" => "R3 5 18 14 3L3 9 21 9D6 7 1",
        "distribute.horizontal.center" => "R4 8 5 8 1R15 8 5 8 1L6 3 6 8L6 16 6 21L17 3 17 8L17 16 17 21",
        "macwindow" => "R3 4 18 16 3L3 9 21 9D6 7 1D9 7 1",
        "macwindow.and.cursorarrow" => "R3 4 18 14 3L3 9 21 9P13 12 13 22 16 19 20 19",
        "sidebar.left" => "R3 5 18 14 3L9 5 9 19",
        "sidebar.right" => "R3 5 18 14 3L15 5 15 19",
        "sidebar.squares.left" => "R3 5 18 14 3L11 5 11 19F5 8 3 3 1F5 13 3 3 1",
        "pip" => "R3 5 18 14 3F12 12 7 5 1",
        "pip.exit" => "R3 5 18 14 3F12 12 7 5 1L6 8 10 11L6 11 6 8 9 8",
        "slider.horizontal.3" => "L3 6 21 6L3 12 21 12L3 18 21 18X8 6 3D8 6 2X16 12 3D16 12 2X9 18 3D9 18 2",
        "slider.horizontal.below.rectangle" => "R4 4 16 9 2L4 18 20 18D9 18 2",
        "list.bullet.rectangle" => "R3 4 18 16 3D7 9 1D7 15 1L10 9 17 9L10 15 17 15",
        "list.number" => "L10 6 20 6L10 12 20 12L10 18 20 18L4 4 5 4 5 8L4 11 6 11 4 14 6 14L4 17 6 17 6 20 4 20",
        "text.alignleft" => "L4 6 20 6L4 11 14 11L4 16 20 16L4 21 12 21",
        "number" => "L9 4 7 20L17 4 15 20L4 9 20 9L4 15 20 15",
        "bold" => "L7 4 7 20 14 20 17 18 17 14 14 12 7 12L14 12 16 10 16 6 14 4 7 4",
        "textformat.size" => "L2 18 6 8 10 18L3 15 9 15L12 18 17 5 22 18L14 14 20 14",
        "textformat.size.larger" => "L3 20 9 5 15 20L5 15 13 15L17 9 21 9L19 7 19 11",
        "textformat.abc.dottedunderline" => {
            "L3 14 6 6 9 14L4 12 8 12L12 6 12 14 16 14 16 10 12 10L21 7 18 8 18 13 21 14D5 19 1D10 19 1D15 19 1D20 19 1"
        }
        "character.cursor.ibeam" | "text.cursor" => "L9 4 15 4L9 20 15 20L12 4 12 20",
        "character.textbox" => "R3 5 18 14 3L8 16 12 8 16 16L10 13 14 13",
        "translate" => "L3 6 13 6L8 3 8 6L11 6 9 10 4 14L5 9 11 14L12 21 17 10 22 21L14 17 20 17",
        "link" => "L10 14 14 10L9 9 11 7A14 10 4 225 405L15 15 13 17A10 14 4 45 225",
        "link.badge.plus" => "L10 12 14 8L9 7 11 5A14 8 4 225 405L13 15 11 15A8 12 4 90 225L18 16 18 22L15 19 21 19",
        "globe" | "network" | "globe.desk" => "C12 12 9L3 12 21 12L12 3 8 8 8 16 12 21 16 16 16 8 12 3",
        "safari" => "C12 12 9P16 8 13 13 8 16 11 11",
        "wifi.exclamationmark" => "A12 18 14 230 310A12 18 9 230 310L12 13 12 17D12 20 1",
        "house" => "L3 12 12 4 21 12L5 10 5 20 19 20 19 10L10 20 10 14 14 14 14 20",
        "folder" => "L3 6 3 19 21 19 21 8 12 8 10 5 4 5 3 6",
        "folder.fill" => "P3 5 10 5 12 8 21 8 21 19 3 19",
        "folder.badge.plus" => "L12 19 3 19 3 5 10 5 12 8 21 8 21 12L18 14 18 22L14 18 22 18",
        "folder.badge.gearshape" => "L12 19 3 19 3 5 10 5 12 8 21 8 21 12C18 18 2L18 14 18 22L14 18 22 18",
        "folder.badge.questionmark" | "questionmark.folder" => {
            "L3 6 3 19 21 19 21 8 12 8 10 5 4 5 3 6L10 11 12 10 14 11 12 14D12 17 1"
        }
        "questionmark.square.dashed" => {
            "A12 12 9 20 70A12 12 9 110 160A12 12 9 200 250A12 12 9 290 340L9 9 12 7 15 9 12 13D12 17 1"
        }
        "doc.text" | "doc.plaintext" | "doc.richtext" => {
            "L14 3 5 3 5 21 19 21 19 8 14 3L14 3 14 8 19 8L8 13 16 13L8 17 13 17"
        }
        "doc.badge.ellipsis" => "L14 3 5 3 5 21 10 21L14 3 14 8 19 8 19 13L14 3 19 8D14 18 1D18 18 1D22 18 1",
        "doc.on.clipboard" => "R4 4 12 16 2F7 2 6 4 1R11 10 10 12 2",
        "scroll" => "L6 4 18 4 18 17L6 4 6 17 3 17 3 20 18 20 21 17 21 17L9 9 15 9L9 13 15 13",
        "book" => "L12 6 9 4 3 4 3 19 9 19 12 21 15 19 21 19 21 4 15 4 12 6L12 6 12 21",
        "bookmark" => "L6 3 18 3 18 21 12 16 6 21 6 3",
        "bookmark.fill" => "P6 3 18 3 18 21 12 16 6 21",
        "archivebox" => "R3 4 18 5 1L5 9 5 20 19 20 19 9L10 13 14 13",
        "internaldrive" | "externaldrive.badge.xmark" => "R3 7 18 10 3L3 13 21 13D17 15 1",
        "externaldrive.fill.badge.xmark" => "F3 7 18 10 3X17 14 1",
        "trash" => "L4 6 20 6L9 6 9 3 15 3 15 6L6 6 7 21 17 21 18 6L10 10 10 17L14 10 14 17",
        "trash.slash" => "L4 6 20 6L9 6 9 3 15 3 15 6L6 6 7 21 17 21 18 6L3 21 21 3",
        "envelope" => "R3 5 18 14 3L4 7 12 13 20 7",
        "envelope.open" => "L3 10 12 3 21 10 21 20 3 20 3 10L3 10 12 16 21 10",
        "envelope.badge" => "R3 7 16 13 3L4 9 11 14 18 9X20 6 4D20 6 3",
        "bell.badge" => "L5 17 19 17 17 14 17 9A12 9 5 180 360L7 9 7 14 5 17L10 20 14 20D18 5 3",
        "clock" => "C12 12 9L12 7 12 12 16 14",
        "clock.arrow.circlepath" => "A12 12 8 -150 150L4 4 4 9 9 9L12 8 12 12 15 14",
        "timer" => "A12 13 8 -70 220L12 13 7 7L12 2 12 5L9 2 15 2",
        "hourglass" => "L6 3 18 3L6 21 18 21L7 3 7 7 12 12 7 17 7 21L17 3 17 7 12 12 17 17 17 21",
        "speedometer" => "A12 14 9 160 380L12 14 16 9D12 14 1",
        "gearshape" => {
            "C12 12 3C12 12 7L12 2 12 5L12 19 12 22L2 12 5 12L19 12 22 12L5 5 7 7L17 17 19 19L19 5 17 7L7 17 5 19"
        }
        "hammer" => "L4 20 13 11L10 8 14 4 19 6 21 9 17 14 10 8",
        "hammer.fill" => "L4 20 12 12P9 8 14 3 20 6 21 10 17 15",
        "scissors" => "C6 18 3C18 18 3L8 16 17 3L16 16 7 3",
        "paintbrush" => "L20 4 11 13L8 13 5 16 5 19 3 20 8 20 11 17 11 14 8 13",
        "paintpalette" => "A12 12 9 60 360L21 12 20 15 15 15 14 17 16 20D8 9 1D13 7 1D17 10 1D7 14 1",
        "pencil" => "L4 20 5 15 16 4 20 8 9 19 4 20L14 6 18 10",
        "wand.and.stars" => "L4 20 15 9L18 3 18 8L15 5 21 5L7 4 7 8L5 6 9 6L19 13 19 17L17 15 21 15",
        "sparkle" => "P12 2 14 10 22 12 14 14 12 22 10 14 2 12 10 10",
        "sparkles" => "P10 5 12 11 18 13 12 15 10 21 8 15 2 13 8 11P18 2 19 5 22 6 19 7 18 10 17 7 14 6 17 5",
        "bolt" => "L13 2 5 13 11 13 10 22 19 10 13 10 13 2",
        "power" => "L12 3 12 11A12 13 8 -55 235",
        "lock" => "R5 10 14 11 2L8 10 8 7A12 7 4 180 360L16 7 16 10",
        "lock.open" => "R5 10 14 11 2L8 10 8 7A12 7 4 180 340",
        "lock.trianglebadge.exclamationmark" => "R4 10 12 11 2L7 10 7 7A10 7 3 180 360L13 7 13 10P19 12 14 22 24 22",
        "lock.rectangle.stack" => "R3 9 18 12 2L6 5 18 5L10 14 10 13A12 13 2 180 360L14 13 14 14F9 14 6 4 1",
        "key" | "key.viewfinder" | "key.icloud" => "C8 8 5L12 12 20 20 20 17L16 16 18 14",
        "key.fill" => "D8 8 6X7 7 2L12 12 20 20 20 17L16 16 18 14",
        "shield" => "L12 3 4 6 4 12 6 17 12 21 18 17 20 12 20 6 12 3",
        "shield.lefthalf.filled" => "L12 3 4 6 4 12 6 17 12 21 18 17 20 12 20 6 12 3P12 3 4 6 4 12 6 17 12 21",
        "checkmark.shield" => "L12 3 4 6 4 12 6 17 12 21 18 17 20 12 20 6 12 3L8 12 11 15 16 9",
        "touchid" => "A12 12 9 200 340A12 13 6 180 360L6 13 6 17L18 13 18 17A12 14 2 180 360L10 14 10 20L14 14 14 19",
        "hand.raised" | "hand.raised.fingers.spread" => {
            "L7 14 4 11L7 14 7 6L10 11 10 4L13 11 13 4L16 11 16 6L7 14 9 20 15 20 18 16 19 9L16 12 16 6"
        }
        "hand.raised.slash" => {
            "L7 14 4 11L7 14 7 6L10 11 10 4L13 11 13 4L16 11 16 6L7 14 9 20 15 20 18 16 19 9L3 21 21 3"
        }
        "hand.tap" | "hand.draw" => "A10 7 5 180 360L10 6 10 15L10 10 16 12 18 14 17 20 11 20 6 15 8 13 10 15",
        "hand.thumbsup" => "R3 11 4 9 1L7 12 11 4 14 5 13 10 20 10 18 20 7 20",
        "eye" => "L2 12 6 8 12 6 18 8 22 12 18 16 12 18 6 16 2 12C12 12 3",
        "eye.slash" => "L2 12 6 8 12 6 18 8 22 12 18 16 12 18 6 16 2 12C12 12 3L4 21 20 3",
        "person.crop.circle" => "C12 12 9C12 10 3A12 21 7 215 325",
        "person.crop.circle.badge.xmark" => "C11 12 8C11 10 3A11 20 6 215 325X19 18 5L17 16 21 20L21 16 17 20",
        "person.crop.rectangle" => "R3 5 18 14 3C9 11 2L6 16 12 16L15 10 18 10L15 14 18 14",
        "person.2" | "person.2.crop.square.stack" => "C9 8 3A9 19 6 190 350L3 19 15 19C17 9 2L18 14 21 17 21 19",
        "person.badge.key" => "C9 7 4A9 20 7 190 330L2 20 13 20C18 14 2L18 16 18 22L18 20 21 20",
        "creditcard" => "R3 5 18 14 3L3 10 21 10L6 15 10 15",
        "cart" => "L2 4 5 4 8 15 18 15 21 7 6 7C9 19 1C17 19 1",
        "storefront" => "L4 4 20 4 22 10 2 10 4 4L4 10 4 20 20 20 20 10L9 20 9 14 14 14 14 20",
        "briefcase" => "R3 7 18 13 2L9 7 9 4 15 4 15 7L3 13 21 13",
        "building.2" => "R3 8 9 13 1R12 3 9 18 1L6 12 9 12L6 16 9 16L15 7 18 7L15 11 18 11L15 15 18 15",
        "desktopcomputer" => "R3 4 18 12 2L12 16 12 20L8 20 16 20",
        "laptopcomputer" => "R5 5 14 10 2L2 19 22 19",
        "iphone" => "R7 2 10 20 3L11 5 13 5",
        "iphone.and.arrow.forward" => "R4 2 10 20 3L10 12 21 12L18 9 21 12 18 15",
        "keyboard" => "R2 6 20 12 3D6 10 1D10 10 1D14 10 1D18 10 1L8 14 16 14",
        "computermouse" => "R6 3 12 18 6L12 7 12 10",
        "cursorarrow.click" | "cursorarrow.rays" => "P10 10 14 22 16 17 21 15L10 3 10 6L3 10 6 10L5 5 7 7L15 5 13 7",
        "contextualmenu.and.cursorarrow" => "R9 4 12 14 2L12 8 18 8L12 12 18 12P3 8 5 18 8 14 12 14",
        "memorychip" => "R4 7 16 10 2L8 4 8 7L12 4 12 7L16 4 16 7L8 17 8 20L12 17 12 20L16 17 16 20",
        "terminal" => "R3 4 18 16 3L7 9 10 12 7 15L12 15 17 15",
        "brain.head.profile" => "A11 10 8 130 400L18 14 20 16 17 17 17 20 13 20 13 23L6 17 6 22C11 9 3",
        "lightbulb" => "A12 9 6 140 400L8 14 9 17 15 17 16 14L10 20 14 20",
        "gamecontroller" => "R2 7 20 11 5L7 10 7 15L5 12 9 12D16 11 1D18 14 1",
        "beach.umbrella" => "A12 12 9 180 360L3 12 21 12L12 12 12 21L9 21 15 21",
        "cup.and.saucer" => "L5 7 17 7 16 15 6 15 5 7L17 9 21 9 20 13 16 13L4 19 18 19",
        "music.note" => "L10 18 10 4 18 6 18 9 10 7D8 18 3",
        "pianokeys" => "R3 5 18 14 2L9 12 9 19L15 12 15 19F7 5 4 8 0F13 5 4 8 0",
        "film" => "R3 4 18 16 2L7 4 7 20L17 4 17 20L3 12 21 12",
        "camera" => "L3 7 8 7 9 5 15 5 16 7 21 7 21 19 3 19 3 7C12 13 4",
        "camera.viewfinder" => "L3 8 3 3 8 3L16 3 21 3 21 8L21 16 21 21 16 21L8 21 3 21 3 16C12 12 4",
        "photo" | "photo.artframe" => "R3 4 18 16 3L4 18 10 11 14 15 16 13 20 17D16 9 1",
        "graduationcap" => "L12 4 2 9 12 14 22 9 12 4L6 11 6 17 12 20 18 17 18 11L22 9 22 15",
        "airplane" => {
            "P12 2 14 4 14 9 22 14 22 16 14 14 14 19 17 21 17 22 12 21 7 22 7 21 10 19 10 14 2 16 2 14 10 9 10 4"
        }
        "dumbbell" => "L7 12 17 12R4 7 3 10 1R17 7 3 10 1L2 10 2 14L22 10 22 14",
        "leaf" => "L4 20 12 12L5 17 5 10 10 5 20 4 19 14 14 19 7 18 5 17",
        "heart" => "A8 9 4 135 340A16 9 4 200 405L5 12 12 20 19 12",
        "hare" => "L8 4 10 10 15 11 20 14 20 17 6 17 4 14 7 11 5 5L8 17 8 20L17 17 19 20",
        "icloud" => "A8 14 4 90 280A13 10 5 190 350A18 14 4 -80 90L8 18 18 18",
        "sun.max" => "C12 12 4L12 2 12 4L12 20 12 22L2 12 4 12L20 12 22 12L5 5 6 6L18 18 19 19L19 5 18 6L6 18 5 19",
        "sunrise" => "A12 17 5 180 360L2 17 22 17L12 3 12 9L9 6 12 3 15 6L4 9 6 11L20 9 18 11L6 21 18 21",
        "moon" => "A12 12 9 0 270L12 3 10 7 11 11 14 14 18 14 21 12",
        "moon.zzz" => "A11 13 8 10 260L10 5 9 9 11 13 15 15 19 14L14 3 18 3 14 8 18 8",
        "moon.stars" => "A11 13 8 10 260L10 5 9 9 11 13 15 15 19 14D16 5 1D20 8 1",
        "wind" => "L3 9 13 9A13 6 3 -120 90L3 13 18 13A18 16 3 -90 120L3 17 10 17",
        "drop" => "L12 3 7 10A12 14 6 -30 210L17 10 12 3",
        "drop.halffull" => "L12 3 7 10A12 14 6 -30 210L17 10 12 3P6 14 18 14 16 19 12 20 8 19",
        "flask" => "L9 3 15 3L10 3 10 9 4 20 20 20 14 9 14 3L7 15 17 15",
        "puzzlepiece.extension" => "L4 8 8 8L14 8 18 8 18 12L18 17 18 21 4 21 4 8A11 6 3 140 400A20 14 3 -130 130",
        "pin" => "L8 3 16 3L9 3 9 10 6 14 18 14 15 10 15 3L12 14 12 21",
        "pin.fill" => "P8 2 16 2 15 5 15 10 18 14 6 14 9 10 9 5L12 14 12 21",
        "pin.slash" => "L8 3 16 3L9 3 9 10 6 14 18 14 15 10 15 3L12 14 12 21L3 20 21 4",
        "play.fill" => "P6 3 20 12 6 21",
        "pause.fill" => "F5 4 5 16 1F14 4 5 16 1",
        "playpause" => "P3 5 12 12 3 19L15 6 15 18L20 6 20 18",
        "play.slash" => "L7 4 19 12 7 20 7 4L3 21 21 3",
        "forward.fill" => "P3 5 12 12 3 19P12 5 21 12 12 19",
        "backward.fill" => "P21 5 12 12 21 19P12 5 3 12 12 19",
        "forward.end" => "L5 5 16 12 5 19 5 5L19 5 19 19",
        "speaker.wave.2.fill" => "P3 9 7 9 12 4 12 20 7 15 3 15A12 12 4 -45 45A12 12 8 -45 45",
        "speaker.slash.fill" => "P3 9 7 9 12 4 12 20 7 15 3 15L15 9 21 15L21 9 15 15",
        "mic.fill" => "F9 2 6 12 3A12 11 7 0 180L12 18 12 22",
        "mic.slash.fill" => "F9 2 6 12 3A12 11 7 0 180L12 18 12 22L3 21 21 3",
        "video.fill" => "F2 6 13 12 3P16 11 22 7 22 17 16 13",
        "video.slash.fill" => "F2 6 13 12 3P16 11 22 7 22 17 16 13L3 21 21 3",
        "inset.filled.oval" | "oval" => "C12 12 9",
        "dot.radiowaves.up.forward" => "D7 17 2A7 17 6 270 360A7 17 11 270 360",
        "applelogo" => "D12 14 7X19 11 2P12 6 13 3 15 2 14 5",
        "arrow.up.arrow.down" => "L8 20 8 4L4 8 8 4 12 8L16 4 16 20L12 16 16 20 20 16",
        _ => return None,
    })
}

const SINES: [i32; 91] = [
    0, 18, 36, 54, 71, 89, 107, 125, 143, 160, 178, 195, 213, 230, 248, 265, 282, 299, 316, 333, 350, 367, 384, 400,
    416, 433, 449, 465, 481, 496, 512, 527, 543, 558, 573, 587, 602, 616, 630, 644, 658, 672, 685, 698, 711, 724, 737,
    749, 761, 773, 784, 796, 807, 818, 828, 839, 849, 859, 868, 878, 887, 896, 904, 912, 920, 928, 935, 943, 949, 956,
    962, 968, 974, 979, 984, 989, 994, 998, 1002, 1005, 1008, 1011, 1014, 1016, 1018, 1020, 1022, 1023, 1023, 1024,
    1024,
];

/// Sine and cosine of whole degrees, in 1024ths.
pub fn sin_cos(degrees: i32) -> (i32, i32) {
    let sine = |degrees: i32| {
        let turn = degrees.rem_euclid(360);
        let quarter = match turn {
            0..=90 => turn,
            91..=180 => 180 - turn,
            181..=270 => turn - 180,
            _ => 360 - turn,
        };
        let value = usize::try_from(quarter).ok().and_then(|at| SINES.get(at)).copied().unwrap_or(0);
        if turn > 180 { -value } else { value }
    };
    (sine(degrees), sine(degrees.saturating_add(90)))
}

fn root(of: i64) -> i32 {
    i32::try_from(of.max(0).isqrt()).unwrap_or(i32::MAX)
}

fn length(x: i32, y: i32) -> i32 {
    root(i64::from(x) * i64::from(x) + i64::from(y) * i64::from(y))
}

/// How far a point is from a line between two others.
fn from_segment(at: (i32, i32), a: (i32, i32), b: (i32, i32)) -> i32 {
    let (dx, dy) = (i64::from(b.0 - a.0), i64::from(b.1 - a.1));
    let (px, py) = (i64::from(at.0 - a.0), i64::from(at.1 - a.1));
    let whole = (dx * dx + dy * dy).max(1);
    let along = (px * dx + py * dy).clamp(0, whole);
    let (qx, qy) = (px * whole - dx * along, py * whole - dy * along);
    let (qx, qy) = (qx / whole, qy / whole);
    root(qx * qx + qy * qy)
}

/// Below zero inside a rounded box.
fn from_box(at: (i32, i32), x: i32, y: i32, wide: i32, high: i32, round: i32) -> i32 {
    let qx = (at.0 * 2 - (x * 2 + wide)).abs() / 2 - wide / 2 + round;
    let qy = (at.1 * 2 - (y * 2 + high)).abs() / 2 - high / 2 + round;
    length(qx.max(0), qy.max(0)) + qx.max(qy).min(0) - round
}

fn from_arc(at: (i32, i32), x: i32, y: i32, radius: i32, from: i32, to: i32) -> i32 {
    let (dx, dy) = (at.0 - x, at.1 - y);
    let (start, end) = (sin_cos(from), sin_cos(to));
    let side = |(sin, cos): (i32, i32)| i64::from(cos) * i64::from(dy) - i64::from(sin) * i64::from(dx);
    let inside = if to - from >= 360 {
        true
    } else if to - from <= 180 {
        side(start) >= 0 && side(end) <= 0
    } else {
        side(start) >= 0 || side(end) <= 0
    };
    if inside {
        return (length(dx, dy) - radius).abs();
    }
    let tip = |(sin, cos): (i32, i32)| length(dx - radius * cos / 1024, dy - radius * sin / 1024);
    tip(start).min(tip(end))
}

fn from_polygon(at: (i32, i32), points: &[(i32, i32)]) -> i32 {
    let mut nearest = i32::MAX;
    let mut inside = false;
    let ends = points.iter().skip(1).chain(points.first());
    for (&a, &b) in points.iter().zip(ends) {
        nearest = nearest.min(from_segment(at, a, b));
        if (a.1 > at.1) != (b.1 > at.1) {
            let cross = i64::from(at.0 - a.0) * i64::from(b.1 - a.1) - i64::from(at.1 - a.1) * i64::from(b.0 - a.0);
            if (cross < 0) == (b.1 > a.1) {
                inside = !inside;
            }
        }
    }
    if inside { -nearest } else { nearest }
}

fn parse(shape: &str) -> impl Iterator<Item = (u8, Vec<i32>)> {
    shape.split_inclusive(|c: char| c.is_ascii_uppercase()).scan(b' ', |letter, part| {
        let next = part.as_bytes().last().copied().filter(u8::is_ascii_uppercase);
        let numbers = part.trim_end_matches(|c: char| c.is_ascii_uppercase());
        let numbers = numbers.split(' ').filter_map(|n| n.parse::<i32>().ok()).collect();
        let kind = core::mem::replace(letter, next.unwrap_or(b' '));
        Some((kind, numbers))
    })
}

/// One byte of coverage a pixel, for a square of `side` pixels.
pub fn raster(shape: &str, side: i32, weight: Weight) -> Vec<u8> {
    let half = match weight {
        Weight::Regular => 54,
        Weight::Medium => 64,
        Weight::Semibold => 76,
        Weight::Bold => 90,
    };
    let side = side.clamp(0, MOST_SIDE);
    let whole = 24 * UNIT;
    let mut out = alloc::vec![0u8; (side * side) as usize];
    for (kind, numbers) in parse(shape) {
        let grid: Vec<i32> = numbers.iter().map(|n| n * UNIT).collect();
        let points: Vec<(i32, i32)> = grid.chunks_exact(2).filter_map(|p| Some((*p.first()?, *p.last()?))).collect();
        let cuts = matches!(kind, b'X' | b'H');
        let distance = |at: (i32, i32)| -> i32 {
            match (kind, grid.as_slice(), numbers.as_slice()) {
                (b'L' | b'H', ..) => {
                    let lines = points.iter().zip(points.iter().skip(1));
                    lines.map(|(&a, &b)| from_segment(at, a, b)).min().unwrap_or(i32::MAX / 2) - half
                }
                (b'P', ..) => from_polygon(at, &points),
                (b'C', &[x, y, r], _) => (length(at.0 - x, at.1 - y) - r).abs() - half,
                (b'D' | b'X', &[x, y, r], _) => length(at.0 - x, at.1 - y) - r,
                (b'R', &[x, y, w, h, r], _) => from_box(at, x, y, w, h, r).abs() - half,
                (b'F', &[x, y, w, h, r], _) => from_box(at, x, y, w, h, r),
                (b'A', &[x, y, r, ..], &[_, _, _, from, to]) => from_arc(at, x, y, r, from, to) - half,
                _ => i32::MAX / 2,
            }
        };
        for (at, pixel) in (0i32..).zip(out.iter_mut()) {
            let (x, y) = (at % side, at / side);
            let centre = ((x * 2 + 1) * whole / (side * 2), (y * 2 + 1) * whole / (side * 2));
            let away = i64::from(distance(centre)) * i64::from(side) * 255 / i64::from(whole);
            let cover = (128 - away).clamp(0, 255) as u8;
            *pixel = if cuts { (*pixel).min(255 - cover) } else { (*pixel).max(cover) };
        }
    }
    out
}

/// A ring of one and a half in fourteen, closed as far as `done` of 100.
pub fn ring(side: i32, done: Option<u8>, turn: i32) -> Vec<u8> {
    let from = if done.is_some() { -90 } else { turn.rem_euclid(360) - 90 };
    let to = from + done.map_or(270, |share| i32::from(share.min(100)) * 360 / 100);
    let shape = alloc::format!("A12 12 10 {from} {to}");
    if to <= from {
        alloc::vec![0; (side.clamp(0, MOST_SIDE) * side.clamp(0, MOST_SIDE)) as usize]
    } else {
        raster(&shape, side, Weight::Medium)
    }
}

/// How much of a pixel lies in a rounded rectangle.
pub fn rounded(rect: Rect, corners: Corners, x: i32, y: i32) -> u8 {
    let (left, top) = (x - rect.x, y - rect.y);
    let (right, bottom) = (rect.width - 1 - left, rect.height - 1 - top);
    if left < 0 || top < 0 || right < 0 || bottom < 0 {
        return 0;
    }
    let near_top = top <= bottom;
    let (across, radius) = match (left <= right, near_top) {
        (true, true) => (left, corners.top_left),
        (false, true) => (right, corners.top_right),
        (false, false) => (right, corners.bottom_right),
        (true, false) => (left, corners.bottom_left),
    };
    let down = if near_top { top } else { bottom };
    if across >= radius || down >= radius {
        return 255;
    }
    let (dx, dy) = ((radius - across) * 32 - 16, (radius - down) * 32 - 16);
    ((radius * 32 - length(dx, dy)) * 8 + 128).clamp(0, 255) as u8
}
