//! The AerOS app store's model: the Linux applications the guest has
//! installed (found by its agent in the .desktop files), the catalogue of
//! ones that can be added, and the state of an install in progress. The
//! drawing and input live in `desktop.rs`.

use core::fmt::Write;

use crate::svm::{self, LINUX_MAX_APPS, LinuxApp};

/// One installable application.
pub struct CatalogEntry {
    pub name: &'static str,
    /// Its ID on Flathub, where tools\build-store-icons.ps1 gets the icon.
    #[allow(dead_code)]
    pub id: &'static str,
    /// What `aeros-install` is given: Debian packages, or `vendor:` and a name
    /// for an app from its maker's site.
    pub source: &'static str,
    /// Its .desktop file once installed, without the ending.
    pub desktop: &'static str,
    pub category: &'static str,
    pub blurb: &'static str,
    pub long: &'static str,
    /// Approximate download size and age rating shown on the page.
    pub size: &'static str,
    pub age: &'static str,
    pub verified: bool,
}

impl CatalogEntry {
    /// Whether the guest starts `app` from this entry's .desktop file.
    fn starts_as(&self, app: &LinuxApp) -> bool {
        app.exec_str()
            .strip_prefix("aeros-run ")
            .and_then(|file| file.strip_suffix(".desktop"))
            .is_some_and(|stem| stem == self.desktop)
    }

    pub fn origin(&self) -> &'static str {
        if self.source.starts_with("vendor:") {
            "Its maker's website"
        } else {
            "Debian"
        }
    }
}

/// 64x64 straight-alpha RGBA icons from Flathub, one per catalog entry in
/// order (built by tools\build-store-icons.ps1). An all-transparent icon
/// means the download failed and the store draws a letter tile instead.
pub static ICONS: &[u8] = include_bytes!("../../assets/store-icons.bin");
pub const ICON_SIZE: usize = 64;

/// The bitmap for a catalog app name, if it has real artwork.
pub fn icon_for_name(name: &str) -> Option<&'static [u8]> {
    let index = CATALOG
        .iter()
        .position(|entry| entry.name.eq_ignore_ascii_case(name))
        .or_else(|| {
            // An installed app can go by another name than in the catalogue.
            let store = get();
            let app = store.apps[..store.count]
                .iter()
                .find(|app| app.name_str() == name)?;
            CATALOG.iter().position(|entry| entry.starts_as(app))
        })?;
    let bytes = ICON_SIZE * ICON_SIZE * 4;
    let icon = ICONS.get(index * bytes..(index + 1) * bytes)?;
    icon.chunks_exact(4)
        .any(|pixel| pixel[3] != 0)
        .then_some(icon)
}

