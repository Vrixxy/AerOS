//! Things Aero does by itself, without its language model: a typed sentence
//! that is plainly one of these is carried out at once. Only whole sentences
//! count, so "How do I lock the screen?" is still a question. Every command
//! is on the list below; nothing the model writes ever gets here.

/// Longest sentence looked at, in bytes and in words that matter.
const SENTENCE: usize = 96;
const WORDS: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    To(u8),
    Up,
    Down,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Switch {
    Wifi,
    Bluetooth,
    Airplane,
    BatterySaver,
    GameMode,
    LiveWallpaper,
    WorkFocus,
    SleepFocus,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command<'a> {
    /// An app or a settings page, as the user named it.
    Open(&'a str),
    /// Look this up on the web.
    Search(&'a str),
    Volume(Level),
    Brightness(Level),
    Mute(bool),
    Set(Switch, bool),
    Lock,
    Screenshot,
    Time,
    Date,
    Battery,
    /// These end what the user is doing, so they are asked about first.
    Restart,
    ShutDown,
    Sleep,
    Yes,
    No,
}

/// A sentence in small letters without punctuation and without words that
/// change nothing ("please", "the", "can you").
pub struct Sentence {
    text: [u8; SENTENCE],
    length: usize,
}

impl Sentence {
    /// `None` when it is too long to be a command.
    pub fn new(typed: &str) -> Option<Self> {
        let mut text = [0u8; SENTENCE];
        let mut length = 0;
        let mut add = |bytes: &[u8]| {
            let place = text.get_mut(length..length + bytes.len())?;
            place.copy_from_slice(bytes);
            length += bytes.len();
            Some(())
        };
        let mut gap = false;
        for ch in typed.chars() {
            match ch {
                'a'..='z' | 'A'..='Z' | '0'..='9' => {
                    if core::mem::take(&mut gap) {
                        add(b" ")?;
                    }
                    add(&[ch.to_ascii_lowercase() as u8])?;
                }
                // "what's" and "Wi-Fi" are one word.
                '\'' | '\u{2019}' | '-' => {}
                '%' => add(b" percent")?,
                ' ' | ',' | '.' | '!' | '?' => gap = true,
                // Anything else (a sum, a path, another alphabet) is for the
                // model.
                _ => return None,
            }
        }
        Some(Self { text, length })
    }

    fn as_str(&self) -> &str {
        let text = self.text.get(..self.length).unwrap_or(&[]);
        core::str::from_utf8(text).unwrap_or("").trim()
    }

    /// Whether the user asks for something to be remembered.
    pub fn asks_to_remember(&self) -> bool {
        let text = without_manners(self.as_str());
        if names_secret(text) {
            return false;
        }
        text.strip_prefix("remember ").is_some_and(|rest| {
            ![
                "when ",
                "how ",
                "what ",
                "where ",
                "who ",
                "why ",
                "the time ",
            ]
            .iter()
            .any(|word| rest.starts_with(word))
        })
    }

    /// "forget everything", "forget everything about me".
    pub fn forgets_all(&self) -> bool {
        matches!(
            without_manners(self.as_str()),
            "forget everything"
                | "forget everything about me"
                | "forget everything you know about me"
                | "forget everything you remember"
                | "erase your memory"
                | "delete your memory"
        )
    }

    /// The command this sentence is, if it is one.
    pub fn command(&self) -> Option<Command<'_>> {
        let text = without_manners(self.as_str());
        let mut words = [""; WORDS];
        let mut count = 0;
        for word in text.split(' ').filter(|word| !FILLERS.contains(word)) {
            *words.get_mut(count)? = word;
            count += 1;
        }
        let words = words.get(..count)?;
        fixed(words)
            .or_else(|| level(words))
            .or_else(|| switch(words))
            .or_else(|| search(text))
            .or_else(|| open(text))
    }
}

/// Whether `text` talks about a password or the like, which don't belong in a
/// list Aero may read out.
pub fn names_secret(text: &str) -> bool {
    const SECRETS: [&str; 8] = [
        "password",
        "passwords",
        "passcode",
        "passphrase",
        "pin",
        "cvv",
        "key",
        "login",
    ];
    text.split(|ch: char| !ch.is_alphanumeric())
        .any(|word| SECRETS.iter().any(|s| s.eq_ignore_ascii_case(word)))
}

const FILLERS: [&str; 12] = [
    "", "the", "my", "a", "an", "please", "me", "for", "just", "now", "right", "its",
];

/// Takes off "hey Aero, can you" and the like.
fn without_manners(mut text: &str) -> &str {
    const OPENINGS: [&str; 13] = [
        "hey ",
        "hi ",
        "ok ",
        "okay ",
        "aero ",
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "i want you to ",
        "kindly ",
        "just ",
    ];
    while let Some(rest) = OPENINGS.iter().find_map(|o| text.strip_prefix(o)) {
        text = rest;
    }
    for ending in [" please", " for me", " now", " aero", " thanks"] {
        text = text.strip_suffix(ending).unwrap_or(text);
    }
    text
}

/// Sentences that are the same every time.
fn fixed(words: &[&str]) -> Option<Command<'static>> {
    Some(match words {
        ["lock"]
        | [
            "lock",
            "it" | "screen" | "computer" | "laptop" | "pc" | "aeros",
        ]
        | ["lock", "this", "computer" | "laptop" | "pc"] => Command::Lock,
        ["screenshot"]
        | ["take" | "make" | "capture", "screenshot"]
        | ["take", "screen", "shot"]
        | ["capture", "screen"] => Command::Screenshot,
        ["restart" | "reboot"] | ["restart" | "reboot", "computer" | "laptop" | "pc" | "aeros"] => {
            Command::Restart
        }
        ["shutdown"]
        | ["shut", "down"]
        | ["shutdown", "computer" | "laptop" | "pc" | "aeros"]
        | ["shut", "down", "computer" | "laptop" | "pc" | "aeros"]
        | [
            "turn" | "power" | "switch",
            "off",
            "computer" | "laptop" | "pc",
        ]
        | [
            "turn" | "shut" | "switch",
            "computer" | "laptop" | "pc",
            "off" | "down",
        ] => Command::ShutDown,
        ["sleep"]
        | ["go", "to", "sleep"]
        | ["put", "computer" | "laptop" | "pc", "to", "sleep"] => Command::Sleep,
        ["mute"]
        | [
            "mute",
            "it" | "sound" | "volume" | "audio" | "speakers" | "computer",
        ]
        | ["turn", "off", "sound" | "audio"]
        | ["turn", "sound" | "audio", "off"] => Command::Mute(true),
        ["unmute"]
        | [
            "unmute",
            "it" | "sound" | "volume" | "audio" | "speakers" | "computer",
        ]
        | ["turn", "on", "sound" | "audio"]
        | ["turn", "sound" | "audio", "on"] => Command::Mute(false),
        ["time"]
        | ["what", "time", "is", "it"]
        | ["what", "is", "time"]
        | ["whats", "time"]
        | ["tell", "time"] => Command::Time,
        ["date"]
        | ["what", "day", "is", "it" | "today"]
        | ["what", "day", "is", "it", "today"]
        | ["whats" | "what", "date"]
        | ["whats", "todays", "date"]
        | ["what", "is", "date" | "today"]
        | ["what", "is", "todays", "date"]
        | ["whats", "date", "today"] => Command::Date,
        ["battery"]
        | ["battery", "level" | "status" | "percentage" | "percent"]
        | ["whats" | "check", "battery"]
        | ["whats" | "check", "battery", "level" | "percentage"]
        | ["what", "is", "battery", "level" | "percentage"]
        | ["how", "much", "battery"]
        | ["how", "much", "battery", "is" | "do", "left"]
        | [
            "how",
            "much",
            "battery",
            "is" | "do" | "have",
            "i" | "there" | "left",
            ..,
        ] => Command::Battery,
        ["yes" | "yeah" | "yep" | "sure" | "ok" | "okay"]
        | ["yes", "do", "it"]
        | ["do", "it"]
        | ["go", "ahead"]
        | ["yes", "go", "ahead"] => Command::Yes,
        ["no" | "nope" | "cancel" | "stop"] | ["no", "thanks"] | ["never", "mind"] => Command::No,
        _ => return None,
    })
}

