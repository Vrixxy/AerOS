use super::*;

pub(super) const DOUBLE_CLICK_NS: u64 = 450_000_000;

impl DesktopState {
    /// Keyboard control of the Files grid; `None` leaves the key to the
    /// generic desktop handling.
    pub(super) fn files_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        if self.files_path_editing {
            match key {
                DesktopKey::Character(ch) => {
                    if core::mem::take(&mut self.files_path_fresh) {
                        self.files_path_input.clear();
                    }
                    let mut bytes = [0u8; 4];
                    let _ = self
                        .files_path_input
                        .push_str_checked(ch.encode_utf8(&mut bytes));
                }
                DesktopKey::Backspace => {
                    self.files_path_fresh = false;
                    let _ = self.files_path_input.backspace();
                }
                DesktopKey::Escape => self.files_path_editing = false,
                DesktopKey::Activate => self.files_path_go(),
                _ => return None,
            }
            return Some(DesktopAction::Redraw);
        }
        if self.files_searching {
            match key {
                DesktopKey::Character(ch) => {
                    let mut bytes = [0u8; 4];
                    let _ = self
                        .files_query
                        .push_str_checked(ch.encode_utf8(&mut bytes));
                }
                DesktopKey::Backspace => {
                    let _ = self.files_query.backspace();
                }
                DesktopKey::Escape => {
                    self.files_searching = false;
                    self.files_query.clear();
                }
                DesktopKey::Activate => {
                    self.files_searching = false;
                    if !self.files_entries.is_empty() {
                        self.files_selected = 0;
                        self.files_show_selected();
                    }
                    return Some(DesktopAction::Redraw);
                }
                _ => return None,
            }
            self.files_reload();
            return Some(DesktopAction::Redraw);
        }
        let count = self.files_entries.len();
        match key {
            DesktopKey::Left
            | DesktopKey::Right
            | DesktopKey::Up
            | DesktopKey::Down
            | DesktopKey::Home
            | DesktopKey::End => {
                if count == 0 {
                    return Some(DesktopAction::Idle);
                }
                let columns = FILES_GRID_COLUMNS as usize;
                let at = self.files_selected;
                let next = match key {
                    DesktopKey::End => count - 1,
                    DesktopKey::Home => 0,
                    _ if at >= count => 0,
                    DesktopKey::Left => at.saturating_sub(1),
                    DesktopKey::Right => (at + 1).min(count - 1),
                    DesktopKey::Up if at >= columns => at - columns,
                    DesktopKey::Down if at + columns < count => at + columns,
                    _ => at,
                };
                if SHIFT_HELD.load(Ordering::Relaxed) && at < count {
                    self.files_pick_to(next);
                } else {
                    self.files_pick_none();
                    self.files_anchor = next;
                }
                self.files_selected = next;
                self.files_show_selected();
                self.focus_visible = false;
                self.files_status.clear();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Escape if self.files_drag.is_some() || self.files_picked_count() > 0 => {
                if self.files_drag.take().is_none() {
                    self.files_pick_none();
                }
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate if !self.focus_visible && self.files_selected < count => {
                Some(self.files_open_selected())
            }
            DesktopKey::Backspace => {
                self.files_up();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Delete if !self.files_picked().is_empty() => {
                self.files_delete_selected();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Rename => {
                self.files_begin_rename();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Character(ch) => {
                let found = self.type_ahead.take(
                    ch,
                    self.files_entries.iter().map(|row| row.name_str()),
                    (self.files_selected < count).then_some(self.files_selected),
                    crate::time::monotonic_nanoseconds(),
                );
                let Some(index) = found else {
                    return Some(DesktopAction::Idle);
                };
                self.files_pick_none();
                self.files_anchor = index;
                self.files_selected = index;
                self.files_show_selected();
                self.focus_visible = false;
                self.files_status.clear();
                Some(DesktopAction::Redraw)
            }
            _ => None,
        }
    }

    /// Goes to the folder typed into the path bar ("~" is the home folder).
    fn files_path_go(&mut self) {
        let typed = self.files_path_input;
        let mut target: shell::Text<256> = shell::Text::new();
        let mut rest = typed.as_str().trim();
        if let Some(after) = rest.strip_prefix('~') {
            let _ = target.push_str_checked(files_place_path(FilesPlace::Home));
            rest = after;
        } else if !rest.starts_with('/') {
            let _ = target.push_str_checked(self.files_path.as_str());
            let _ = target.push_str_checked("/");
        }
        let _ = target.push_str_checked(rest);
        while target.as_str().len() > 1 && target.as_str().ends_with('/') {
            let _ = target.backspace();
        }
        self.files_status.clear();
        match vfs::metadata(target.as_str()) {
            Ok(found) if found.mode & 0o170000 == 0o040000 => {
                self.files_path_editing = false;
                self.files_path = target;
                self.files_leave_items();
                self.files_query.clear();
                self.files_reload();
            }
            _ => {
                let _ = self
                    .files_status
                    .push_str_checked("No folder there. Check the path.");
            }
        }
    }

    /// Typing the password for a locked folder; Enter checks it (with the
    /// sign-in backoff), Escape goes back out.
    pub(super) fn files_unlock_key(&mut self, key: DesktopKey) -> DesktopAction {
        match key {
            DesktopKey::Escape => {
                crate::auth::wipe(&mut self.files_password);
                self.files_password_len = 0;
                self.files_status.clear();
                self.files_mode = FilesMode::Browsing;
                let path = self.files_path;
                let end =
                    crate::settings::locked_folder(path.as_str()).unwrap_or(path.as_str().len());
                let parent = path.as_str()[..end]
                    .rfind('/')
                    .map_or("/", |cut| &path.as_str()[..cut.max(1)]);
                self.files_path.clear();
                let _ = self.files_path.push_str_checked(parent);
                self.files_reload();
            }
            DesktopKey::Backspace => {
                self.files_password_len = self.files_password_len.saturating_sub(1);
                self.files_password[self.files_password_len] = 0;
            }
            DesktopKey::Character(ch) if ch.is_ascii() && !ch.is_ascii_control() => {
                if self.files_password_len < self.files_password.len() {
                    self.files_password[self.files_password_len] = ch as u8;
                    self.files_password_len += 1;
                }
            }
            DesktopKey::Activate => {
                let now = crate::time::monotonic_nanoseconds();
                let attempt_len = self.files_password_len;
                let correct = !self.lockout.is_locked(now)
                    && attempt_len > 0
                    && self.credential.is_some_and(|credential| {
                        credential.verify(&self.files_password[..attempt_len])
                    });
                crate::auth::wipe(&mut self.files_password);
                self.files_password_len = 0;
                self.files_status.clear();
                if correct {
                    self.lockout.record_success();
                    let path = self.files_path;
                    let end = crate::settings::locked_folder(path.as_str())
                        .unwrap_or(path.as_str().len());
                    self.files_unlocked.clear();
                    let _ = self.files_unlocked.push_str_checked(&path.as_str()[..end]);
                    self.files_reload();
                } else if self.lockout.is_locked(now) {
                    let mut line: shell::Text<80> = shell::Text::new();
                    let _ = write!(
                        line,
                        "Too many tries. Wait {}s",
                        self.lockout.seconds_left(now)
                    );
                    self.files_status = line;
                } else if attempt_len > 0 {
                    self.lockout.record_failure(now);
                    self.files_set_status("Wrong password. Try again");
                }
            }
            _ => return DesktopAction::Idle,
        }
        DesktopAction::Redraw
    }

    /// Locks the open folder behind the account password, or unlocks it.
    pub(super) fn files_toggle_folder_lock(&mut self) {
        let path = self.files_path;
        let trimmed = path.as_str().trim_end_matches('/');
        if trimmed.is_empty() || trimmed == files_place_path(FilesPlace::Home).trim_end_matches('/')
        {
            self.files_set_status("This folder can't be locked");
            return;
        }
        let locked_here = crate::settings::locked_folder(trimmed) == Some(trimmed.len());
        if !crate::settings::set_folder_locked(trimmed, !locked_here) {
            self.files_set_status("Could not save the lock");
            return;
        }
        if locked_here {
            self.files_set_status("Lock removed");
        } else {
            self.files_unlocked.clear();
            let _ = self.files_unlocked.push_str_checked(trimmed);
            self.files_set_status("Locked. It asks for your password next time");
        }
    }

    pub(super) fn files_toggle_show_hidden(&mut self) {
        let shown = !SHOW_HIDDEN.load(Ordering::Relaxed);
        SHOW_HIDDEN.store(shown, Ordering::Relaxed);
        self.files_reload();
        self.files_set_status(if shown {
            "Showing hidden items (Ctrl+H hides them)"
        } else {
            "Hidden items are hidden (Ctrl+H shows them)"
        });
    }

    /// Item `name` of the open folder.
    pub(super) fn files_index_of(&self, name: &str) -> Option<usize> {
        self.files_entries
            .iter()
            .position(|row| row.name_str() == name)
    }

    /// Selects item `name` and scrolls to it; false if it isn't there.
    pub(super) fn files_select(&mut self, name: &str) -> bool {
        let found = self.files_index_of(name);
        self.files_pick_none();
        self.files_selected = found.unwrap_or(usize::MAX);
        self.files_anchor = found.unwrap_or(0);
        self.files_show_selected();
        found.is_some()
    }

    /// Another folder is about to be shown.
    pub(super) fn files_leave_items(&mut self) {
        self.files_entries = Arc::default();
        self.files_selected = usize::MAX;
        self.files_anchor = 0;
        self.files_scroll = ListScroll(0);
    }

    /// How high the grid's items are together, and how much of them shows.
    pub(super) fn files_extent(&self) -> (i32, i32) {
        let grid = files_layout(window_base_rect(DesktopApp::Files)).grid;
        let rows = self
            .files_entries
            .len()
            .div_ceil(FILES_GRID_COLUMNS as usize);
        (rows as i32 * files_pitch(grid).1, grid.height)
    }

    fn files_show_selected(&mut self) {
        if self.files_selected >= self.files_entries.len() {
            return;
        }
        let grid = files_layout(window_base_rect(DesktopApp::Files)).grid;
        let height = files_pitch(grid).1;
        let top = (self.files_selected / FILES_GRID_COLUMNS as usize) as i32 * height;
        let (content, view) = self.files_extent();
        self.files_scroll.reveal(top, top + height, content, view);
    }

    /// The item under a point of the window, scrolled as it is.
    pub(super) fn files_item_at(&self, point: Point) -> Option<usize> {
        let grid = files_layout(window_base_rect(DesktopApp::Files)).grid;
        if !grid.contains(point) {
            return None;
        }
        let (width, height) = files_pitch(grid);
        let at = Point::new(point.x, point.y + self.files_scroll.0);
        let column = (at.x - grid.x) / width.max(1);
        let row = (at.y - grid.y) / height.max(1);
        let index = (row * FILES_GRID_COLUMNS + column) as usize;
        (column < FILES_GRID_COLUMNS
            && index < self.files_entries.len()
            && files_cell(grid, index).contains(at))
        .then_some(index)
    }

    /// The wheel over Files, Trash or the list of notes; false elsewhere.
    pub(super) fn list_wheel(&mut self, notches: i32) -> bool {
        match self.app {
            DesktopApp::Files if self.files_mode != FilesMode::Unlocking => {
                let (content, view) = self.files_extent();
                self.files_scroll.wheel(notches, content, view);
            }
            DesktopApp::Trash => self.trash_wheel(notches),
            DesktopApp::Web => self.web_wheel(notches),
            DesktopApp::Notes if self.notes_mode == NotesMode::List => {
                let (content, view) = self.notes_extent();
                self.notes_scroll.wheel(notches, content, view);
            }
            _ => return false,
        }
        true
    }

    /// How many items are picked together (0 when only one is selected).
    pub(super) fn files_picked_count(&self) -> usize {
        self.files_entries.iter().filter(|row| row.picked).count()
    }

    /// Items picked together and their bytes.
    pub(super) fn files_picked_size(&self) -> (usize, u64) {
        self.files_entries
            .iter()
            .filter(|row| row.picked)
            .fold((0, 0u64), |(items, bytes), row| {
                (items + 1, bytes.saturating_add(row.size))
            })
    }

    /// What an action is for: the picked items, else the selected one.
    pub(super) fn files_picked(&self) -> Vec<DirEntryRow> {
        let picked: Vec<_> = self
            .files_entries
            .iter()
            .filter(|row| row.picked)
            .copied()
            .collect();
        if picked.is_empty() {
            return self
                .files_entries
                .get(self.files_selected)
                .copied()
                .into_iter()
                .collect();
        }
        picked
    }

    pub(super) fn files_pick_none(&mut self) {
        if self.files_picked_count() == 0 {
            return;
        }
        for row in Arc::make_mut(&mut self.files_entries) {
            row.picked = false;
        }
    }

    pub(super) fn files_pick_all(&mut self) {
        for row in Arc::make_mut(&mut self.files_entries) {
            row.picked = true;
        }
        self.files_status.clear();
    }

    /// Picks everything from where the range began to `index`.
    fn files_pick_to(&mut self, index: usize) {
        let from = self.files_anchor.min(index);
        let to = self.files_anchor.max(index);
        for (at, row) in Arc::make_mut(&mut self.files_entries)
            .iter_mut()
            .enumerate()
        {
            row.picked = (from..=to).contains(&at);
        }
    }

    pub(super) fn files_delete_selected(&mut self) {
        let items: Vec<_> = self
            .files_picked()
            .iter()
            .map(|row| String::from(self.files_child_path(row.name_str()).as_str()))
            .collect();
        self.files_trash(&items);
    }

    pub(super) fn files_trash(&mut self, items: &[String]) {
        if items.is_empty() {
            self.files_set_status("no item selected");
            return;
        }
        let _recording = undo::record(undo::Act::Delete);
        let mut failed = None;
        for path in items {
            let name = path
                .rsplit_once('/')
                .map_or(path.as_str(), |(_, name)| name);
            if jobs::uses(path) {
                failed = Some(jobs::IN_USE);
            } else if let Err(failure) = move_to_trash(path, name) {
                failed = Some(shell::vfs_error(failure));
            }
        }
        match failed {
            Some(message) => self.files_set_status(message),
            None if items.len() == 1 => self.files_set_status("moved to trash"),
            None => {
                self.files_status.clear();
                let _ = write!(self.files_status, "moved {} items to trash", items.len());
            }
        }
        self.files_pick_none();
        self.files_selected = usize::MAX;
        self.files_reload();
    }

    /// Puts the picked items in a new folder here, its name open for typing.
    pub(super) fn files_gather(&mut self) {
        let items = self.files_picked();
        let _recording = undo::record(undo::Act::Create);
        let mut name = FileName::new();
        for number in 1..100u32 {
            if !numbered_name("New folder", number, &mut name) {
                return;
            }
            match vfs::create_directory(self.files_child_path(name.as_str()).as_str(), 0o777) {
                Ok(()) => break,
                Err(vfs::VfsError::Exists) if number < 99 => {}
                Err(failure) => {
                    self.files_set_status(shell::vfs_error(failure));
                    return;
                }
            }
        }
        let folder = self.files_child_path(name.as_str());
        undo::made(folder.as_str());
        let mut failed = None;
        for row in &items {
            let from = self.files_child_path(row.name_str());
            if jobs::uses(from.as_str()) {
                failed = Some(jobs::IN_USE);
            } else if let Err(failure) = move_unique(from.as_str(), folder.as_str(), row.name_str())
            {
                failed = Some(shell::vfs_error(failure));
            }
        }
        self.files_status.clear();
        self.files_reload();
        if self.files_select(name.as_str()) {
            self.files_begin_rename();
        }
        if let Some(message) = failed {
            self.files_set_status(message);
        }
    }

    pub(super) fn files_next_sort(&mut self) {
        self.files_sort = self.files_sort.next();
        self.files_scroll = ListScroll(0);
        self.files_reload();
    }

    /// Name and size (or "folder") of the selected item, in the status line.
    pub(super) fn files_properties(&mut self) {
        if self.files_picked_count() > 1 {
            self.files_status.clear();
            return;
        }
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return;
        };
        let path = self.files_child_path(row.name_str());
        let mut line: shell::Text<80> = shell::Text::new();
        let name = row.name_str();
        let mut end = name.len().min(40);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let _ = line.push_str_checked(&name[..end]);
        let mut detail = ClockBuffer56::new();
        match vfs::metadata(path.as_str()) {
            Ok(_) if row.is_dir => {
                let _ = detail.write_str(": folder");
            }
            Ok(found) if found.size < 1024 => {
                let _ = write!(detail, ": {} bytes", found.size);
            }
            Ok(found) if found.size < 1024 * 1024 => {
                let _ = write!(detail, ": {} KB", found.size.div_ceil(1024));
            }
            Ok(found) => {
                let tenths = found.size * 10 / (1024 * 1024);
                let _ = write!(detail, ": {}.{} MB", tenths / 10, tenths % 10);
            }
            Err(_) => {
                let _ = detail.write_str(": can't be read");
            }
        }
        let _ = line.push_str_checked(detail.as_str());
        self.files_status = line;
    }

    /// Shield scans the selected item; anything harmful goes to quarantine.
    pub(super) fn files_scan_selected(&mut self) {
        let items = self.files_picked();
        if items.is_empty() {
            return;
        }
        let mut report = crate::antivirus::Report::new();
        for row in &items {
            let path = self.files_child_path(row.name_str());
            crate::antivirus::scan_path(path.as_str(), true, &mut report);
        }
        let mut line: shell::Text<80> = shell::Text::new();
        if report.threats == 0 {
            let plural = if report.files == 1 { "" } else { "s" };
            let _ = write!(
                line,
                "Shield: no threats ({} file{plural} checked)",
                report.files
            );
        } else {
            let _ = write!(
                line,
                "Shield moved {} threat(s) to quarantine",
                report.threats
            );
        }
        self.files_status = line;
        self.files_reload();
    }

    pub(super) fn files_copy_path(&mut self) {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return;
        };
        let path = self.files_child_path(row.name_str());
        crate::clipboard::get().push(path.as_str().as_bytes());
        self.files_set_status("Path copied");
    }

    /// Hides the selected item (a dot in front of its name) or unhides it.
    pub(super) fn files_toggle_hidden_selected(&mut self) {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return;
        };
        let name = row.name_str();
        let mut renamed = FileName::new();
        let hiding = !name.starts_with('.');
        if hiding {
            let _ = renamed.push_str_checked(".");
            let _ = renamed.push_str_checked(name);
        } else {
            let _ = renamed.push_str_checked(&name[1..]);
        }
        if renamed.as_str().is_empty() {
            return;
        }
        let from = self.files_child_path(name);
        let to = self.files_child_path(renamed.as_str());
        self.files_status.clear();
        if jobs::uses(from.as_str()) {
            self.files_set_status(jobs::IN_USE);
            return;
        }
        match vfs::rename(from.as_str(), to.as_str()) {
            Ok(()) => {
                let _ = self.files_status.push_str_checked(if hiding {
                    "Hidden. Ctrl+H shows hidden items."
                } else {
                    "No longer hidden."
                });
                self.files_reload();
            }
            Err(_) => {
                let _ = self
                    .files_status
                    .push_str_checked("Could not change that item.");
            }
        }
    }

    pub(super) fn files_open_selected(&mut self) -> DesktopAction {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return DesktopAction::Idle;
        };
        if row.is_dir {
            self.files_navigate(row.name_str());
        } else if self.bg_pick_file && wallpaper::is_picture(row.name_str()) {
            let path = self.files_child_path(row.name_str());
            self.background_from_file(path.as_str());
        } else if wallpaper::is_picture(row.name_str()) {
            let path = self.files_child_path(row.name_str());
            if let Err(message) = self.photos_open(path.as_str()) {
                self.files_set_status(message);
            }
        } else if let Some(said) = self.open_by_kind(self.files_child_path(row.name_str()).as_str())
        {
            self.files_set_status(said.as_str());
        } else if !self.files_offer_app(row.name_str())
            && !self.files_offer_usb_write(row.name_str())
        {
            self.files_open_text(row.name_str());
        }
        DesktopAction::Redraw
    }