/// What the Store offers. Most come from Debian, whose packages share their
/// parts; as Flatpaks, not even the smallest fitted on Linux's disk.
pub const CATALOG: [CatalogEntry; 39] = [
    CatalogEntry {
        name: "Firefox",
        id: "org.mozilla.firefox",
        source: "firefox-esr",
        desktop: "firefox-esr",
        category: "Web",
        blurb: "Fast, private web browser",
        long: "Firefox is a fast, independent browser from Mozilla with tracking protection, tabs, sync and thousands of extensions.",
        size: "82 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Google Chrome",
        id: "com.google.Chrome",
        source: "vendor:chrome",
        desktop: "google-chrome",
        category: "Web",
        blurb: "Google's web browser",
        long: "Chrome is Google's browser, with your bookmarks, passwords and extensions from your other devices once you sign in.",
        size: "145 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "VLC",
        id: "org.videolan.VLC",
        source: "vlc",
        desktop: "vlc",
        category: "Media",
        blurb: "Plays almost any video",
        long: "VLC plays nearly every audio and video format, discs and network streams, with no extra codecs to hunt down.",
        size: "49 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Spotify",
        id: "com.spotify.Client",
        source: "vendor:spotify",
        desktop: "spotify",
        category: "Media",
        blurb: "Music streaming",
        long: "Stream millions of songs and podcasts, build playlists and follow artists. Needs an account.",
        size: "132 MB",
        age: "12+",
        verified: false,
    },
    CatalogEntry {
        name: "Discord",
        id: "com.discordapp.Discord",
        source: "vendor:discord",
        desktop: "discord",
        category: "Social",
        blurb: "Chat, voice and video",
        long: "Discord is voice, video and text chat for communities and friends, organised into servers and channels.",
        size: "105 MB",
        age: "13+",
        verified: false,
    },
    CatalogEntry {
        name: "GIMP",
        id: "org.gimp.GIMP",
        source: "gimp",
        desktop: "gimp",
        category: "Graphics",
        blurb: "Image editor and painter",
        long: "GIMP is a full-featured image editor: photo retouching, layers, masks, filters, and painting tools.",
        size: "48 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "LibreOffice",
        id: "org.libreoffice.LibreOffice",
        source: "libreoffice-writer libreoffice-calc libreoffice-impress libreoffice-gtk3",
        desktop: "libreoffice-writer",
        category: "Office",
        blurb: "Documents and sheets",
        long: "A complete office suite with a word processor, spreadsheets, presentations, drawings and databases.",
        size: "150 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "VS Code",
        id: "com.visualstudio.code",
        source: "vendor:vscode",
        desktop: "code",
        category: "Development",
        blurb: "Code editor",
        long: "Visual Studio Code edits code in nearly any language, with extensions, a built-in terminal, Git and debugging.",
        size: "110 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Telegram",
        id: "org.telegram.desktop",
        source: "vendor:telegram",
        desktop: "org.telegram.desktop",
        category: "Social",
        blurb: "Fast, secure messaging",
        long: "Telegram sends messages, photos and files quickly, with group chats, channels, and cloud sync across devices.",
        size: "62 MB",
        age: "12+",
        verified: false,
    },
    CatalogEntry {
        name: "Thunderbird",
        id: "org.mozilla.Thunderbird",
        source: "thunderbird",
        desktop: "thunderbird",
        category: "Office",
        blurb: "Email and calendar",
        long: "Thunderbird handles several mail accounts, a calendar and contacts, with filtering and strong privacy defaults.",
        size: "73 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Chromium",
        id: "org.chromium.Chromium",
        source: "chromium",
        desktop: "chromium",
        category: "Web",
        blurb: "The open browser behind Chrome",
        long: "Chromium is the open-source browser Chrome is made from: the same pages and extensions, without a Google account.",
        size: "131 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Obsidian",
        id: "md.obsidian.Obsidian",
        source: "vendor:obsidian",
        desktop: "obsidian",
        category: "Office",
        blurb: "Linked notes",
        long: "Obsidian keeps notes as local Markdown files and links them into a graph of ideas you can search and explore.",
        size: "118 MB",
        age: "4+",
        verified: false,
    },
    CatalogEntry {
        name: "Calculator",
        id: "org.gnome.Calculator",
        source: "gnome-calculator",
        desktop: "org.gnome.Calculator",
        category: "Utilities",
        blurb: "Everyday calculator",
        long: "Do sums, scientific and programming calculations, and unit and currency conversions, with a scrolling history.",
        size: "10 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Text Editor",
        id: "org.gnome.TextEditor",
        source: "gnome-text-editor",
        desktop: "org.gnome.TextEditor",
        category: "Utilities",
        blurb: "Simple text editor",
        long: "A small, quick editor for notes and plain text files, with tabs, search and automatic recovery of unsaved work.",
        size: "9 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Documents",
        id: "org.gnome.Evince",
        source: "evince",
        desktop: "org.gnome.Evince",
        category: "Utilities",
        blurb: "PDF and document viewer",
        long: "Reads PDF, PostScript, and comic-book files with search, thumbnails, bookmarks and annotations.",
        size: "18 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Solitaire",
        id: "org.gnome.Aisleriot",
        source: "aisleriot",
        desktop: "sol",
        category: "Games",
        blurb: "Over eighty card games",
        long: "Klondike, Spider, FreeCell and more than eighty other patience games, with hints and statistics.",
        size: "10 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Inkscape",
        id: "org.inkscape.Inkscape",
        source: "inkscape",
        desktop: "org.inkscape.Inkscape",
        category: "Graphics",
        blurb: "Vector drawing",
        long: "Inkscape draws scalable vector graphics: logos, icons, diagrams and illustrations that stay sharp at any size.",
        size: "39 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Audacity",
        id: "org.audacityteam.Audacity",
        source: "audacity",
        desktop: "audacity",
        category: "Media",
        blurb: "Record and edit audio",
        long: "Audacity records audio and edits multi-track sound: cut, mix, add effects and export in many formats.",
        size: "22 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Kdenlive",
        id: "org.kde.kdenlive",
        source: "kdenlive",
        desktop: "org.kde.kdenlive",
        category: "Media",
        blurb: "Video editor",
        long: "A multi-track video editor with titles, transitions, effects, proxy clips and a wide range of export formats.",
        size: "254 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Blender",
        id: "org.blender.Blender",
        source: "blender",
        desktop: "blender",
        category: "Graphics",
        blurb: "3D modelling and animation",
        long: "Blender is a complete 3D suite: modelling, sculpting, animation, simulation, rendering and video editing.",
        size: "179 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "OBS Studio",
        id: "com.obsproject.Studio",
        source: "obs-studio",
        desktop: "com.obsproject.Studio",
        category: "Media",
        blurb: "Record and stream",
        long: "OBS Studio records the screen and camera and streams live, with scenes, sources and audio mixing.",
        size: "71 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Krita",
        id: "org.kde.krita",
        source: "krita",
        desktop: "org.kde.krita",
        category: "Graphics",
        blurb: "Digital painting",
        long: "Krita is a painting program for illustrators and concept artists, with brush engines and layers.",
        size: "208 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Loupe",
        id: "org.gnome.Loupe",
        source: "loupe",
        desktop: "org.gnome.Loupe",
        category: "Graphics",
        blurb: "Image viewer",
        long: "A fast, simple image viewer with smooth zoom and gestures that opens JPEG, PNG, WebP, SVG and more.",
        size: "15 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Rhythmbox",
        id: "org.gnome.Rhythmbox3",
        source: "rhythmbox",
        desktop: "org.gnome.Rhythmbox3",
        category: "Media",
        blurb: "Music player",
        long: "Rhythmbox keeps your music in one library with playlists and ratings, and plays podcasts and internet radio.",
        size: "18 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Clocks",
        id: "org.gnome.clocks",
        source: "gnome-clocks",
        desktop: "org.gnome.clocks",
        category: "Utilities",
        blurb: "World clocks and timers",
        long: "Shows the time around the world and sets alarms, a stopwatch and timers.",
        size: "12 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Characters",
        id: "org.gnome.Characters",
        source: "gnome-characters",
        desktop: "org.gnome.Characters",
        category: "Utilities",
        blurb: "Find and copy symbols",
        long: "Browse emoji and every Unicode symbol by category or search, then copy them into any app.",
        size: "22 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "KeePassXC",
        id: "org.keepassxc.KeePassXC",
        source: "keepassxc",
        desktop: "org.keepassxc.KeePassXC",
        category: "Utilities",
        blurb: "Offline password manager",
        long: "Stores passwords in an encrypted local database, with a generator, autotype and browser integration.",
        size: "21 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "qBittorrent",
        id: "org.qbittorrent.qBittorrent",
        source: "qbittorrent",
        desktop: "org.qbittorrent.qBittorrent",
        category: "Utilities",
        blurb: "Download torrents",
        long: "A tidy torrent app without adverts: search, pick single files, set speed limits and follow feeds.",
        size: "20 MB",
        age: "12+",
        verified: true,
    },
    CatalogEntry {
        name: "HandBrake",
        id: "fr.handbrake.ghb",
        source: "handbrake",
        desktop: "fr.handbrake.ghb",
        category: "Media",
        blurb: "Convert videos",
        long: "Convert video to nearly any format with ready-made presets for phones, the web and more.",
        size: "49 MB",
        age: "4+",
        verified: false,
    },
    CatalogEntry {
        name: "File Roller",
        id: "org.gnome.FileRoller",
        source: "file-roller",
        desktop: "org.gnome.FileRoller",
        category: "Utilities",
        blurb: "Zip, unzip and open archives",
        long: "Create and open zip, 7z, tar and rar archives; browse them like folders and pull out just what you need.",
        size: "11 MB",
        age: "4+",
        verified: false,
    },
    CatalogEntry {
        name: "Sudoku",
        id: "org.gnome.Sudoku",
        source: "gnome-sudoku",
        desktop: "org.gnome.Sudoku",
        category: "Games",
        blurb: "Number puzzles",
        long: "New sudoku puzzles at four levels, with notes, highlighting and printing.",
        size: "8 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Mines",
        id: "org.gnome.Mines",
        source: "gnome-mines",
        desktop: "org.gnome.Mines",
        category: "Games",
        blurb: "Clear the minefield",
        long: "The classic: use the numbers to find every mine without stepping on one. Small, medium, large or your own size.",
        size: "8 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Chess",
        id: "org.gnome.Chess",
        source: "gnome-chess",
        desktop: "org.gnome.Chess",
        category: "Games",
        blurb: "Play chess",
        long: "Play chess against a friend or the computer, go back through your moves and save games to look at later.",
        size: "9 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "2048",
        id: "org.gnome.TwentyFortyEight",
        source: "gnome-2048",
        desktop: "org.gnome.TwentyFortyEight",
        category: "Games",
        blurb: "Slide and join the tiles",
        long: "Slide the tiles, join equal numbers and try to reach 2048. Simple to learn and hard to put down.",
        size: "1 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "SuperTux",
        id: "org.supertuxproject.SuperTux",
        source: "supertux",
        desktop: "supertux2",
        category: "Games",
        blurb: "Jump and run with a penguin",
        long: "A jump-and-run in the style of the old classics, with many worlds, secrets and a level editor.",
        size: "183 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "Mousepad",
        id: "org.xfce.mousepad",
        source: "mousepad",
        desktop: "org.xfce.mousepad",
        category: "Utilities",
        blurb: "Lightweight text editor",
        long: "A fast, simple editor with tabs, syntax highlighting, search and replace, and session restore.",
        size: "1 MB",
        age: "4+",
        verified: false,
    },
    CatalogEntry {
        name: "Geany",
        id: "org.geany.Geany",
        source: "geany",
        desktop: "geany",
        category: "Development",
        blurb: "Small, quick code editor",
        long: "Geany is a light editor for code: it starts at once, colours over fifty languages and builds and runs your program.",
        size: "5 MB",
        age: "4+",
        verified: true,
    },
    CatalogEntry {
        name: "gitg",
        id: "org.gnome.gitg",
        source: "gitg",
        desktop: "org.gnome.gitg",
        category: "Development",
        blurb: "See and manage Git projects",
        long: "A friendly Git client: browse history, stage changes, commit and push without the command line.",
        size: "29 MB",
        age: "4+",
        verified: false,
    },
    CatalogEntry {
        name: "Decoder",
        id: "com.belmoussaoui.Decoder",
        source: "gnome-decoder",
        desktop: "com.belmoussaoui.Decoder",
        category: "Utilities",
        blurb: "Make and scan QR codes",
        long: "Turn text and links into QR codes, or scan one from the screen or a picture.",
        size: "61 MB",
        age: "4+",
        verified: false,
    },
];

