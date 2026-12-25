//! Files that belong to a Linux app: a double click starts the app that is
//! there for them, or says which app in the App Store opens them.

use super::*;
use core::fmt::Write;

struct Kind {
    endings: &'static [&'static str],
    /// The `.desktop` names of apps that open them, the best one first.
    apps: &'static [&'static str],
}

const KINDS: [Kind; 9] = [
    Kind {
        endings: &["pdf"],
        apps: &["aeros-pdf", "org.gnome.Evince", "firefox-esr"],
    },
    Kind {
        endings: &["doc", "docx", "odt", "rtf"],
        apps: &["libreoffice-writer"],
    },
    Kind {
        endings: &["xls", "xlsx", "ods", "csv"],
        apps: &["libreoffice-calc", "libreoffice-writer"],
    },
    Kind {
        endings: &["ppt", "pptx", "odp"],
        apps: &["libreoffice-impress", "libreoffice-writer"],
    },
    Kind {
        endings: &[
            "mp4", "m4v", "mkv", "webm", "mov", "avi", "mpg", "mpeg", "mp3", "m4a", "aac", "flac",
            "ogg", "opus", "wav",
        ],
        apps: &["vlc", "mpv", "firefox-esr"],
    },
    Kind {
        endings: &["gif", "webp", "svg", "avif", "htm", "html"],
        apps: &["aeros-web", "firefox-esr", "google-chrome", "chromium"],
    },
    Kind {
        endings: &["xcf", "psd", "tif", "tiff", "heic"],
        apps: &["gimp", "org.kde.krita"],
    },
    Kind {
        endings: &["zip", "7z", "rar", "tar", "gz", "xz", "bz2"],
        apps: &["org.gnome.FileRoller"],
    },
    Kind {
        endings: &["blend"],
        apps: &["blender"],
    },
];

fn kind_of(name: &str) -> Option<&'static Kind> {
    let (stem, ending) = name.rsplit_once('.')?;
    KINDS.iter().find(|kind| {
        !stem.is_empty()
            && kind
                .endings
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ending))
    })
}

/// The coloured tag on a file's icon: its ending in capitals and the colour of
/// its kind. Endings that say nothing to most people get none.
pub(super) fn tag_of(name: &str) -> Option<(shell::Text<4>, Rgba)> {
    const TAGS: [(&[&str], Rgba); 9] = [
        (&["pdf"], Rgba::opaque(214, 48, 49)),
        (&["doc", "docx", "odt", "rtf"], Rgba::opaque(38, 108, 214)),
        (&["xls", "xlsx", "ods", "csv"], Rgba::opaque(24, 138, 76)),
        (&["ppt", "pptx", "odp"], Rgba::opaque(208, 88, 24)),
        (
            &["mp4", "m4v", "mkv", "webm", "mov", "avi", "mpg", "mpeg"],
            Rgba::opaque(122, 72, 204),
        ),
        (
            &["mp3", "m4a", "aac", "flac", "ogg", "opus", "wav"],
            Rgba::opaque(206, 50, 122),
        ),
        (
            &["zip", "7z", "rar", "tar", "gz", "xz", "bz2", "deb"],
            Rgba::opaque(150, 104, 20),
        ),
        (&["htm", "html", "svg"], Rgba::opaque(8, 122, 140)),
        (&["txt", "md", "log"], Rgba::opaque(96, 104, 114)),
    ];
    let (stem, ending) = name.rsplit_once('.')?;
    let (_, colour) = TAGS.iter().find(|(endings, _)| {
        !stem.is_empty()
            && endings
                .iter()
                .any(|known| known.eq_ignore_ascii_case(ending))
    })?;
    // Known endings are plain letters; "mpeg" and "docx" fit as they are.
    let mut label = shell::Text::new();
    for byte in ending.bytes().take(4) {
        let _ = label.push_byte(byte.to_ascii_uppercase());
    }
    Some((label, *colour))
}

/// The file as Linux is told about it: its place below the home folder. Other
/// disks are not shared with Linux.
fn shared_part(path: &str) -> Option<&str> {
    let inside = path.strip_prefix("/home/")?;
    let plain = !inside.is_empty()
        && !inside.bytes().any(|byte| byte < b' ')
        && !inside
            .split('/')
            .any(|part| part.is_empty() || part == "..");
    plain.then_some(inside)
}

impl DesktopState {
    /// Unpacks a ZIP file, or opens `path` with the Linux app for its kind,
    /// and says what happens. `None`: it is neither.
    pub(super) fn open_by_kind(&mut self, path: &str) -> Option<shell::Text<96>> {
        if !zips::is_zip(clash::last_name(path)) {
            return self.open_in_linux(path);
        }
        self.files_unpack(path);
        let mut said = shell::Text::new();
        let _ = said.push_str_checked("Extracting...");
        Some(said)
    }

    /// Opens `path` with the Linux app for its kind and says what happens, or
    /// `None` for a file that is not for a Linux app.
    pub(super) fn open_in_linux(&mut self, path: &str) -> Option<shell::Text<96>> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let kind = kind_of(name)?;
        let mut said: shell::Text<96> = shell::Text::new();
        let store = crate::store::get();
        let app = kind.apps.iter().find_map(|stem| store.installed_as(stem));
        let _ = match (app, shared_part(path)) {
            _ if !crate::svm::linux_agent_ready() => {
                said.write_str("Linux is still starting. Try again in a moment.")
            }
            (None, _) => match kind.apps.iter().find_map(|stem| crate::store::offers(stem)) {
                Some(entry) => write!(said, "{} from the App Store opens this.", entry.name),
                None => said.write_str("No app here opens this kind of file."),
            },
            (_, None) => said.write_str("Copy it to Documents first, then open it there."),
            (Some((index, stem)), Some(inside)) => {
                if store.open_file(index, stem, inside) {
                    self.show_linux_apps();
                }
                said.write_str("Opening it...")
            }
        };
        Some(said)
    }
}

pub(super) fn self_test() -> bool {
    let kinds = [
        ("Report.PDF", Some("aeros-pdf")),
        ("a.b.docx", Some("libreoffice-writer")),
        ("film.mkv", Some("vlc")),
        (".pdf", None),
        ("notes.txt", None),
        ("pdf", None),
        ("photo.png", None),
    ]
    .iter()
    .all(|(name, app)| kind_of(name).map(|kind| kind.apps[0]) == *app);
    let places = shared_part("/home/Documents/a b'c.pdf") == Some("Documents/a b'c.pdf")
        && shared_part("/home/x/../../etc/passwd").is_none()
        && shared_part("/home//x").is_none()
        && shared_part("/home/a\nb.pdf").is_none()
        && shared_part("/volumes/USB/a.pdf").is_none();
    let pieces = crate::store::file_pieces_self_test();
    crate::serial::format(format_args!(
        "AEROS_OPEN_FILES kinds={} only_home={} name_in_pieces={} verified={}\n",
        kinds,
        places,
        pieces,
        kinds && places && pieces
    ));
    kinds && places && pieces
}