    /// Opens an app's installer file: Linux looks at it and offers to install
    /// it, the same as after a download.
    fn files_offer_app(&mut self, name: &str) -> bool {
        const KINDS: [&str; 5] = [".deb", ".appimage", ".rpm", ".exe", ".msi"];
        let is_one = |kind: &str| {
            name.len()
                .checked_sub(kind.len())
                .and_then(|start| name.get(start..))
                .is_some_and(|end| end.eq_ignore_ascii_case(kind))
        };
        if !KINDS.iter().any(|kind| is_one(kind)) {
            return false;
        }
        let path = self.files_child_path(name);
        let status = match path.as_str().strip_prefix("/home/") {
            None => "Copy it to Downloads first, then open it there.",
            Some(_) if !crate::svm::linux_agent_ready() => {
                "Linux is still starting. Try again in a moment."
            }
            // The agent's mailbox holds 127 bytes.
            Some(inside) if inside.len() > 127 => {
                "Its name is too long. Move it to Downloads first."
            }
            Some(inside) => {
                crate::store::get().refused = 0;
                crate::svm::linux_command(6, [0; 4], inside.as_bytes());
                "Having a look at the app..."
            }
        };
        self.files_set_status(status);
        true
    }

    /// A click selects; a second click on the same item soon after opens it.
    /// With Ctrl it adds the item to those picked or takes it out, with Shift
    /// it picks everything up to it.
    pub(super) fn files_click_item(&mut self, index: usize) -> DesktopAction {
        let now = crate::time::monotonic_nanoseconds();
        let ctrl = CTRL_HELD.load(Ordering::Relaxed);
        let shift = SHIFT_HELD.load(Ordering::Relaxed);
        if ctrl || shift {
            self.files_click_at_ns = 0;
            self.files_status.clear();
            if shift {
                self.files_pick_to(index);
            } else {
                if self.files_picked_count() == 0
                    && let Some(row) =
                        Arc::make_mut(&mut self.files_entries).get_mut(self.files_selected)
                {
                    row.picked = true;
                }
                if let Some(row) = Arc::make_mut(&mut self.files_entries).get_mut(index) {
                    row.picked = !row.picked;
                }
                self.files_anchor = index;
            }
            self.files_selected = if self.files_picked_count() == 0 {
                usize::MAX
            } else {
                index
            };
            return DesktopAction::Redraw;
        }
        self.files_pick_none();
        self.files_anchor = index;
        let again = self.files_selected == index
            && now.saturating_sub(self.files_click_at_ns) < DOUBLE_CLICK_NS;
        self.files_click_at_ns = now;
        self.files_selected = index;
        self.files_status.clear();
        if again {
            return self.files_open_selected();
        }
        DesktopAction::Redraw
    }