/// The sidebar's lists. The first four come from the catalogue.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StoreTab {
    Trending,
    Popular,
    New,
    Updated,
    Installed,
}

impl StoreTab {
    pub const SIDEBAR: [StoreTab; 4] = [Self::Trending, Self::Popular, Self::New, Self::Updated];

    pub fn catalog(self) -> bool {
        self != Self::Installed
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::Popular => "Popular",
            Self::New => "New",
            Self::Updated => "Updated",
            Self::Installed => "Installed apps",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    Idle,
    Installing,
    Done,
    Failed,
}

pub struct Store {
    apps: [LinuxApp; LINUX_MAX_APPS],
    pub count: usize,
    pub install: InstallState,
    pub tab: StoreTab,
    /// Selected row in the current tab.
    pub selected: usize,
    /// Catalogue index being installed (for the progress text).
    pub installing: Option<usize>,
    pub started_ns: u64,
    seen: u32,
    /// Search text and the catalogue page open (None = the grid).
    query: [u8; QUERY_MAX],
    query_len: usize,
    pub detail: Option<usize>,
    /// First grid row shown.
    pub scroll: usize,
    /// The last boot's list has been looked for.
    cache_read: bool,
    /// What Linux last said about downloaded apps and installs.
    offer: svm::LinuxOffer,
    offer_seen: u32,
    /// The offer dealt with last, and how many in a row were turned down.
    offer_done: u32,
    pub refused: u32,
    /// The "Install via Packet Manager" box: open, and what is typed in it.
    pub command_open: bool,
    command: [u8; COMMAND_MAX],
    command_len: usize,
}

/// Longest command the package-manager box takes (it has to fit, quoted,
/// in the 128-byte message to the guest).
pub const COMMAND_MAX: usize = 80;

/// Who its notifications are from.
pub const NAME: &str = "App Store";

/// Offers turned down in a row until Linux is no longer listened to: a
/// program there could otherwise keep the user from getting past the prompt.
const MOST_REFUSED: u32 = 5;

/// The guest's application list as last published, so Linux apps stay in
/// the grid and the Store while Linux starts (a launch then waits for it).
/// Under `/data`, so programs can read it but not change it.
const CACHE_PATH: &str = "/data/LINUXAPP.DAT";
const CACHE_MAGIC: &[u8; 4] = b"ALA1";
const CACHE_RECORD: usize = 48 + 112 + 24;
pub const CACHE_MAX_BYTES: usize = 8 + LINUX_MAX_APPS * CACHE_RECORD;

/// The cache file's bytes for `apps`: magic, count, then fixed records.
pub fn encode_cache(apps: &[LinuxApp], out: &mut alloc::vec::Vec<u8>) {
    out.clear();
    out.extend_from_slice(CACHE_MAGIC);
    let count = apps.len().min(LINUX_MAX_APPS);
    out.extend_from_slice(&(count as u32).to_le_bytes());
    for app in apps.iter().take(count) {
        out.extend_from_slice(&app.name);
        out.extend_from_slice(&app.exec);
        out.extend_from_slice(&app.category);
    }
}

/// Reads a cache file (it came from disk and, before that, the guest): the
/// number of apps put in `out`, or `None` if it is not exactly well formed.
/// Every text field ends in a NUL.
pub fn decode_cache(bytes: &[u8], out: &mut [LinuxApp; LINUX_MAX_APPS]) -> Option<usize> {
    if bytes.get(..4)? != CACHE_MAGIC {
        return None;
    }
    let count = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if count > LINUX_MAX_APPS || bytes.len() != 8 + count.checked_mul(CACHE_RECORD)? {
        return None;
    }
    for (index, slot) in out.iter_mut().enumerate().take(count) {
        let at = 8 + index * CACHE_RECORD;
        let record = bytes.get(at..at + CACHE_RECORD)?;
        let mut app = LinuxApp::EMPTY;
        app.name.copy_from_slice(record.get(..48)?);
        app.exec.copy_from_slice(record.get(48..160)?);
        app.category.copy_from_slice(record.get(160..)?);
        for field in [&mut app.name[..], &mut app.exec[..], &mut app.category[..]] {
            if let Some(last) = field.last_mut() {
                *last = 0;
            }
        }
        *slot = app;
    }
    Some(count)
}

pub const QUERY_MAX: usize = 24;
pub const GRID_COLUMNS: usize = 2;
pub const GRID_ROWS: usize = 4;

struct Global(core::cell::UnsafeCell<Store>);

// SAFETY: only the desktop loop touches the store model.
unsafe impl Sync for Global {}

static STORE: Global = Global(core::cell::UnsafeCell::new(Store::new()));

#[track_caller]
pub fn get() -> &'static mut Store {
    crate::scheduler::expect_desktop();
    // SAFETY: single user (the desktop loop).
    unsafe { &mut *STORE.0.get() }
}

