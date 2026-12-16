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
                    if self.files_entry_count > 0 {
                        self.files_selected = 0;
                    }
                    return Some(DesktopAction::Redraw);
                }
                _ => return None,
            }
            self.files_reload();
            return Some(DesktopAction::Redraw);
        }
        let count = self.files_entry_count;
        match key {
            DesktopKey::Left | DesktopKey::Right | DesktopKey::Up | DesktopKey::Down => {
                if count == 0 {
                    return Some(DesktopAction::Idle);
                }
                let columns = FILES_GRID_COLUMNS as usize;
                let at = self.files_selected;
                self.files_selected = if at >= count {
                    0
                } else {
                    match key {
                        DesktopKey::Left => at.saturating_sub(1),
                        DesktopKey::Right => (at + 1).min(count - 1),
                        DesktopKey::Up if at >= columns => at - columns,
                        DesktopKey::Down if at + columns < count => at + columns,
                        _ => at,
                    }
                };
                self.focus_visible = false;
                self.files_status.clear();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate if !self.focus_visible && self.files_selected < count => {
                Some(self.files_open_selected())
            }
            DesktopKey::Backspace => {
                self.files_up();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Delete if self.files_selected < count => {
                self.files_delete_selected();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Rename => {
                self.files_begin_rename();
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
                self.files_selected = usize::MAX;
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

    /// Name and size (or "folder") of the selected item, in the status line.
    pub(super) fn files_properties(&mut self) {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return;
        };
        let path = self.files_child_path(row.name_str());
        let mut line: shell::Text<80> = shell::Text::new();
        let name = row.name_str();
        let _ = line.push_str_checked(name.get(..name.len().min(40)).unwrap_or(name));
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
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            return;
        };
        let path = self.files_child_path(row.name_str());
        let mut report = crate::antivirus::Report::new();
        crate::antivirus::scan_path(path.as_str(), true, &mut report);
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
        let mut renamed: shell::Text<64> = shell::Text::new();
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
        } else if !self.files_offer_usb_write(row.name_str()) {
            self.files_open_text(row.name_str());
        }
        DesktopAction::Redraw
    }

    /// A click selects; a second click on the same item soon after opens it.
    pub(super) fn files_click_item(&mut self, index: usize) -> DesktopAction {
        let now = crate::time::monotonic_nanoseconds();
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

    /// Ctrl+C / Ctrl+X: remembers the selected item; a cut one moves when
    /// pasted, a copied one (file or folder) is duplicated in the background.
    pub(super) fn files_copy_selected(&mut self, cut: bool) {
        let Some(row) = self.files_entries.get(self.files_selected).copied() else {
            self.files_set_status("no item selected");
            return;
        };
        self.files_clip = self.files_child_path(row.name_str());
        self.files_clip_cut = cut;
        self.files_set_status(if cut {
            "cut - open a folder and paste to move it"
        } else {
            "copied - open a folder and paste"
        });
    }

    /// Ctrl+V: puts the remembered item in the folder being shown. An item
    /// that would replace another is refused.
    pub(super) fn files_paste(&mut self) {
        if self.files_clip.as_str().is_empty() {
            self.files_set_status("nothing to paste");
            return;
        }
        let source = self.files_clip;
        let name = source.as_str().rsplit('/').next().unwrap_or("");
        let target = self.files_child_path(name);
        if source.as_str() == target.as_str() {
            self.files_set_status("already here");
            return;
        }
        if vfs::metadata(target.as_str()).is_ok() {
            self.files_set_status("a file with that name is already here");
            return;
        }
        if self.files_clip_cut {
            match vfs::rename_noreplace(source.as_str(), target.as_str()) {
                Ok(()) => {
                    self.files_clip.clear();
                    self.files_set_status("moved");
                }
                Err(failure) => self.files_set_status(shell::vfs_error(failure)),
            }
        } else {
            self.files_start_copy(source.as_str(), target.as_str());
        }
        self.files_reload();
        if let Some(index) =
            (0..self.files_entry_count).find(|&i| self.files_entries[i].name_str() == name)
        {
            self.files_selected = index;
        }
    }

    pub(super) fn files_begin_rename(&mut self) {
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
        self.name_select = !row.is_dir || !name_extension(row.name_str()).is_empty();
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
        match vfs::rename_noreplace(from.as_str(), to.as_str()) {
            Ok(()) => self.files_set_status("renamed"),
            Err(failure) => self.files_set_status(shell::vfs_error(failure)),
        }
        self.files_reload();
        if let Some(index) =
            (0..self.files_entry_count).find(|&i| self.files_entries[i].name_str() == new_name)
        {
            self.files_selected = index;
        }
    }

    /// Keyboard control of the Trash list: arrows select, Enter restores,
    /// Delete removes for good.
    pub(super) fn trash_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        let count = self.trash_entry_count;
        match key {
            DesktopKey::Up | DesktopKey::Down => {
                if count == 0 {
                    return Some(DesktopAction::Idle);
                }
                let at = self.trash_selected;
                self.trash_selected = if at >= count {
                    0
                } else if key == DesktopKey::Down {
                    (at + 1).min(count - 1)
                } else {
                    at.saturating_sub(1)
                };
                self.focus_visible = false;
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Activate if !self.focus_visible && self.trash_selected < count => {
                self.trash_restore_selected();
                Some(DesktopAction::Redraw)
            }
            DesktopKey::Delete if self.trash_selected < count => {
                self.trash_delete_forever_selected();
                Some(DesktopAction::Redraw)
            }
            _ => None,
        }
    }

    /// Keyboard control of the Notes list; `None` leaves the key alone.
    pub(super) fn notes_list_key(&mut self, key: DesktopKey) -> Option<DesktopAction> {
        let count = self.notes_entry_count;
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
        && !state.name_select;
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
    let listed =
        (0..state.files_entry_count).find(|&i| state.files_entries[i].name_str() == "FTEST1.TXT");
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
    let mut clip = DesktopState::new();
    clip.screen = Screen::Desktop;
    clip.open_files();
    clip.files_navigate(BASE);
    clip.files_selected = (0..clip.files_entry_count)
        .find(|&i| clip.files_entries[i].name_str() == "FTEST2.TXT")
        .unwrap_or(usize::MAX);
    clip.files_copy_selected(false);
    clip.files_paste();
    let refused = clip.files_status.as_str().contains("already here");
    clip.files_navigate("/tmp/FTB/FTD");
    clip.files_paste();
    // Copies run a slice per frame; the test plays the frames.
    let finish = |state: &mut DesktopState| {
        for _ in 0..1000 {
            if !super::copy::copying() {
                break;
            }
            state.copy_tick();
        }
    };
    finish(&mut clip);
    let mut copied_bytes = [0u8; 32];
    let copied = shell::read_file("/tmp/FTB/FTD/FTEST2.TXT", &mut copied_bytes)
        .map(|length| &copied_bytes[..length] == b"hello files!")
        .unwrap_or(false);
    // A whole folder copies too (B4).
    clip.files_navigate(BASE);
    clip.files_selected = (0..clip.files_entry_count)
        .find(|&i| clip.files_entries[i].name_str() == "FTD")
        .unwrap_or(usize::MAX);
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
    clip.files_selected = (0..clip.files_entry_count)
        .find(|&i| clip.files_entries[i].name_str() == "FTEST2.TXT")
        .unwrap_or(usize::MAX);
    clip.files_copy_selected(true);
    clip.files_navigate("/tmp/FTB/FTD2");
    clip.files_paste();
    let moved = vfs::metadata("/tmp/FTB/FTD2/FTEST2.TXT").is_ok()
        && vfs::metadata("/tmp/FTB/FTD/FTEST2.TXT").is_err();
    let _ = vfs::remove("/tmp/FTB/FTD2/FTEST2.TXT", false);
    let _ = vfs::remove("/tmp/FTB/FTD", true);
    let _ = vfs::remove("/tmp/FTB/FTD2", true);
    let clipboard = refused && copied && moved;
    let _ = vfs::remove(RENAMED, false);
    let _ = vfs::remove(SOURCE, false);
    let _ = vfs::remove(BASE, true);
    let mut lists = DesktopState::new();
    lists.screen = Screen::Desktop;
    lists.set_app(DesktopApp::Trash);
    lists.trash_entry_count = 2;
    let first =
        lists.handle(DesktopKey::Down) == DesktopAction::Redraw && lists.trash_selected == 0;
    lists.handle(DesktopKey::Down);
    lists.handle(DesktopKey::Down);
    let trash = first && lists.trash_selected == 1;
    lists.set_app(DesktopApp::Notes);
    lists.notes_mode = NotesMode::List;
    lists.notes_entry_count = 3;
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
    found
        && prompted
        && renamed
        && opened
        && saved_back
        && stepped
        && up
        && trash
        && notes
        && docked
        && clipboard
}
