//! The question when something is copied or moved to where its name is taken:
//! keep both, replace, or leave it. Replacing puts the old item in the Trash,
//! and only once the new one is there whole.

use super::*;
use alloc::string::String;
use alloc::vec::Vec;

const CARD: Rect = Rect::new(176, 112, 400, 208);
const BUTTON_TOP: i32 = 256;
const BUTTON_WIDE: i32 = 114;
const BUTTON_STEP: i32 = 124;
const BUTTON_HIGH: i32 = 42;

pub(super) const BOTH_KEPT: &str = "the old one can't go to the Trash, so both are there";

/// What becomes of an item whose name is taken.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Taken {
    KeepBoth,
    Replace,
    Leave,
}

pub(super) struct Clash {
    pub(super) sources: Arc<Vec<String>>,
    pub(super) into: String,
    pub(super) cut: bool,
    /// How many meet a taken name, and the first such name.
    taken: usize,
    name: String,
    /// How old the first one there is, next to the one coming.
    age: &'static str,
    /// The old one can go to a Trash.
    replace: bool,
}

pub(super) fn last_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// What has the name of `source` in the folder `into`, unless that is
/// `source` itself.
pub(super) fn in_the_way(source: &str, into: &str) -> Option<String> {
    let there = alloc::format!("{}/{}", into.trim_end_matches('/'), last_name(source));
    (there != source && vfs::metadata(&there).is_ok()).then_some(there)
}

/// Whether the item at `there` can be replaced by `source`: it can go to its
/// Trash at once, and isn't a folder `source` itself is in.
pub(super) fn replaceable(source: &str, there: &str) -> bool {
    trash::takes_at_once(there)
        && !source
            .strip_prefix(there)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The question for these items, if any of them meets a taken name.
fn find(sources: &Arc<Vec<String>>, into: &str, cut: bool) -> Option<Clash> {
    let mut clash: Option<Clash> = None;
    for source in sources.iter() {
        let (Ok(ours), Some(there)) = (vfs::metadata(source), in_the_way(source, into)) else {
            continue;
        };
        let replace = replaceable(source, &there);
        if let Some(clash) = &mut clash {
            clash.taken += 1;
            clash.replace &= replace;
            continue;
        }
        let theirs = vfs::metadata(&there).map_or(0, |found| found.modified);
        clash = Some(Clash {
            sources: sources.clone(),
            into: String::from(into),
            cut,
            taken: 1,
            name: String::from(last_name(source)),
            age: match (theirs, ours.modified) {
                (0, _) | (_, 0) => "",
                (theirs, ours) if theirs > ours => "The one there is newer.",
                (theirs, ours) if theirs < ours => "The one there is older.",
                _ => "Both were changed at the same time.",
            },
            replace,
        });
    }
    clash
}

/// The item that came into `folder` as `given` gets the name `name`; what had
/// it goes to the Trash. If that fails, both stay.
pub(super) fn take_place(folder: &str, given: &str, name: &str) -> Result<(), vfs::VfsError> {
    if given == name {
        return Ok(());
    }
    let folder = folder.trim_end_matches('/');
    let there = alloc::format!("{folder}/{name}");
    if !trash::takes_at_once(&there) {
        return Err(vfs::VfsError::Busy);
    }
    trash::move_to_trash(&there, name)?;
    let came = alloc::format!("{folder}/{given}");
    vfs::rename_noreplace(&came, &there)?;
    undo::moved(&came, &there);
    Ok(())
}

impl Clash {
    /// The answers there are, left to right.
    fn answers(&self) -> &'static [(Taken, &'static str)] {
        match (self.replace, self.sources.len() > 1) {
            (true, true) => &[
                (Taken::Leave, "Skip"),
                (Taken::Replace, "Replace"),
                (Taken::KeepBoth, "Keep both"),
            ],
            (true, false) => &[
                (Taken::Leave, "Cancel"),
                (Taken::Replace, "Replace"),
                (Taken::KeepBoth, "Keep both"),
            ],
            (false, true) => &[(Taken::Leave, "Skip"), (Taken::KeepBoth, "Keep both")],
            (false, false) => &[(Taken::Leave, "Cancel"), (Taken::KeepBoth, "Keep both")],
        }
    }

    fn button(&self, index: usize) -> Rect {
        let many = self.answers().len() as i32;
        let wide = many * BUTTON_STEP - (BUTTON_STEP - BUTTON_WIDE);
        Rect::new(
            CARD.x + (CARD.width - wide) / 2 + index as i32 * BUTTON_STEP,
            BUTTON_TOP,
            BUTTON_WIDE,
            BUTTON_HIGH,
        )
    }
}