impl Store {
    const fn new() -> Self {
        Self {
            apps: [LinuxApp::EMPTY; LINUX_MAX_APPS],
            count: 0,
            install: InstallState::Idle,
            tab: StoreTab::Trending,
            selected: 0,
            installing: None,
            started_ns: 0,
            seen: 0,
            query: [0; QUERY_MAX],
            query_len: 0,
            detail: None,
            scroll: 0,
            cache_read: false,
            offer: svm::LinuxOffer::EMPTY,
            offer_seen: 0,
            offer_done: 0,
            refused: 0,
            command_open: false,
            command: [0; COMMAND_MAX],
            command_len: 0,
        }
    }

    /// The last boot's list, while the guest has not published one yet.
    fn read_cache(&mut self) {
        let mut bytes = alloc::vec![0u8; CACHE_MAX_BYTES + 1];
        let Ok(descriptor) = crate::vfs::open_file(CACHE_PATH, false, false, false, 0, false)
        else {
            return;
        };
        let read = crate::vfs::read(descriptor, &mut bytes);
        let _ = crate::vfs::close(descriptor);
        let Ok(length) = read else {
            return;
        };
        if let Some(count) = bytes
            .get(..length)
            .and_then(|bytes| decode_cache(bytes, &mut self.apps))
        {
            self.count = count;
            crate::serial::format(format_args!(
                "AEROS_STORE_CACHE apps={count}
"
            ));
        }
    }