    fn files_open_text(&mut self, name: &str) {
        self.notes_autosave();
        let path = self.files_child_path(name);
        let mut buffer = [0u8; NOTE_MAX_BYTES];
        match shell::read_file(path.as_str(), &mut buffer) {
            Ok(length) => {
                let bytes = &buffer[..length];
                let text = match core::str::from_utf8(bytes) {
                    Ok(text) if !bytes.contains(&0) => text,
                    _ => {
                        self.files_set_status("not a text file");
                        return;
                    }
                };
                self.notes_content.clear();
                let _ = self.notes_content.push_str_checked(text);
                self.notes_current_name.clear();
                let _ = self.notes_current_name.push_str_checked(name);
                self.notes_target = path;
                self.notes_mode = NotesMode::Editing;
                self.notes_set_status("");
                self.notes_clean = self.notes_fingerprint();
                self.set_app(DesktopApp::Notes);
            }
            Err(crate::vfs::VfsError::FileTooLarge) => self.files_set_status(super::NOTE_TOO_BIG),
            Err(failure) => self.files_set_status(shell::vfs_error(failure)),
        }
    }

    /// Ctrl+C / Ctrl+X: remembers the picked items; cut ones move when
    /// pasted, copied ones are duplicated.
    pub(super) fn files_copy_selected(&mut self, cut: bool) {
        let items = self.files_picked();
        if items.is_empty() {
            self.files_set_status("no item selected");
            return;
        }
        self.files_clip = Arc::new(
            items
                .iter()
                .map(|row| String::from(self.files_child_path(row.name_str()).as_str()))
                .collect(),
        );
        self.files_clip_cut = cut;
        self.files_status.clear();
        let _ = match (items.len(), cut) {
            (1, true) => write!(
                self.files_status,
                "cut - open a folder and paste to move it"
            ),
            (1, false) => write!(self.files_status, "copied - open a folder and paste"),
            (some, true) => write!(self.files_status, "cut {some} items - paste to move them"),
            (some, false) => write!(self.files_status, "copied {some} items - paste them"),
        };
    }