pub(super) fn draw(
    painter: &mut Painter<'_>,
    layout: Layout,
    font: RasterFont,
    clash: &Clash,
    focus: u8,
) {
    let mut title: shell::Text<96> = shell::Text::new();
    let mut second = "";
    let mut fitted = [0u8; 96];
    let place = match last_name(&clash.into) {
        "" => "This PC",
        name => name,
    };
    if clash.taken == 1 {
        let name = fit_label(
            font,
            &clash.name,
            layout.scale.logical(19),
            layout.scale.logical(CARD.width - 150),
            &mut fitted,
        );
        let _ = write!(title, "\"{name}\" is there already");
        second = clash.age;
    } else {
        let _ = write!(title, "{} items are there already", clash.taken);
    }
    let mut room = [0u8; 96];
    let place = fit_label(
        font,
        place,
        layout.scale.logical(13),
        layout.scale.logical(CARD.width - 190),
        &mut room,
    );
    let mut first: shell::Text<160> = shell::Text::new();
    let _ = match clash.taken {
        1 => write!(first, "{place} has an item with this name."),
        _ => write!(first, "{place} has items with the same names."),
    };
    let third = match (clash.replace, clash.taken) {
        (false, _) => "",
        (true, 1) => "If you replace it, the old one goes to the Trash.",
        (true, _) => "If you replace them, the old ones go to the Trash.",
    };
    let plain = Rgba::new(14, 14, 14, 255);
    let buttons: Vec<(Rect, &str, Rgba)> = clash
        .answers()
        .iter()
        .enumerate()
        .map(|(index, (_, label))| (clash.button(index), *label, plain))
        .collect();
    let lines: Vec<&str> = [first.as_str(), second, third]
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect();
    let question = flow::Question {
        card: CARD,
        title: title.as_str(),
        lines: &lines,
        buttons: &buttons,
    };
    flow::draw_question(painter, layout, font, &question, usize::from(focus));
}

impl DesktopState {
    /// Copies or moves (`cut`) items into a folder, asking first when a name
    /// is taken there.
    pub(super) fn files_put(&mut self, sources: &Arc<Vec<String>>, into: &str, cut: bool) {
        match find(sources, into, cut) {
            Some(clash) => {
                self.clash_focus = clash.answers().len() as u8 - 1;
                self.clash = Some(Arc::new(clash));
            }
            None => self.files_put_now(sources, into, cut, Taken::KeepBoth),
        }
    }

    fn clash_answer(&mut self, index: usize) {
        let Some(clash) = self.clash.take() else {
            return;
        };
        match clash.answers().get(index) {
            Some((Taken::Leave, _)) if clash.sources.len() == 1 => {}
            Some((answer, _)) => {
                self.files_put_now(&clash.sources, &clash.into, clash.cut, *answer);
            }
            None => {}
        }
    }

    pub(super) fn clash_key(&mut self, key: DesktopKey) -> DesktopAction {
        let Some(many) = self.clash.as_ref().map(|clash| clash.answers().len() as u8) else {
            return DesktopAction::Idle;
        };
        match key {
            DesktopKey::Escape => self.clash = None,
            DesktopKey::Left => self.clash_focus = (self.clash_focus + many - 1) % many,
            DesktopKey::Right | DesktopKey::Tab => {
                self.clash_focus = (self.clash_focus + 1) % many;
            }
            DesktopKey::Activate => self.clash_answer(usize::from(self.clash_focus)),
            _ => return DesktopAction::Idle,
        }
        DesktopAction::Redraw
    }