    fn write_cache(&self) {
        let mut bytes = alloc::vec::Vec::new();
        encode_cache(&self.apps[..self.count.min(LINUX_MAX_APPS)], &mut bytes);
        if let Ok(descriptor) = crate::vfs::open_file(CACHE_PATH, true, false, true, 0o644, true) {
            let _ = crate::vfs::write(descriptor, &bytes, false);
            let _ = crate::vfs::close(descriptor);
        }
    }

    /// The guest has published its application list at least once.
    pub fn listed(&self) -> bool {
        self.seen != 0
    }

    pub fn app(&self, index: usize) -> Option<&LinuxApp> {
        (index < self.count).then(|| &self.apps[index])
    }

    pub fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.query_len]).unwrap_or("")
    }

    pub fn push_query(&mut self, byte: u8) -> bool {
        if self.query_len < QUERY_MAX && (0x20..0x7f).contains(&byte) {
            self.query[self.query_len] = byte;
            self.query_len += 1;
            self.scroll = 0;
            self.selected = 0;
            return true;
        }
        false
    }

    pub fn pop_query(&mut self) -> bool {
        if self.query_len == 0 {
            return false;
        }
        self.query_len -= 1;
        self.scroll = 0;
        self.selected = 0;
        true
    }

    fn matches(&self, index: usize) -> bool {
        let query = self.query();
        if query.is_empty() {
            return true;
        }
        if !self.tab.catalog() {
            return contains_ignore_case(self.apps[index].name_str(), query);
        }
        let entry = &CATALOG[index];
        contains_ignore_case(entry.name, query)
            || contains_ignore_case(entry.blurb, query)
            || contains_ignore_case(entry.category, query)
    }

    /// Whether catalogue entry `index` belongs in the current list: Popular
    /// is the verified apps, Updated the ones installed (Get there updates).
    fn in_tab(&self, index: usize) -> bool {
        match self.tab {
            StoreTab::Popular => CATALOG[index].verified,
            StoreTab::Updated => self.installed_index(&CATALOG[index]).is_some(),
            _ => true,
        }
    }

    fn listed_indices(&self) -> impl Iterator<Item = usize> + '_ {
        let total = if self.tab.catalog() {
            CATALOG.len()
        } else {
            self.count
        };
        (0..total)
            // New: the catalogue's latest additions first.
            .map(move |at| {
                if self.tab == StoreTab::New {
                    total - 1 - at
                } else {
                    at
                }
            })
            .filter(move |&index| {
                (!self.tab.catalog() || self.in_tab(index)) && self.matches(index)
            })
    }

    pub fn shown(&self) -> usize {
        self.listed_indices().count()
    }

    pub fn shown_index(&self, position: usize) -> Option<usize> {
        self.listed_indices().nth(position)
    }

    pub fn command(&self) -> &str {
        core::str::from_utf8(&self.command[..self.command_len]).unwrap_or("")
    }

    /// Opens or closes the package-manager box (closing forgets the text).
    pub fn set_command_open(&mut self, open: bool) {
        self.command_open = open;
        self.command_len = 0;
    }

    pub fn push_command(&mut self, byte: u8) -> bool {
        if self.command_len < COMMAND_MAX && (0x20..0x7f).contains(&byte) {
            self.command[self.command_len] = byte;
            self.command_len += 1;
            return true;
        }
        false
    }

    pub fn pop_command(&mut self) -> bool {
        if self.command_len == 0 {
            return false;
        }
        self.command_len -= 1;
        true
    }

    pub fn scroll_rows(&mut self, delta: i32) {
        let rows = self.shown().div_ceil(GRID_COLUMNS);
        let max = rows.saturating_sub(GRID_ROWS) as i32;
        self.scroll = (self.scroll as i32 + delta).clamp(0, max) as usize;
    }

    pub fn switch_tab(&mut self, tab: StoreTab) {
        if self.tab != tab {
            self.tab = tab;
            self.selected = 0;
            self.scroll = 0;
            self.detail = None;
        }
    }

    /// The installed guest app that is this catalogue entry, if any.
    pub fn installed_index(&self, entry: &CatalogEntry) -> Option<usize> {
        (0..self.count).find(|&index| {
            let app = &self.apps[index];
            entry.starts_as(app) || app.name_str().eq_ignore_ascii_case(entry.name)
        })
    }

    /// Up to four other catalogue entries: same category first.
    pub fn similar(&self, of: usize) -> [usize; 4] {
        let mut out = [usize::MAX; 4];
        let mut n = 0;
        for pass in 0..2 {
            for (index, other) in CATALOG.iter().enumerate() {
                if n == 4 {
                    break;
                }
                let same = other.category == CATALOG[of].category;
                if index != of && !out[..n].contains(&index) && (same == (pass == 0)) {
                    out[n] = index;
                    n += 1;
                }
            }
        }
        out
    }

    /// Picks up a changed application list / install state from the guest.
    pub fn tick(&mut self) {
        if !self.cache_read {
            self.cache_read = true;
            if !self.listed() {
                self.read_cache();
            }
        }
        if let Some((count, state)) = svm::linux_apps(&mut self.seen, &mut self.apps) {
            self.count = count;
            if state != 1 && count > 0 {
                self.write_cache();
            }
        }
    }

    /// What to say at the end of an install, once.
    pub fn take_ended(&mut self) -> Option<svm::LinuxOffer> {
        let before = self.offer.ended;
        self.offer = svm::linux_offer(&mut self.offer_seen)?;
        if self.offer.ended == before || self.offer.ended == 0 {
            return None;
        }
        self.install = if self.offer.good {
            InstallState::Done
        } else {
            InstallState::Failed
        };
        self.installing = None;
        Some(self.offer)
    }

    /// An app that was just downloaded, once.
    pub fn take_offer(&mut self) -> Option<svm::LinuxOffer> {
        if self.offer.number == self.offer_done || self.install == InstallState::Installing {
            return None;
        }
        self.offer_done = self.offer.number;
        (self.offer.number != 0 && self.refused < MOST_REFUSED).then_some(self.offer)
    }

    /// How far the install is, in percent.
    pub fn percent(&self) -> u32 {
        self.offer.percent
    }

    fn start_install(&mut self, command: &str, index: Option<usize>, now_ns: u64) {
        svm::linux_command(3, [0; 4], command.as_bytes());
        self.install = InstallState::Installing;
        self.installing = index;
        self.offer.percent = 0;
        self.started_ns = now_ns;
    }

    /// Installs the downloaded app the user said yes to.
    pub fn install_offer(&mut self, number: u32, now_ns: u64) {
        let mut command: crate::shell::Text<40> = crate::shell::Text::new();
        let _ = write!(command, "aeros-install offer:{number}");
        self.refused = 0;
        self.start_install(command.as_str(), None, now_ns);
    }

    /// Starts installing catalogue entry `index` in the guest.
    pub fn install(&mut self, index: usize, now_ns: u64) -> bool {
        let Some(entry) = CATALOG.get(index) else {
            return false;
        };
        if self.install == InstallState::Installing || !svm::linux_agent_ready() {
            return false;
        }
        // Both parts are from the catalogue, nothing typed or downloaded.
        let mut command: crate::shell::Text<120> = crate::shell::Text::new();
        if write!(command, "aeros-install {}", entry.source).is_err() {
            return false;
        }
        self.start_install(command.as_str(), Some(index), now_ns);
        true
    }

    fn desktop_file(&self, index: usize) -> Option<&str> {
        entry_of(self.app(index)?.exec_str())
    }

    /// Installed app `index` can be deleted from the launcher. The guest's
    /// installer still refuses apps that came with AerOS's Linux.
    pub fn removable(&self, index: usize) -> bool {
        self.desktop_file(index).is_some()
    }

    /// Starts deleting installed app `index` in the guest.
    pub fn remove(&mut self, index: usize, now_ns: u64) -> bool {
        if self.install == InstallState::Installing || !svm::linux_agent_ready() {
            return false;
        }
        let Some(entry) = self.desktop_file(index) else {
            return false;
        };
        let mut command: crate::shell::Text<127> = crate::shell::Text::new();
        if write!(command, "aeros-install remove:{entry}").is_err() {
            return false;
        }
        self.start_install(command.as_str(), None, now_ns);
        true
    }

    /// The first installed app of the `.desktop` name `stem`.
    pub fn installed_as<'a>(&self, stem: &'a str) -> Option<(usize, &'a str)> {
        (0..self.count)
            .find(|&index| {
                let exec = self.apps[index].exec_str();
                exec.strip_prefix("aeros-run ")
                    .and_then(|file| file.strip_suffix(".desktop"))
                    == Some(stem)
                    || (stem == "firefox-esr" && exec == "aeros-firefox")
            })
            .map(|index| (index, stem))
    }

    /// Launches installed application `index` with a file; `inside` is its
    /// place below the home folder. The name goes in pieces, never as part of
    /// a command line. False when the app is just starting already.
    pub fn open_file(&self, index: usize, stem: &str, inside: &str) -> bool {
        let Some(app) = self.app(index) else {
            return false;
        };
        if !crate::desktop::note_linux_app_launch(app.name_str()) {
            return false;
        }
        for piece in file_pieces(stem, inside) {
            svm::linux_command(8, [piece.at, piece.total, 0, 0], piece.bytes());
        }
        true
    }

    /// Launches installed application `index`.
    pub fn launch(&self, index: usize) -> bool {
        let Some(app) = self.app(index) else {
            return false;
        };
        if crate::desktop::note_linux_app_launch(app.name_str()) {
            svm::linux_command(3, [0; 4], app.exec_str().as_bytes());
        }
        true
    }
}