    /// Ctrl+V: puts the remembered items in the folder being shown.
    pub(super) fn files_paste(&mut self) {
        if self.files_clip.is_empty() {
            self.files_set_status("nothing to paste");
            return;
        }
        let into = self.files_path;
        let cut = self.files_clip_cut;
        let sources = self.files_clip.clone();
        self.files_put(&sources, into.as_str(), cut);
    }

    /// Copies or moves (`cut`) items into a folder: another drive's in the
    /// background. `taken` says what becomes of those whose name is taken.
    pub(super) fn files_put_now(
        &mut self,
        sources: &[String],
        into: &str,
        cut: bool,
        taken: clash::Taken,
    ) {
        if cut && self.files_clip_cut && self.files_clip.as_slice() == sources {
            self.files_clip = Arc::default();
        }
        let _recording = undo::record(if cut {
            undo::Act::Move
        } else {
            undo::Act::Copy
        });
        let mut last = None;
        let mut moved = 0;
        let mut left = 0;
        let mut message = "";
        let mut replaced: Vec<&str> = Vec::new();
        for source in sources {
            let (parent, name) = source.rsplit_once('/').unwrap_or(("", source));
            let Ok(found) = vfs::metadata(source) else {
                message = "it is no longer there";
                continue;
            };
            let is_folder = found.mode & 0o170000 == 0o040000;
            let inside = into == source.as_str()
                || into
                    .strip_prefix(source.as_str())
                    .is_some_and(|rest| rest.starts_with('/'));
            if is_folder && inside {
                message = "a folder can't go into itself";
                continue;
            }
            if cut && parent.trim_end_matches('/') == into.trim_end_matches('/') {
                message = "already here";
                continue;
            }
            let there = clash::in_the_way(source, into);
            if there.is_some() && taken == clash::Taken::Leave {
                left += 1;
                continue;
            }
            // Of two coming with one name, the second doesn't replace the first.
            let replace = taken == clash::Taken::Replace
                && there.is_some_and(|there| clash::replaceable(source, &there))
                && !replaced.iter().any(|one| one.eq_ignore_ascii_case(name));
            let after = if replace {
                replaced.push(name);
                jobs::After::Replace
            } else {
                jobs::After::Nothing
            };
            if !cut {
                jobs::add(jobs::Kind::Copy, source, into, name, is_folder, after);
            } else if !vfs::same_volume(source, into) {
                jobs::add(jobs::Kind::Move, source, into, name, is_folder, after);
            } else if jobs::uses(source) {
                message = jobs::IN_USE;
            } else {
                match move_unique(source, into, name) {
                    Ok(mut given) => {
                        if replace && clash::take_place(into, given.as_str(), name).is_err() {
                            message = clash::BOTH_KEPT;
                        } else if replace {
                            given.clear();
                            let _ = given.push_str_checked(name);
                        }
                        last = Some(given);
                        moved += 1;
                    }
                    Err(failure) => message = shell::vfs_error(failure),
                }
            }
        }
        if message.is_empty() && moved == 0 && left > 0 && !jobs::busy() {
            message = "left as it was";
        }
        self.files_set_status(message);
        if !message.is_empty() && self.app != DesktopApp::Files {
            crate::notify::push(1, "Files", message);
        }
        if message.is_empty() && moved > 0 {
            let folder = match clash::last_name(into) {
                "" => "This PC",
                name => name,
            };
            let _ = match moved {
                1 => write!(self.files_status, "moved to {folder}"),
                _ => write!(self.files_status, "moved {moved} items to {folder}"),
            };
        }
        self.files_reload();
        if let Some(name) = last {
            self.files_select(name.as_str());
        }
        icons::get().look_again();
    }