fn amount(words: &[&str]) -> Option<Level> {
    let word = match words {
        [word] | [word, "percent"] | ["to", word] | ["to", word, "percent"] => *word,
        _ => return None,
    };
    Some(match word {
        "up" | "higher" => Level::Up,
        "down" | "lower" => Level::Down,
        "max" | "maximum" | "full" => Level::To(100),
        "half" => Level::To(50),
        number => Level::To(number.parse().ok().filter(|value| *value <= 100)?),
    })
}

/// "volume 40", "turn the brightness up", "louder".
fn level(words: &[&str]) -> Option<Command<'static>> {
    match words {
        ["louder"] | ["turn", "it", "up"] | ["make", "it", "louder"] => {
            return Some(Command::Volume(Level::Up));
        }
        ["quieter"] | ["turn", "it", "down"] | ["make", "it", "quieter"] => {
            return Some(Command::Volume(Level::Down));
        }
        ["brighter"] | ["make", "it" | "screen", "brighter"] => {
            return Some(Command::Brightness(Level::Up));
        }
        ["dimmer"] | ["make", "it" | "screen", "dimmer"] | ["dim", "screen"] => {
            return Some(Command::Brightness(Level::Down));
        }
        _ => {}
    }
    let (first, rest) = words.split_first()?;
    // The verb says the direction, or the end of the sentence does.
    let (verb, rest) = match *first {
        "turn" | "set" | "put" | "change" | "make" => (None, rest),
        "raise" | "increase" => (Some(Level::Up), rest),
        "lower" | "decrease" | "reduce" => (Some(Level::Down), rest),
        _ => (None, words),
    };
    // "turn up the volume": the direction came before the thing.
    let (verb, rest) = match rest {
        ["up", more @ ..] => (Some(Level::Up), more),
        ["down", more @ ..] => (Some(Level::Down), more),
        _ => (verb, rest),
    };
    let (volume, rest) = match rest {
        ["volume" | "sound", more @ ..] => (true, more),
        ["brightness", more @ ..] => (false, more),
        ["screen", "brightness", more @ ..] => (false, more),
        _ => return None,
    };
    let level = match (verb, rest) {
        (Some(level), []) => level,
        (_, rest) => amount(rest)?,
    };
    Some(if volume {
        Command::Volume(level)
    } else {
        Command::Brightness(level)
    })
}