/// The `.desktop` name of AerOS's own browser in the guest.
pub const WEB_APP: &str = "aeros-web";

/// The catalogue's app of the `.desktop` name `stem`.
pub fn offers(stem: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|entry| entry.desktop == stem)
}

/// A part of "APP\nFILE" for the guest agent's mailbox (its texts hold 128
/// bytes). It opens the file only when all `total` bytes arrived in order.
struct FilePiece {
    at: u32,
    total: u32,
    text: [u8; Self::MOST],
    len: usize,
}

impl FilePiece {
    const MOST: usize = 120;

    fn bytes(&self) -> &[u8] {
        self.text.get(..self.len).unwrap_or(&[])
    }
}

fn file_pieces<'a>(stem: &'a str, inside: &'a str) -> impl Iterator<Item = FilePiece> + 'a {
    let whole = move |index: usize| {
        stem.bytes()
            .chain(core::iter::once(b'\n'))
            .chain(inside.bytes())
            .nth(index)
    };
    let total = stem.len() + 1 + inside.len();
    (0..total).step_by(FilePiece::MOST).map(move |at| {
        let len = (total - at).min(FilePiece::MOST);
        FilePiece {
            at: at as u32,
            total: total as u32,
            text: core::array::from_fn(|n| {
                if n < len {
                    whole(at + n).unwrap_or(0)
                } else {
                    0
                }
            }),
            len,
        }
    })
}