    pub(super) fn files_begin_rename(&mut self) {
        self.files_pick_none();
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            self.files_set_status("no item selected");
            return;
        };
        self.name_input.clear();
        if !self.name_input.push_str_checked(row.name_str()) {
            self.name_input.clear();
            self.files_set_status("name too long to rename");
            return;
        }
        self.name_select = true;
        self.name_tail = 0;
        self.files_mode = FilesMode::Renaming;
    }

    pub(super) fn files_rename_selected(&mut self, new_name: &str) {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            self.files_set_status("no item selected");
            return;
        };
        if new_name.is_empty() {
            self.files_set_status("name cannot be empty");
            return;
        }
        // A name, not a path: anything else would move the item elsewhere.
        if new_name == "." || new_name == ".." || new_name.contains(['/', '\\', '\0']) {
            self.files_set_status("a name can't contain / or \\, or be . or ..");
            return;
        }
        if new_name == row.name_str() {
            return;
        }
        let from = self.files_child_path(row.name_str());
        let to = self.files_child_path(new_name);
        if jobs::uses(from.as_str()) {
            self.files_set_status(jobs::IN_USE);
            return;
        }
        match vfs::rename_noreplace(from.as_str(), to.as_str()) {
            Ok(()) => {
                let _recording = undo::record(undo::Act::Rename);
                undo::moved(from.as_str(), to.as_str());
                icons::renamed(from.as_str(), to.as_str());
                self.files_set_status("renamed");
            }
            Err(failure) => self.files_set_status(shell::vfs_error(failure)),
        }
        self.files_reload();
        let _ = self.files_select(new_name);
    }

    /// How high the list of notes is, and how much of it shows.
    pub(super) fn notes_extent(&self) -> (i32, i32) {
        let list = notes_list(window_base_rect(DesktopApp::Notes));
        let row = list.height / NOTES_ROWS;
        (self.notes_entries.len() as i32 * row, list.height)
    }

    /// The note under a point of the window, and whether the point is on its
    /// delete button.
    pub(super) fn notes_item_at(&self, point: Point) -> Option<(usize, bool)> {
        let list = notes_list(window_base_rect(DesktopApp::Notes));
        if !list.contains(point) {
            return None;
        }
        let row = list.height / NOTES_ROWS;
        let at = Point::new(point.x, point.y + self.notes_scroll.0);
        let index = ((at.y - list.y) / row.max(1)) as usize;
        let bounds = Rect::new(list.x, list.y + index as i32 * row, list.width, row - 6);
        let close = Rect::new(bounds.right() - 30, bounds.y + 10, 20, 20);
        (index < self.notes_entries.len() && bounds.contains(at))
            .then(|| (index, close.contains(at)))
    }

    /// Keyboard control of the Notes list; `None` leaves the key alone.
    pub(super) fn notes_list_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        let count = self.notes_entries.len();
        match key {
            DesktopKey::Up | DesktopKey::Down => {
                if count == 0 {
                    return Some(DesktopAction::Idle);
                }
                let at = self.notes_selected;
                self.notes_selected = if at >= count {
                    0
                } else if key == DesktopKey::Down {
                    (at + 1).min(count - 1)
                } else {
                    at.saturating_sub(1)
                };
                let (content, view) = self.notes_extent();
                let row = content / count as i32;
                let top = self.notes_selected as i32 * row;
                self.notes_scroll.reveal(top, top + row, content, view);
                self.focus_visible = false;
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate if !self.focus_visible => {
                if let Some(row) = self.notes_entries.get(self.notes_selected).copied()
                    && self.notes_selected < count
                {
                    self.notes_open(row.name_str());
                } else {
                    self.notes_mode = NotesMode::Naming;
                    self.name_input.clear();
                }
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Delete if self.notes_selected < count => {
                let row = self.notes_entries[self.notes_selected];
                self.notes_delete(row.name_str());
                Some(DesktopAction::Redraw)
            }
            _ => None,
        }
    }
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
/// Duplicates a file in chunks; a failed copy leaves no partial target.
/// "New folder" and "New file" make the item at once with its name open for
/// editing in place: a folder takes the typed name as typed (no capitals
/// forced outside `/data` itself), a file's typed name replaces the part
/// before ".txt" and keeps the extension, and Escape keeps the default name.
pub(super) fn files_create_self_test() -> bool {
    const BASE: &str = "/tmp/FNEW";
    for name in ["Projects", "notes.txt", "New file.txt", "New folder"] {
        let path = alloc::format!("{BASE}/{name}");
        let _ = vfs::remove(
            &path,
            vfs::metadata(&path).is_ok_and(|meta| meta.mode & 0o040000 != 0),
        );
    }
    let _ = vfs::create_directory(BASE, 0o777);
    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.open_files();
    state.files_navigate(BASE);
    state.files_create_new(true);
    let folder_open = state.files_mode == FilesMode::Renaming
        && state.name_input.as_str() == "New folder"
        && state.name_select;
    for _ in 0.."New folder".len() {
        state.handle(DesktopKey::Backspace);
    }
    for ch in "Projects".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    let folder = folder_open
        && vfs::metadata(&alloc::format!("{BASE}/Projects")).is_ok()
        && vfs::metadata(&alloc::format!("{BASE}/New folder")).is_err();
    state.files_create_new(false);
    let file_open = state.files_mode == FilesMode::Renaming
        && state.name_input.as_str() == "New file.txt"
        && state.name_select;
    for ch in "notes".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    let typed = state.name_input.as_str() == "notes.txt";
    state.handle(DesktopKey::Activate);
    let file = file_open && typed && vfs::metadata(&alloc::format!("{BASE}/notes.txt")).is_ok();
    state.files_create_new(false);
    state.handle(DesktopKey::Escape);
    let kept = state.files_mode == FilesMode::Browsing
        && vfs::metadata(&alloc::format!("{BASE}/New file.txt")).is_ok();
    for name in ["notes.txt", "New file.txt"] {
        let _ = vfs::remove(&alloc::format!("{BASE}/{name}"), false);
    }
    let _ = vfs::remove(&alloc::format!("{BASE}/Projects"), true);
    let _ = vfs::remove(BASE, true);
    crate::serial::format(format_args!(
        "AEROS_FILES_NEW folder_case_kept={folder} file_stem_replaced={file} escape_keeps={kept} verified={}
",
        folder && file && kept
    ));
    folder && file && kept
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn files_self_test() -> bool {
    const BASE: &str = "/tmp/FTB";
    const SOURCE: &str = "/tmp/FTB/FTEST1.TXT";
    const RENAMED: &str = "/tmp/FTB/FTEST2.TXT";
    let _ = vfs::create_directory(BASE, 0o777);
    let _ = vfs::remove(SOURCE, false);
    let _ = vfs::remove(RENAMED, false);
    let Ok(descriptor) = vfs::open_file(SOURCE, true, false, true, 0o644, true) else {
        return false;
    };
    let wrote = vfs::write(descriptor, b"hello files", false).is_ok();
    let _ = vfs::close(descriptor);

    let mut state = DesktopState::new();
    state.screen = Screen::Desktop;
    state.open_files();
    state.files_navigate(BASE);
    let listed = state.files_index_of("FTEST1.TXT");
    let found = wrote && listed.is_some();
    state.files_selected = listed.unwrap_or(usize::MAX);

    state.handle(DesktopKey::Rename);
    let prompted =
        state.files_mode == FilesMode::Renaming && state.name_input.as_str() == "FTEST1.TXT";
    state.name_input.clear();
    for ch in "FTEST2.TXT".chars() {
        state.handle(DesktopKey::Character(ch));
    }
    state.handle(DesktopKey::Activate);
    let renamed = state.files_mode == FilesMode::Browsing
        && vfs::metadata(RENAMED).is_ok()
        && vfs::metadata(SOURCE).is_err()
        && state
            .files_entries
            .get(state.files_selected)
            .map(|row| row.name_str())
            == Some("FTEST2.TXT");

    state.handle(DesktopKey::Activate);
    let opened = state.app == DesktopApp::Notes
        && state.notes_mode == NotesMode::Editing
        && state.notes_content.as_str() == "hello files"
        && state.notes_target.as_str() == RENAMED;
    state.handle(DesktopKey::Character('!'));
    state.handle(DesktopKey::Escape);
    let mut buffer = [0u8; 32];
    let saved_back = shell::read_file(RENAMED, &mut buffer)
        .map(|length| &buffer[..length] == b"hello files!")
        .unwrap_or(false);

    state.set_app(DesktopApp::Files);
    let stepped = state.handle(DesktopKey::Right) == DesktopAction::Redraw;
    let up = state.handle(DesktopKey::Backspace) == DesktopAction::Redraw
        && state.files_path.as_str() == "/tmp";
    // Copy, paste (refusing a name in use) and cut-and-paste between folders.
    let _ = vfs::create_directory("/tmp/FTB/FTD", 0o777);
    let _ = vfs::create_directory("/tmp/FTB/FTD2", 0o777);
    // Copies run a slice per frame; the test plays the frames.
    let finish = |state: &mut DesktopState| {
        for _ in 0..1000 {
            if !jobs::busy() {
                break;
            }
            state.jobs_tick();
        }
    };
    let mut clip = DesktopState::new();
    clip.screen = Screen::Desktop;
    clip.open_files();
    clip.files_navigate(BASE);
    clip.files_selected = clip.files_index_of("FTEST2.TXT").unwrap_or(usize::MAX);
    // Pasted where it came from it is a second copy; cut there, nothing.
    clip.files_copy_selected(false);
    clip.files_paste();
    finish(&mut clip);
    let doubled = vfs::remove("/tmp/FTB/FTEST2 (2).TXT", false).is_ok();
    clip.files_reload();
    clip.files_select("FTEST2.TXT");
    clip.files_copy_selected(true);
    clip.files_paste();
    let refused = doubled && clip.files_status.as_str().contains("already here");
    clip.files_copy_selected(false);
    clip.files_navigate("/tmp/FTB/FTD");
    clip.files_paste();
    finish(&mut clip);
    let mut copied_bytes = [0u8; 32];
    let copied = shell::read_file("/tmp/FTB/FTD/FTEST2.TXT", &mut copied_bytes)
        .map(|length| &copied_bytes[..length] == b"hello files!")
        .unwrap_or(false);
    // A whole folder copies too (B4).
    clip.files_navigate(BASE);
    clip.files_selected = clip.files_index_of("FTD").unwrap_or(usize::MAX);
    clip.files_copy_selected(false);
    clip.files_navigate("/tmp/FTB/FTD2");
    clip.files_paste();
    finish(&mut clip);
    let folder_copied = shell::read_file("/tmp/FTB/FTD2/FTD/FTEST2.TXT", &mut copied_bytes)
        .map(|length| &copied_bytes[..length] == b"hello files!")
        .unwrap_or(false);
    let _ = vfs::remove("/tmp/FTB/FTD2/FTD/FTEST2.TXT", false);
    let _ = vfs::remove("/tmp/FTB/FTD2/FTD", true);
    clip.files_navigate("/tmp/FTB/FTD");
    let copied = copied && folder_copied;
    clip.files_selected = clip.files_index_of("FTEST2.TXT").unwrap_or(usize::MAX);
    clip.files_copy_selected(true);
    clip.files_navigate("/tmp/FTB/FTD2");
    clip.files_paste();
    let moved = vfs::metadata("/tmp/FTB/FTD2/FTEST2.TXT").is_ok()
        && vfs::metadata("/tmp/FTB/FTD/FTEST2.TXT").is_err();
    let _ = vfs::remove("/tmp/FTB/FTD2/FTEST2.TXT", false);
    let _ = vfs::remove("/tmp/FTB/FTD", true);
    let _ = vfs::remove("/tmp/FTB/FTD2", true);
    let _ = vfs::remove(RENAMED, false);
    let _ = vfs::remove(SOURCE, false);
    let _ = vfs::remove(BASE, true);
    let mut lists = DesktopState::new();
    lists.screen = Screen::Desktop;
    lists.set_app(DesktopApp::Trash);
    let rows = |count| {
        Arc::new(
            clip.files_entries
                .iter()
                .cycle()
                .take(count)
                .copied()
                .collect(),
        )
    };
    lists.trash_entries = rows(2);
    let first =
        lists.handle(DesktopKey::Down) == DesktopAction::Redraw && lists.trash_selected == 0;
    lists.handle(DesktopKey::Down);
    lists.handle(DesktopKey::Down);
    let trash = first && lists.trash_selected == 1;
    lists.set_app(DesktopApp::Notes);
    lists.notes_mode = NotesMode::List;
    lists.notes_entries = rows(3);
    lists.handle(DesktopKey::Down);
    lists.handle(DesktopKey::Down);
    lists.handle(DesktopKey::Up);
    let notes = lists.notes_selected == 0;
    let mut dock = DesktopState::new();
    dock.screen = Screen::Desktop;
    let center = |index: usize| {
        let bounds = dock_icon_rect(index);
        Point::new(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
    };
    dock.set_app(DesktopApp::Settings);
    dock.click(center(1));
    let from_settings = dock.app == DesktopApp::Terminal;
    dock.open_browser();
    dock.click(center(3));
    let from_browser = dock.app == DesktopApp::Files;
    let docked = from_settings && from_browser && dock.wifi == DesktopState::new().wifi;
    let flags = [
        found, prompted, renamed, opened, saved_back, stepped, up, refused, copied, moved, trash,
        notes, docked,
    ];
    let verified = flags.iter().all(|flag| *flag);
    if !verified {
        crate::serial::format(format_args!("AEROS_FILES_KEYS_FAILED {flags:?}\n"));
    }
    verified
}