/// "turn on Wi-Fi", "Bluetooth off", "disable battery saver".
fn switch(words: &[&str]) -> Option<Command<'static>> {
    let (on, rest) = match words {
        ["turn" | "switch", "on", rest @ ..] | ["enable" | "start", rest @ ..] => (true, rest),
        ["turn" | "switch", "off", rest @ ..] | ["disable" | "stop", rest @ ..] => (false, rest),
        ["turn" | "switch", rest @ .., "on"] | [rest @ .., "on"] => (true, rest),
        ["turn" | "switch", rest @ .., "off"] | [rest @ .., "off"] => (false, rest),
        _ => return None,
    };
    let thing = match rest {
        ["wifi" | "wireless"] => Switch::Wifi,
        ["bluetooth"] => Switch::Bluetooth,
        ["airplane" | "aeroplane" | "flight"] | ["airplane" | "aeroplane" | "flight", "mode"] => {
            Switch::Airplane
        }
        ["battery", "saver"] | ["battery", "saver", "mode"] | ["power", "saving"] => {
            Switch::BatterySaver
        }
        ["game", "mode"] => Switch::GameMode,
        ["live", "wallpaper"] => Switch::LiveWallpaper,
        ["work", "focus"] | ["focus"] | ["focus", "mode"] | ["do", "not", "disturb"] => {
            Switch::WorkFocus
        }
        ["sleep", "focus"] | ["sleep", "mode"] => Switch::SleepFocus,
        _ => return None,
    };
    Some(Command::Set(thing, on))
}

/// "search the web for ramen recipes", "google cheap flights".
fn search(text: &str) -> Option<Command<'_>> {
    let what = [
        "search the web for ",
        "search the internet for ",
        "search online for ",
        "search for ",
        "google ",
        "look up ",
    ]
    .iter()
    .find_map(|verb| text.strip_prefix(verb))?
    .trim();
    (!what.is_empty()).then_some(Command::Search(what))
}