pub fn file_pieces_self_test() -> bool {
    let long: alloc::string::String = core::iter::repeat_n("folder/", 40)
        .chain(["a.pdf"])
        .collect();
    [("vlc", "a.mp4"), ("aeros-pdf", long.as_str())]
        .iter()
        .all(|(stem, inside)| {
            let mut whole = alloc::vec::Vec::new();
            for piece in file_pieces(stem, inside) {
                if piece.at as usize != whole.len()
                    || piece.total as usize != stem.len() + 1 + inside.len()
                {
                    return false;
                }
                whole.extend_from_slice(piece.bytes());
            }
            whole == alloc::format!("{stem}\n{inside}").as_bytes()
        })
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let (haystack, needle) = (haystack.as_bytes(), needle.as_bytes());
    if needle.is_empty() || needle.len() > haystack.len() {
        return needle.is_empty();
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// The app entry an app is started by (`aeros-run NAME.desktop`), when NAME is
/// plain: it comes from the guest and goes back into a command line.
fn entry_of(exec: &str) -> Option<&str> {
    let entry = exec.strip_prefix("aeros-run ")?;
    let plain = entry
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte));
    (plain
        && entry.starts_with(|first: char| first.is_ascii_alphanumeric())
        && entry.ends_with(".desktop")
        && entry.len() < 100)
        .then_some(entry)
}

/// AEROS_STORE_DELETE: apps are offered for deleting as the guest's agent
/// names them, and no name gets more into the command line.
#[cfg(feature = "boot-test")]
pub fn delete_self_test() -> bool {
    let offered = [
        "libreoffice-startcenter.desktop",
        "org.gnome.Calculator.desktop",
        "google-chrome.desktop",
    ]
    .iter()
    .all(|name| {
        let mut exec: crate::shell::Text<112> = crate::shell::Text::new();
        write!(exec, "aeros-run {name}").is_ok() && entry_of(exec.as_str()) == Some(*name)
    });
    let refused = [
        "aeros-firefox",
        "aeros-run ../x.desktop",
        "aeros-run a;reboot.desktop",
        "aeros-run a b.desktop",
        "aeros-run -x.desktop",
        "aeros-run x",
    ]
    .iter()
    .all(|exec| entry_of(exec).is_none());
    let verified = offered && refused;
    crate::serial::format(format_args!(
        "AEROS_STORE_DELETE offered={offered} refused={refused} verified={verified}\n"
    ));
    verified
}