    pub(super) fn clash_click(&mut self, point: Point) -> DesktopAction {
        let Some(clash) = self.clash.clone() else {
            return DesktopAction::Idle;
        };
        let hit = (0..clash.answers().len()).find(|index| clash.button(*index).contains(point));
        match hit {
            Some(index) => self.clash_answer(index),
            None if !CARD.contains(point) => self.clash = None,
            None => return DesktopAction::Idle,
        }
        DesktopAction::Redraw
    }
}

/// Each answer to a taken name does what it says, at once within a drive and
/// for copies in the background, and no answer loses a file.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test() -> bool {
    let base = alloc::format!("{}/FCLASH", home_directory());
    let path = |rest: &str| alloc::format!("{base}{rest}");
    let holds = |rest: &str, wanted: &[u8]| {
        let mut buffer = [0u8; 32];
        shell::read_file(&path(rest), &mut buffer)
            .is_ok_and(|length| buffer.get(..length) == Some(wanted))
    };
    let there = |rest: &str| vfs::metadata(&path(rest)).is_ok();
    let folder = trash::folder_of(&base);
    // The replaced item is in the Trash, and out of the test's way again.
    let trashed = |name: &str, wanted: &[u8]| {
        let at = alloc::format!("{folder}/{name}");
        let mut buffer = [0u8; 32];
        let whole = shell::read_file(&at, &mut buffer)
            .is_ok_and(|length| buffer.get(..length) == Some(wanted));
        let gone = whole && vfs::remove(&at, false).is_ok();
        trash::set_origin(&folder, name, None);
        gone
    };
    let clear = || {
        jobs::add(
            jobs::Kind::Delete,
            &base,
            "",
            "",
            true,
            jobs::After::Nothing,
        );
        jobs::play(true)
    };
    if there("") {
        clear();
    }
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    let mut put = |rest: &str, into: &str, cut: bool, answer: Option<Taken>| {
        let sources = Arc::new(alloc::vec![path(rest)]);
        state.files_put(&sources, &path(into), cut);
        let asked = state.clash.is_some();
        if let (Some(clash), Some(answer)) = (state.clash.clone(), answer) {
            let index = clash.answers().iter().position(|(is, _)| *is == answer);
            state.clash_answer(index.unwrap_or(usize::MAX));
        }
        asked == answer.is_some() && state.clash.is_none() && (!jobs::busy() || jobs::play(true))
    };
    let name = "clash-test.txt";
    let (a, b, two) = (
        alloc::format!("/a/{name}"),
        alloc::format!("/b/{name}"),
        "/b/clash-test (2).txt",
    );
    let fresh = |ours: &[u8]| {
        for part in ["", "/a", "/b"] {
            let _ = vfs::create_directory(&path(part), 0o777);
        }
        let _ = vfs::remove(&path(two), false);
        save_whole(&path(&a), ours).is_ok() && save_whole(&path(&b), b"old").is_ok()
    };
    let mut both = true;
    let mut replaced = true;
    for cut in [true, false] {
        both &= fresh(b"new")
            && put(&a, "/b", cut, Some(Taken::KeepBoth))
            && holds(&b, b"old")
            && holds(two, b"new")
            && there(&a) != cut;
        replaced &= fresh(b"newer")
            && put(&a, "/b", cut, Some(Taken::Replace))
            && holds(&b, b"newer")
            && !there(two)
            && there(&a) != cut
            && trashed(name, b"old");
    }
    let left = fresh(b"new")
        && put(&a, "/b", true, Some(Taken::Leave))
        && holds(&a, b"new")
        && holds(&b, b"old");
    // Nothing in the way, or the item's own folder: no question.
    let quiet = vfs::remove(&path(&b), false).is_ok()
        && put(&a, "/b", true, None)
        && holds(&b, b"new")
        && put(&b, "/b", false, None)
        && holds(two, b"new");
    let inside = !replaceable("/A/x/y/x", "/A/x") && replaceable(&path(&a), &path(&b));
    let cleared = clear();
    let verified = both && replaced && left && quiet && inside && cleared;
    crate::serial::format(format_args!(
        "AEROS_FILE_NAMES_TAKEN both={both} replaced={replaced} left={left} quiet={quiet} inside={inside} cleared={cleared} verified={verified}\n"
    ));
    verified
}
