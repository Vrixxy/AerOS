//! Everything a click, a key or a drag can ask for. The interface does what concerns only
//! itself (see [`crate::state::State::apply`]); the rest is the host's to carry out.
use alloc::string::String;

use crate::geom::Point;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u32);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub u32);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolderId(pub u32);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceId(pub u32);
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A command of the menus, by its id in [`crate::data::COMMANDS`].
    Run(&'static str),
    Tab(TabId, TabDo),
    Group(GroupId, GroupDo),
    Folder(FolderId, FolderDo),
    Space(SpaceId, SpaceDo),
    Entry(List, EntryId, EntryDo),
    /// A button that belongs to a whole list or page.
    Page(List, PageDo),
    Setting(&'static str, Change),
    Settings(crate::settings::Page),
    /// Opens or closes one group of a page that folds.
    Unfold(&'static str),
    Show(Panel),
    Hide(Panel),
    Menu(Menu),
    Field(Field, Edit),
    Answer(Ask, Reply),
    Home(HomeDo),
    Peek(PeekDo),
    Split(SplitDo),
    Player(PlayerDo),
    Welcome(WelcomeDo),
    Assistant(AssistantDo),
    Dev(DevDo),
    Theme(ThemeDo),
    Choose(Choosing, u16),
    Open(String),
    Drag(Drag, Dragged),
    /// The pointer went down on nothing in particular: closes menus and popovers.
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabDo {
    Select,
    Pick,
    Close,
    CloseOthers,
    CloseAbove,
    CloseBelow,
    Pin,
    PinAsRow,
    Unpin,
    DeletePin,
    ShowAsRow,
    ShowAsSquare,
    GoHome,
    Rehome,
    KeepEverywhere,
    KeepHere,
    Mute,
    Sleep,
    Rename,
    ChangeLetter,
    Duplicate,
    Bookmark,
    AddToNewTabs,
    SiteInformation,
    CopyAddress,
    CopyMarkdown,
    CopyClean,
    Share,
    OpenInSidePanel,
    OpenInSmallWindow,
    MoveToNewWindow,
    OpenInSplit,
    LeaveSplit,
    SeparateSplit,
    SwapSplit,
    NewGroup,
    MoveTo(GroupId),
    LeaveGroup,
    SendTo(SpaceId),
    NewFolder,
    PutIn(FolderId),
    LeaveFolder,
    AlwaysOpenHere,
    Reopen,
    Menu,
    TryAgain,
    BringHere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupDo {
    Fold,
    Rename,
    Colour(u8),
    NewTab,
    Ungroup,
    Close,
    Menu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderDo {
    Fold,
    Rename,
    Colour(u8),
    NewInside,
    NewLiveInside,
    Refresh,
    Delete,
    DeleteWithPins,
    Menu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceDo {
    Go,
    Menu,
    Rename,
    Icon(u8),
    Colour(u8),
    Gradient(u8),
    Strength(u8),
    Angle(u16),
    Grain,
    Default,
    Shared,
    Delete,
    NewWindow,
    Look,
}

/// Lists whose rows are the host's own things.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum List {
    History,
    Downloads,
    Bookmarks,
    BookmarksBar,
    Archive,
    Hidden,
    Passwords,
    Cards,
    Extensions,
    Suggestions,
    Sources,
    Profiles,
    SharedSignIns,
    Routes,
    AppSites,
    Paused,
    Filters,
    UserScripts,
    SiteStyles,
    Accounts,
    Blocked,
    BackHistory,
    ForwardHistory,
    Launcher,
    Switcher,
    NewTabs,
    Feed,
    Recordings,
    Links,
    DevTools,
    Keywords,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryDo {
    Open,
    OpenBehind,
    Remove,
    Reveal,
    Copy,
    Edit,
    Pause,
    Resume,
    Retry,
    Fold,
    Toggle,
    Menu,
    Pin,
    Reload,
    Options,
    Keep,
    Restore,
    Show,
    Rename,
    Update,
    Stop,
    Move,
    Drill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageDo {
    Clear,
    Add,
    Import,
    Export,
    Back,
    Done,
    NewFolder,
    OpenAll,
    RestoreAll,
    Refresh,
    Sort,
    Span(u8),
    Undo,
    ShowAll,
    Save,
    Cancel,
    Store,
    Folder,
    Manage,
    Update,
    Lock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Toggle,
    Tick(u8),
    Pick(u8),
    Press(u8),
    /// Along a slider, in thousandths.
    Slide(u16),
    Step(i8),
    More,
    Reset,
    Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Panel {
    Settings,
    History,
    Downloads,
    Bookmarks,
    Archive,
    Passwords,
    Hidden,
    Welcome,
    WhatsNew,
    ReleaseNotes,
    About,
    Import,
    Omnibox,
    Find,
    Launcher,
    Switcher,
    SiteCard,
    SpacesSpread,
    SidePanel,
    Assistant,
    NewSpace,
    SpaceLook,
    PeekMission,
    Peek,
    SiteStyle,
    ExtensionMenu,
    LinkChooser,
    SpreadBookmarks,
    SpreadDownloads,
    SpreadSettings,
    SpreadHistory,
    SpreadArchive,
    UpdateNotice,
    OtherSpaces,
    BookmarkEditor,
    TileEditor,
    FloatingSidebar,
    BookmarksMenu,
    BackHistory,
    ForwardHistory,
}

/// Which list of commands is up beside the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Tab(TabId),
    Group(GroupId),
    Folder(FolderId),
    Space(SpaceId),
    Setting(&'static str),
    More(List, EntryId),
    BookmarksMore,
    Profile,
    Popups(TabId),
    Translation(TabId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Field {
    Address,
    Find,
    Launcher,
    Settings,
    History,
    Downloads,
    Bookmarks,
    Archive,
    Passwords,
    Shortcuts,
    SpaceName,
    GroupName,
    FolderName,
    TabName,
    TileName,
    TileAddress,
    BookmarkName,
    BookmarkAddress,
    Email,
    Assistant,
    PanelAddress,
    SiteStyle,
    PairingCode,
    ProxyHost,
    ProxyPort,
    ProxyUser,
    ProxyPassword,
    ExtensionLink,
    ExtensionSite,
    RouteSite,
    PausedSite,
    FilterList,
    MyFilters,
    ApiKey,
    Model,
    SharedSignIns,
    UserName,
    Password,
    ProfileName,
    KeywordName,
    KeywordAddress,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Focus,
    /// Picks all that is typed: what comes next replaces it.
    All,
    Type(String),
    Backspace,
    Clear,
    Submit,
    Reveal,
}

/// The questions a page, a site or an agent can put.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Capture,
    Screen,
    SavePassword,
    SaveCard,
    TypedPassword,
    FillCard,
    Agent,
    Extension,
    Captive,
    Blocked,
    Translate,
    MergeSplit,
    TabOffer,
    Store,
    ApplePairing,
    Copied,
    Quit,
    Join,
    HomePage,
    OpenApp,
    Notifications,
    Location,
    Dialog,
    Memory,
    IPhone,
    OfferPasswords,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    Always,
    Never,
    Dismiss,
    Pick(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeDo {
    AddTile,
    Tile(EntryId),
    EditTile(EntryId),
    RemoveTile(EntryId),
    SaveTile,
    CancelTile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeekDo {
    Close,
    OpenAsTab,
    KeepBeside,
    Mission,
    Front(TabId),
    Remove(TabId),
    CloseAll,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDo {
    Focus(TabId),
    Swap,
    Separate,
    Close(TabId),
    Even,
    Rows,
    Add,
    Expand(TabId),
    Back(TabId),
    Forward(TabId),
    Reload(TabId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerDo {
    Toggle(TabId),
    PutAway(TabId),
    Show(TabId),
    MusicToggle,
    MusicNext,
    MusicPrevious,
    MusicPutAway,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WelcomeDo {
    Next,
    Back,
    Skip,
    Finish,
    Bring,
    Sidebar(bool),
    Glyphs(bool),
    LikeArc,
    MakeDefault,
    FromFile,
    Choice(u8),
    Source(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssistantDo {
    Agree,
    Send,
    Close,
    Provider(u8),
    ForgetKeys,
    SaveKey,
    SignIn,
    Install,
    Remove,
    LookAgain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevDo {
    Inspector,
    Reload,
    Cache,
    Off,
    CopyAddress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeDo {
    Family(u8),
    Solid(u8),
    Preset(u8),
    Intensity(u16),
    Angle(u16),
    Clarity(u16),
    ChooseImage,
    RemoveImage,
    Upper(bool),
    FieldSize(u8),
    BehindTabs,
    ReaderLook(u8),
}

/// A pick in a form that isn't a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choosing {
    SpaceIcon,
    SpaceShared,
    Proxy,
    ImportSource,
    ImportPart,
    RunsOn,
    LinkSpace,
    LinkAlways,
    RouteSpace,
    Markdown,
    Beta,
}

/// Things that can be held and moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drag {
    Tab(TabId),
    Group(GroupId),
    Folder(FolderId),
    Space(SpaceId),
    Bookmark(EntryId),
    Tile(EntryId),
    SidebarEdge,
    SidePanelEdge,
    SplitEdge,
    Slider(&'static str),
    Window,
    StyleCorner,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dragged {
    /// How far from where it was picked up, in pixels.
    pub by: Point,
    pub at: Point,
    /// How far along what is held the pointer is, in thousandths.
    pub along: u16,
    pub over: bool,
}