/// "open Files", "go to network settings". Whether there is such a thing is
/// for the desktop to say; if not, the sentence goes to the model.
fn open(text: &str) -> Option<Command<'_>> {
    let mut name = [
        "open up ", "open ", "launch ", "go to ", "show me ", "show ",
    ]
    .iter()
    .find_map(|verb| text.strip_prefix(verb))?;
    for article in ["the ", "my "] {
        name = name.strip_prefix(article).unwrap_or(name);
    }
    for ending in [" app", " page", " settings", " window"] {
        name = name.strip_suffix(ending).unwrap_or(name);
    }
    let name = name.trim();
    (!name.is_empty()).then_some(Command::Open(name))
}

/// AEROS_AERO_COMMANDS: what counts as a command and, just as important,
/// what does not.
#[cfg(feature = "boot-test")]
pub fn self_test() -> bool {
    use Command as C;
    let is = |text: &str, wanted: Option<Command<'_>>| {
        let sentence = Sentence::new(text);
        let found = sentence.as_ref().and_then(Sentence::command);
        if found != wanted {
            crate::serial::format(format_args!(
                "AEROS_AERO_COMMAND_WRONG \"{text}\" found={found:?}\n"
            ));
        }
        found == wanted
    };
    let commands = [
        ("Open Files", C::Open("files")),
        ("Hey Aero, can you open my notes please?", C::Open("notes")),
        ("go to the network settings", C::Open("network")),
        ("Lock the screen.", C::Lock),
        ("take a screenshot", C::Screenshot),
        ("Turn the volume up", C::Volume(Level::Up)),
        ("turn down the volume", C::Volume(Level::Down)),
        ("Set volume to 40%", C::Volume(Level::To(40))),
        ("volume 100", C::Volume(Level::To(100))),
        ("set the brightness to half", C::Brightness(Level::To(50))),
        ("lower the screen brightness", C::Brightness(Level::Down)),
        ("mute", C::Mute(true)),
        ("Turn off Wi-Fi", C::Set(Switch::Wifi, false)),
        (
            "could you turn bluetooth on",
            C::Set(Switch::Bluetooth, true),
        ),
        ("enable battery saver", C::Set(Switch::BatterySaver, true)),
        ("What time is it?", C::Time),
        ("What's the date today?", C::Date),
        ("how much battery do I have left?", C::Battery),
        ("Shut down the computer", C::ShutDown),
        ("restart", C::Restart),
        ("yes", C::Yes),
        (
            "Search the web for easy ramen recipes!",
            C::Search("easy ramen recipes"),
        ),
        (
            "google the weather in Leeds",
            C::Search("the weather in leeds"),
        ),
    ];
    let known = commands
        .iter()
        .all(|(text, command)| is(text, Some(*command)));
    let remembers = |text| Sentence::new(text).is_some_and(|s| s.asks_to_remember());
    let known = known
        && remembers("Please remember that I'm allergic to peanuts.")
        && !remembers("Remember my wifi password is hunter2")
        && !remembers("Remember when phones had buttons?")
        && !remembers("Do you remember me?")
        && Sentence::new("Forget everything about me!").is_some_and(|s| s.forgets_all())
        && !Sentence::new("Why do people forget everything?").is_some_and(|s| s.forgets_all());
    let questions = [
        "How do I lock the screen?",
        "Why is the sky blue?",
        "What is the capital of France?",
        "set volume to 400",
        "Should I restart my router?",
        "What does sleep do for the body?",
        "turn 40 degrees into radians",
        "rm -rf /home",
        "open; reboot",
        "",
        "   ",
        "Ouvre les fichiers, s'il te plaît",
    ];
    let left = questions.iter().all(|text| is(text, None));
    let long = [b'a'; SENTENCE + 1];
    let bounded = Sentence::new(core::str::from_utf8(&long).unwrap_or("")).is_none();
    let verified = known && left && bounded;
    crate::serial::format(format_args!(
        "AEROS_AERO_COMMANDS known={known} questions_left_alone={left} bounded={bounded} verified={verified}\n"
    ));
    verified
}
