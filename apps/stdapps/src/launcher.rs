//! System Manager: the LittleDOʳS home screen (formerly the Launcher).
//!
//! System Manager 2.0: Home and Apps (icon grid, 4 x 2 or compact 4 x 3),
//! Games (title art and icons), Recent, System and the dense **List** with
//! categories, search and file names. The four themes share one layout.
//! Drawing is in `home.rs` on the design tokens of `skin.rs`; optional title
//! art in `art.rs`; the screen protection in `saver.rs`.
//!
//! Under the home lifecycle (`HOME=/bin/launcher.xap`, lifecycle 1.0) the
//! System Manager saves its view in Core RAM (STATE_SAVE), records a
//! structured EXEC request and exits; the Core runs the app and starts the
//! System Manager again, which restores the view from FRAME even on a
//! read-only root and reports a child that failed. The Command tile then
//! leaves for the IME command editor (CONSOLE) instead of sending Shell
//! text, and Ctrl+N leaves for the Native Shell.
//!
//! Without the lifecycle, launching uses the existing console contract: the selected app is
//! written to the app's output as `RUN /bin/NAME.xap` and the System Manager
//! finishes normally. Installed in the local-console editor slot
//! (`/bin/editor.xap`), the Core executes that line as a Shell command and
//! starts the System Manager again after the child exits; the view, the
//! selection (and with it the page), favorites and the recent list come back
//! from [`STATE_PATH`] when the root is writable. As an ordinary child
//! (`RUN /bin/launcher.xap`) the line is only printed: the Core offers no
//! app-to-app launch ABI (see CORE-REQUIREMENTS.md). Nothing stays resident.
//!
//! SD apps (APP-15): with a mounted card, `/sd/bin/NAME.xap` (and its
//! `NAME.xai`) is listed beside the internal apps. The Core runs such a
//! path as an ordinary RAM capsule (`/sd/apps` is reserved for sealed LDP1
//! packages, `/sd/stage` and `/sd/data` are refused for RUN). An SD app
//! never takes a catalog identity, never shadows an internal app of the
//! same name (the internal one wins) and is listed only when its LDM1
//! header names an app for this ABI; the Core validates it again at start.
//! Without a card nothing on SD is read and the internal apps are unchanged.
pub mod art;
mod home;
pub mod manifest;
pub mod saver;
pub mod skin;
mod sound;

use crate::icons::Icon;
use art::{Art, News};
use skin::{Face, Glyph, Look};
use saver::{Kind, Saver};
use crate::jobs::{CHUNK, Job, Progress};
use crate::sys::{Info, System};
use crate::text::{Buf, extension};
use crate::{App, Damage, Effect};
use crate::strings;
use crate::ui::{self, Common, Ctx, Key, Lang, LineEdit, ListState};
use littledors_gui::render::{PixelBuffer, Rect};
use manifest::{IconRef, Manifest, Sidecar};

pub const VERSION: &str = "2.0.0-rc.1";
/// Apps in the list. An index fits in a byte.
pub const MAX_APPS: usize = 128;
/// View, selections, favorites and recent apps (one small text file).
pub const STATE_PATH: &str = "/etc/sysmgr.cfg";
pub const RECENT: usize = 5;
pub const FAVORITES: usize = 8;
/// SD apps live here, mirroring /bin.
pub const SD_BIN: &str = "/sd/bin";
/// Grid capacity: every app plus the built-in System tiles.
const TILES: usize = MAX_APPS + 3;
/// Rows of the List view.
pub const LIST_ROWS: usize = 9;
/// Minutes without a key before the saver and before the black screen.
pub const IDLE: [u8; 6] = [0, 1, 2, 5, 10, 30];
pub const BLACK: [u8; 6] = [0, 5, 10, 20, 30, 60];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    All,
    Recent,
    System,
    Tools,
    Office,
    Media,
    Games,
    Other,
}

const TABS: [Category; 8] = [
    Category::All,
    Category::Recent,
    Category::System,
    Category::Tools,
    Category::Office,
    Category::Media,
    Category::Games,
    Category::Other,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Home,
    Apps,
    Recent,
    System,
    /// The original Launcher list (categories, search, file names).
    List,
    /// Last, so that F1..F5 keep their views; F6 opens it.
    Games,
}

impl View {
    pub const ALL: [Self; 6] = [Self::Home, Self::Apps, Self::Recent, Self::System, Self::List, Self::Games];

    const fn key(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Apps => "apps",
            Self::Recent => "recent",
            Self::System => "system",
            Self::List => "list",
            Self::Games => "games",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == s)
    }

    const fn label(self) -> S {
        match self {
            Self::Home => S::Home,
            Self::Apps => S::AppsView,
            Self::Recent => S::Recent,
            Self::System => S::System,
            Self::List => S::List,
            Self::Games => S::Games,
        }
    }
}

strings! {
    enum S {
        // Not "LittleDOʳS": U+02B3 is absent from the shipped Unifont-JP LDF1 faces.
        Title => ["System Manager", "システムマネージャ", "Quản lý hệ thống"],
        Run => ["Run", "起動", "Chạy"],
        Open => ["Open", "開く", "Mở"],
        Select => ["OK", "決定", "Chọn"],
        Category => ["Group", "分類", "Nhóm"],
        Fav => ["Fav", "登録", "Thích"],
        AddFav => ["Add favorite", "お気に入り登録", "Thêm yêu thích"],
        Unfav => ["Remove favorite", "お気に入り解除", "Bỏ yêu thích"],
        Info => ["Info", "詳細", "Tin"],
        ViewKey => ["View", "表示", "Xem"],
        Back => ["Back", "戻る", "Lùi"],
        Change => ["Change", "変更", "Đổi"],
        Cancel => ["Cancel", "取消", "Hủy"],
        Clear => ["Clear", "消去", "Xóa"],
        Preview => ["Preview", "試写", "Xem thử"],
        Home => ["Home", "ホーム", "Chính"],
        AppsView => ["Apps", "アプリ", "Ứng dụng"],
        List => ["List", "一覧", "Liệt kê"],
        All => ["All", "全て", "Tất cả"],
        Recent => ["Recent", "最近", "Gần đây"],
        System => ["System", "システム", "Hệ thống"],
        Tools => ["Tools", "ツール", "Công cụ"],
        Office => ["Office", "文書", "Văn phòng"],
        Media => ["Media", "メディア", "Đa phương tiện"],
        Games => ["Games", "ゲーム", "Trò chơi"],
        Other => ["Other", "その他", "Khác"],
        Apps => ["apps", "件", "ứng dụng"],
        Storage => ["Root", "ルート", "Gốc"],
        Writable => ["Writable", "書込み可", "Ghi được"],
        SdCard => ["SD card", "SDカード", "Thẻ SD"],
        SdNone => ["None", "なし", "Không có"],
        SdPresent => ["mounted", "マウント済", "đã gắn"],
        Internal => ["Internal Flash", "内蔵Flash", "Flash trong"],
        NoBin => ["/bin could not be read", "/bin を読めません", "Không đọc được /bin"],
        Saving => ["Saving…", "保存中…", "Đang lưu…"],
        NoApps => ["No apps in this view", "この表示にアプリはありません", "Không có ứng dụng"],
        NoDesc => ["No description", "説明なし", "Không có mô tả"],
        Missing => ["A file the app needs is missing", "アプリに必要なファイルがありません", "Thiếu tệp ứng dụng cần"],
        FavFull => ["Favorites are full", "お気に入りが一杯です", "Danh sách yêu thích đã đầy"],
        NotFound => ["App not found", "アプリが見つかりません", "Không tìm thấy ứng dụng"],
        StartFailed => ["App could not start", "アプリを起動できません", "Không thể khởi động ứng dụng"],
        TooDeep => ["Too many nested apps", "起動の入れ子が上限です", "Quá nhiều ứng dụng lồng nhau"],
        AppError => ["App ended with an error", "アプリが異常終了しました", "Ứng dụng kết thúc do lỗi"],
        Command => ["Command", "コマンド", "Lệnh"],
        CommandDesc => ["Run one Shell command line", "Shellコマンドを1行実行", "Chạy một dòng lệnh Shell"],
        Status => ["Status", "システム状態", "Trạng thái"],
        StatusShort => ["Status", "状態", "Thông tin"],
        // System Manager's own page; `settings.xap` (if installed) is separate.
        Settings => ["Preferences", "環境設定", "Tùy chọn"],
        SettingsShort => ["Prefs", "環境設定", "Tùy chọn"],
        SettingsDesc => ["Theme, layout, screen protection", "テーマ・配置・画面保護・言語", "Giao diện, bố cục, bảo vệ màn"],
        Language => ["Language", "言語", "Ngôn ngữ"],
        Theme => ["Theme", "テーマ", "Giao diện"],
        ThemeDark => ["Dark", "ダーク", "Tối"],
        ThemeLight => ["Light", "ライト", "Sáng"],
        ThemeRetro => ["Retro", "レトロ", "Cổ điển"],
        ThemeMono => ["Mono / e-paper", "モノクロ・電子ペーパー", "Đơn sắc / e-paper"],
        Grid => ["Icon grid", "アイコン配置", "Lưới biểu tượng"],
        Standard => ["Standard", "標準", "Chuẩn"],
        Compact => ["Compact", "コンパクト", "Gọn"],
        Order => ["App order", "並び順", "Thứ tự"],
        OrderUsual => ["Default", "既定", "Mặc định"],
        OrderName => ["Name", "名前", "Tên"],
        OrderGroup => ["Group", "分類", "Nhóm"],
        StartView => ["Start view", "起動画面", "Màn hình đầu"],
        ClearFav => ["Clear favorites", "お気に入りを消去", "Xóa mục yêu thích"],
        Sounds => ["System sounds", "システム音", "Âm hệ thống"],
        Brightness => ["Brightness", "明るさ", "Độ sáng"],
        Protection => ["Screen protection", "画面保護", "Bảo vệ màn hình"],
        SaverKind => ["Screensaver", "スクリーンセーバー", "Kiểu"],
        SaverAfter => ["Start after", "開始まで", "Bắt đầu sau"],
        BlackAfter => ["Black screen after", "黒画面まで", "Màn đen sau"],
        Motion => ["Motion", "動作", "Chuyển động"],
        Eco => ["Eco", "エコ", "Tiết kiệm"],
        Showcase => ["Showcase", "展示", "Trình diễn"],
        Dimming => ["Backlight dimming", "バックライト減光", "Giảm đèn nền"],
        PanelOff => ["Display off", "画面OFF", "Tắt màn hình"],
        SaverStars => ["Starfield", "星空", "Bầu sao"],
        SaverLogo => ["Logo", "ロゴ", "Logo"],
        SaverPlasma => ["Plasma", "プラズマ", "Plasma"],
        SaverAurora => ["Aurora", "オーロラ", "Cực quang"],
        SaverOrbit => ["Orbit", "軌道", "Quỹ đạo"],
        SaverClock => ["Uptime clock", "稼働時計", "Đồng hồ chạy"],
        SaverBlack => ["Black", "黒画面", "Màn đen"],
        Minutes => [" min", "分", " phút"],
        On => ["On", "オン", "Bật"],
        Off => ["Off", "オフ", "Tắt"],
        SessionOnly => ["Read-only: not saved", "読み取り専用: 保存不可", "Chỉ đọc: không lưu"],
        CheckCard => ["SD locked: run chkdsk /f on a PC", "SDに書けません: PCで chkdsk /f", "SD bị khóa: chkdsk /f trên PC"],
        SdLocked => ["Check on a PC", "PCで検査", "Kiểm tra (PC)"],
        Save => ["Save", "保存", "Lưu"],
        StatusDesc => ["OS, memory, storage, clock", "OS・メモリ・記憶装置・時計", "HĐH, bộ nhớ, lưu trữ, giờ"],
        VersionNone => ["version not reported", "版数の取得手段なし", "không báo phiên bản"],
        Version => ["Version", "版", "Phiên bản"],
        Location => ["File", "ファイル", "Tệp"],
        Size => ["Size", "サイズ", "Kích thước"],
        StoredOn => ["Stored on", "保存先", "Lưu tại"],
        Clock => ["Clock", "時計", "Giờ"],
        UptimeLong => ["Uptime", "稼働時間", "Đã chạy"],
        Battery => ["Battery", "電池", "Pin"],
        SecOs => ["OS", "OS", "HĐH"],
        SecDevice => ["Device", "装置", "Thiết bị"],
        SecMemory => ["Memory", "メモリ", "Bộ nhớ"],
        SecStorage => ["Storage", "記憶装置", "Lưu trữ"],
        SecPower => ["Power/Clock", "電源・時計", "Nguồn/Giờ"],
        Unavailable => ["Unavailable", "利用不可", "Không có"],
        Flash => ["Flash", "Flash", "Flash"],
        Free => ["free", "空き", "trống"],
    }
}

fn tab_label(c: Category) -> S {
    match c {
        Category::All => S::All,
        Category::Recent => S::Recent,
        Category::System => S::System,
        Category::Tools => S::Tools,
        Category::Office => S::Office,
        Category::Media => S::Media,
        Category::Games => S::Games,
        Category::Other => S::Other,
    }
}

/// A known application. Apps that are not installed are never shown.
pub struct Known {
    pub file: &'static str,
    pub category: Category,
    /// Formal name: en, ja, vi (description panel, list view).
    pub names: [&'static str; 3],
    /// Grid label: en, ja, vi. Fits one 80 px cell in the 8x16 face.
    pub short: [&'static str; 3],
    pub desc: [&'static str; 3],
    pub icon: Icon,
    /// Shown on Home before any favorite is chosen.
    pub primary: bool,
}

#[allow(clippy::too_many_arguments)]
const fn known(file: &'static str, category: Category, names: [&'static str; 3], short: [&'static str; 3], desc: [&'static str; 3], icon: Icon, primary: bool) -> Known {
    Known { file, category, names, short, desc, icon, primary }
}

pub const CATALOG: &[Known] = &[
    known("files.xap", Category::System, ["File Manager", "ファイル管理", "Quản lý tệp"], ["Files", "ファイル", "Tệp"],
        ["Browse, copy and manage files", "ファイルの閲覧・複写・管理", "Duyệt, chép và quản lý tệp"], Icon::Files, true),
    known("settings.xap", Category::System, ["Settings", "設定", "Cài đặt"], ["Settings", "設定", "Cài đặt"],
        ["System preferences", "システムの設定", "Thiết lập hệ thống"], Icon::Settings, false),
    known("mem.xap", Category::System, ["Memory Info", "メモリ情報", "Thông tin bộ nhớ"], ["Memory", "メモリ", "Bộ nhớ"],
        ["Memory and module inventory", "メモリとモジュールの状況", "Bộ nhớ và mô-đun"], Icon::Memory, false),
    known("calc.xap", Category::Tools, ["Calculator", "関数電卓", "Máy tính"], ["Calc", "電卓", "Máy tính"],
        ["Scientific, graphing, programmer", "関数・グラフ・プログラマ電卓", "Khoa học, đồ thị, lập trình"], Icon::Calc, true),
    known("littwren.xap", Category::Tools, ["Littwren", "Littwren", "Littwren"], ["Littwren", "Littwren", "Littwren"],
        ["Wren scripts and LWC apps", "WrenスクリプトとLWCアプリ", "Wren và ứng dụng LWC"], Icon::Littwren, true),
    known("hello.xap", Category::Tools, ["Hello", "Hello", "Hello"], ["Hello", "Hello", "Hello"],
        ["Minimal sample application", "最小のサンプルアプリ", "Ứng dụng mẫu tối giản"], Icon::Hello, false),
    known("edit.xap", Category::Office, ["Text Editor", "テキストエディタ", "Soạn thảo văn bản"], ["Editor", "エディタ", "Soạn thảo"],
        ["Edit text files", "テキストファイルの編集", "Soạn thảo tệp văn bản"], Icon::Editor, true),
    known("notes.xap", Category::Office, ["Notes", "メモ", "Ghi chú"], ["Notes", "メモ", "Ghi chú"],
        ["Quick notes", "手早くメモ", "Ghi chú nhanh"], Icon::Notes, true),
    known("sheet.xap", Category::Office, ["Pocket Sheet", "表計算", "Bảng tính"], ["Sheet", "表計算", "Bảng tính"],
        ["Pocket spreadsheet", "ポケット表計算", "Bảng tính bỏ túi"], Icon::Sheet, true),
    known("organizer.xap", Category::Office, ["Organizer", "オーガナイザ", "Sổ tay"], ["Organizer", "予定", "Sổ tay"],
        ["Calendar, to-do, contacts", "カレンダー・やること・連絡先", "Lịch, việc cần làm, danh bạ"], Icon::Generic, false),
    known("megademo.xap", Category::Media, ["MEGADEMO", "MEGADEMO", "MEGADEMO"], ["MEGADEMO", "MEGADEMO", "MEGADEMO"],
        ["Audio-visual demo", "映像と音のデモ", "Demo hình và âm thanh"], Icon::Media, false),
    known("gfxdemo.xap", Category::Media, ["Graphics Demo", "グラフィックデモ", "Demo đồ họa"], ["Graphics", "描画デモ", "Đồ họa"],
        ["Graphics capability demo", "グラフィック機能のデモ", "Demo khả năng đồ họa"], Icon::Graphics, false),
    known("border.xap", Category::Games, ["Border Guard", "Border Guard", "Border Guard"], ["Border", "Border", "Border"],
        ["Arcade game", "アーケードゲーム", "Trò chơi arcade"], Icon::Game, false),
];

/// Files that are not user applications.
const HIDDEN: &[&str] = &["editor.xap", "launcher.xap", "shell.xap"];

#[derive(Clone, Copy)]
struct Entry {
    file: Buf<48>,
    /// Found in [SD_BIN] rather than /bin.
    sd: bool,
    category: Category,
    known: Option<u8>,
    /// Where its sidecar starts in the pool.
    manifest: Option<u16>,
    /// Seen in the directory: the app itself, its sidecar, its title art.
    xap: bool,
    xai: bool,
    art: bool,
}

/// Colour icons for apps whose own sidecar has only a 1bpp icon.
static COLOURED: &[(&str, Glyph)] = &[
    ("ltracker.xap", Glyph::Tracker),
    ("lmath.xap", Glyph::Math),
    ("lpaint.xap", Glyph::Paint),
    ("organizer.xap", Glyph::Organizer),
    ("gfxdemo.xap", Glyph::Graphics),
    ("megademo.xap", Glyph::Demo),
];

/// Choices of the Settings page that only System Manager uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Set {
    /// Never `Mono`: that is the shared `theme=mono`.
    pub look: Look,
    pub compact: bool,
    /// 0 usual, 1 by name, 2 by category.
    pub order: u8,
    pub saver: Kind,
    /// Indices into [IDLE] and [BLACK].
    pub idle: u8,
    pub black: u8,
    /// 0 Eco, 1 Standard, 2 Showcase.
    pub level: u8,
    pub sound: bool,
}

impl Set {
    pub const DEFAULT: Self = Self { look: Look::Dark, compact: false, order: 0, saver: Kind::Stars, idle: 3, black: 2, level: 0, sound: false };
}

const LOOKS: [(&str, Look); 3] = [("dark", Look::Dark), ("light", Look::Light), ("retro", Look::Retro)];
const ORDERS: [&str; 3] = ["usual", "name", "group"];
const LEVELS: [&str; 3] = ["eco", "standard", "showcase"];
const SAVERS: [&str; 7] = ["stars", "logo", "plasma", "aurora", "orbit", "clock", "black"];

/// Screen protection: what is on screen, and since when no key came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sleep {
    Awake,
    /// The saver, started by the timer (`false`) or as a preview.
    Saver(bool),
    Black,
}

struct Guard {
    state: Sleep,
    last_key: u64,
}

impl Guard {
    fn asleep(&self) -> bool {
        self.state != Sleep::Awake
    }
}

/// One grid cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tile {
    App(u8),
    Command,
    Status,
    Settings,
}

/// A page over the current view.
enum Overlay {
    Status,
    Command(LineEdit<120>),
    Settings(Settings),
    Detail(Detail),
}

/// Everything known about one app, and its two buttons.
struct Detail {
    app: u8,
    size: Option<u32>,
    /// The favorite button has the focus instead of Run.
    favorite: bool,
}

/// APP-8 Settings page state. Changes apply live; Esc restores `before`.
#[derive(Clone, Copy)]
struct Settings {
    sel: u8,
    /// Selected row of the screen protection page, when it is open.
    guard: Option<u8>,
    clear_favorites: bool,
    before: (Option<Lang>, Option<bool>, Option<View>, Set),
    /// Language and mono on screen when the page opened (Esc goes back).
    shown: (Lang, bool),
}

pub struct Launcher {
    apps: [Option<Entry>; MAX_APPS],
    count: usize,
    /// The sidecars, one after the other ([Sidecar::pack]).
    manifests: [u8; manifest::POOL],
    manifests_len: usize,
    view: View,
    grid: [Tile; TILES],
    grid_len: usize,
    /// Selected tile per grid view (the List entry is unused).
    sel: [usize; 6],
    /// Selections restored from STATE_PATH, resolved when a view is built.
    want: [Buf<48>; 6],
    favorites: [Buf<48>; FAVORITES],
    overlay: Option<Overlay>,
    message: Option<S>,
    // ---- List view (the original Launcher) ----
    tab: usize,
    /// Indices into `apps` for the current tab and search.
    list_view: [u8; MAX_APPS],
    list: ListState,
    search: Buf<24>,
    recent: [Buf<48>; RECENT],
    // ---- System state: only what the OS reports ----
    info: Info,
    /// Settings can be kept.
    writable: bool,
    root_writable: bool,
    /// They are kept on the card.
    on_card: bool,
    /// The card takes no writes: it was left in the middle of one.
    locked: bool,
    /// `prefs::sum` of the settings as kept, and as the running job keeps them.
    kept: u32,
    synced: bool,
    keeping: u32,
    /// When to keep a change that is not urgent (0: none waits).
    due: u64,
    sd: Option<bool>,
    /// SD apps listed, and SD files left out: invalid header or ABI, or a
    /// name an internal app already has.
    sd_apps: u8,
    sd_rejected: u8,
    sd_shadowed: u8,
    now_ms: u64,
    clock: Option<crate::sys::WallClock>,
    battery: Option<u8>,
    error: bool,
    job: Option<Job>,
    exit_after_job: bool,
    lang: Lang,
    /// Theme the shell last drew with (`ui_prefs` reports a change from it).
    mono_seen: bool,
    /// APP-8 preferences from `/etc/sysmgr.cfg` or the Settings page.
    pref_lang: Option<Lang>,
    pref_mono: Option<bool>,
    start_view: Option<View>,
    /// What the shell should show (language, mono): set from the file or a
    /// Settings change, restored on Esc. `None` = follow the shell.
    shown: Option<(Lang, bool)>,
    /// Running under the home lifecycle (lifecycle 1.0 FRAME answered).
    lifecycle: bool,
    /// A key arrived: the selection on screen is the user's own.
    touched: bool,
    /// The selected app left with its card: `want` still names it, and Enter
    /// must not start the neighbour that took its place on screen.
    lost: bool,
    /// Entries of `apps` in use; those from `count` on are not shown yet.
    seen: usize,
    walk: Walk,
    set: Set,
    /// `set` as the saved state had it: a value that went back to its
    /// default must still be written over it.
    stored: Set,
    art: Art,
    /// Something may have changed what art the screen wants.
    art_due: bool,
    guard: Guard,
    saver: Saver,
    sound: sound::Sound,
}

/// How long one STEP reads the card. The keys wait for it; the picture does
/// not, it comes first ([System::drawing]).
const WALK_MS: u64 = 40;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Names,
    Headers,
    Sidecars,
    Done,
}

/// Where the reading of a program folder is.
#[derive(Clone, Copy)]
struct Walk {
    step: Step,
    at: u16,
    kept: u16,
}

impl Walk {
    const START: Self = Self { step: Step::Names, at: 0, kept: 0 };
    const DONE: Self = Self { step: Step::Done, at: 0, kept: 0 };
}

impl Default for Launcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Launcher {
    pub const fn new() -> Self {
        Self {
            apps: [None; MAX_APPS],
            count: 0,
            manifests: [0; manifest::POOL],
            manifests_len: 0,
            view: View::Home,
            grid: [Tile::Status; TILES],
            grid_len: 0,
            sel: [0; 6],
            want: [Buf::new(); 6],
            favorites: [Buf::new(); FAVORITES],
            overlay: None,
            message: None,
            tab: 0,
            list_view: [0; MAX_APPS],
            list: ListState { len: 0, sel: 0, top: 0 },
            search: Buf::new(),
            recent: [Buf::new(); RECENT],
            info: Info { board: "", version: None, profile: None, arena_free: None, arena_total: None, abi: None, lifecycle: None, device: "", psram_free: None, psram_total: None, psram_profile: None, psram_errors: 0 },
            writable: false,
            root_writable: false,
            on_card: false,
            locked: false,
            kept: 0,
            synced: false,
            keeping: 0,
            due: 0,
            sd: None,
            sd_apps: 0,
            sd_rejected: 0,
            sd_shadowed: 0,
            now_ms: 0,
            clock: None,
            battery: None,
            error: false,
            job: None,
            exit_after_job: false,
            lang: Lang::En,
            mono_seen: false,
            pref_lang: None,
            pref_mono: None,
            start_view: None,
            shown: None,
            lifecycle: false,
            touched: false,
            lost: false,
            seen: 0,
            walk: Walk::DONE,
            set: Set::DEFAULT,
            stored: Set::DEFAULT,
            art: Art::new(),
            art_due: true,
            guard: Guard { state: Sleep::Awake, last_key: 0 },
            saver: Saver::new(),
            sound: sound::Sound::new(),
        }
    }

    /// Memory for title art, lent once by the shell. Without it every app
    /// shows its built-in or sidecar icon.
    pub fn lend_art(&mut self, pool: &'static mut [u8]) {
        self.art.lend(pool);
    }

    pub fn settings(&self) -> Set {
        self.set
    }

    pub fn sleep(&self) -> Sleep {
        self.guard.state
    }

    /// The one-off message in the description panel (empty if none).
    pub fn message_text(&self, lang: Lang) -> &'static str {
        self.message.map_or("", |m| m.get(lang))
    }

    pub fn view(&self) -> View {
        self.view
    }

    /// The selected tile as saved in STATE_PATH (file name or `@command`).
    pub fn selected_key(&self) -> Buf<48> {
        if self.view == View::List {
            return self.list_selected().map_or(Buf::new(), |e| e.file);
        }
        (self.grid_len > 0).then(|| self.tile_key(self.grid[self.sel[self.view as usize].min(self.grid_len - 1)])).unwrap_or_default()
    }

    /// Page (0-based) of the selection in a grid view.
    pub fn page(&self) -> usize {
        if self.view == View::List { 0 } else { self.sel[self.view as usize] / self.shape().2 }
    }

    /// Where a listed app comes from: Some(true) = SD, Some(false) = /bin.
    pub fn origin(&self, file: &str) -> Option<bool> {
        self.app_index(file).and_then(|i| self.apps[i]).map(|e| e.sd)
    }

    /// SD apps listed, rejected (header/ABI) and shadowed by an internal app.
    pub fn sd_counts(&self) -> (u8, u8, u8) {
        (self.sd_apps, self.sd_rejected, self.sd_shadowed)
    }

    /// Display name of an installed app, as the grid shows it.
    pub fn display_name(&self, file: &str, lang: Lang) -> Option<&str> {
        self.app_index(file).and_then(|i| self.apps[i].as_ref()).map(|e| self.name_of(e, lang))
    }

    /// Right side of the status bar: RTC time or labelled uptime, battery only if reported.
    pub fn status_text(&self, lang: Lang) -> Buf<64> {
        self.status_right(lang)
    }

    /// The Core mounts a card when it answers, which can be after this app
    /// started, and drops a pulled one. Follow that, keeping the selection.
    /// Costs one `stat` a second, and only while the shell calls `tick`.
    fn refresh_sd(&mut self, sys: &mut dyn System) -> bool {
        // An answer such as BUSY says nothing about the card.
        let locked = self.locked;
        self.find_place(sys);
        let Some(sd) = sd_state(sys).filter(|&sd| self.sd != Some(sd)) else {
            if self.locked && !locked {
                self.message = Some(S::CheckCard);
            }
            return self.locked != locked;
        };
        // Before the first key, `want` still names the saved selection, which
        // may be an app of the card that is only now readable.
        // The same holds for an app that left with its card.
        if self.touched && !self.lost {
            self.remember();
        }
        self.sd = Some(sd);
        let all = self.scan(sys);
        if sd && self.on_card && self.job.is_none() && self.due == 0 && crate::prefs::sum(self.state_text(CHUNK).as_str()) == self.kept {
            // The settings came with the card; nothing here is newer.
            let (view, tab, want) = (self.view, self.tab, self.want);
            self.load_state(sys);
            if self.touched {
                (self.view, self.tab, self.want) = (view, tab, want);
            }
        }
        self.relist(all);
        true
    }

    /// The rest of a long card has been read: show its apps.
    fn card_read(&mut self, sys: &mut dyn System) {
        if self.touched && !self.lost {
            self.remember();
        }
        self.art_due = true;
        self.art.reset(sys);
        self.relist(true);
    }

    /// The list of apps changed. `all`: no more of them are being read, so
    /// an app that is missing is gone.
    fn relist(&mut self, all: bool) {
        if matches!(self.overlay, Some(Overlay::Detail(_))) {
            // The app it describes may be gone or have another index.
            self.overlay = None;
        }
        self.rebuild();
        if !all {
            return;
        }
        let want = self.want[self.view as usize];
        let lost = self.touched && !want.is_empty() && self.selected_key().as_str() != want.as_str();
        if lost {
            self.message = Some(S::NotFound);
        } else if self.lost {
            self.message = None;
        }
        self.lost = lost;
        if self.locked && self.message.is_none() {
            self.message = Some(S::CheckCard);
        }
    }

    /// Where settings go, and whether they can go there now.
    #[inline(never)]
    fn find_place(&mut self, sys: &mut dyn System) {
        self.root_writable = crate::jobs::writable(sys, "/");
        self.on_card = !self.root_writable;
        self.writable = self.root_writable || crate::jobs::writable(sys, crate::jobs::CARD);
        // Only the GENERAL profile writes to cards at all.
        self.locked = self.info.profile == Some("GENERAL") && sys.stat("/sd").is_ok_and(|e| e.dir && e.read_only);
    }

    /// List the apps. The internal ones are complete on return. The Core walks
    /// a directory from its start for each entry, so a full card takes seconds,
    /// and one STEP must end within the 2 s of the watchdog: false = the card's
    /// apps are still being read, [Self::walk] goes on.
    fn scan(&mut self, sys: &mut dyn System) -> bool {
        self.art_due = true;
        self.art.reset(sys);
        (self.count, self.seen, self.manifests_len) = (0, 0, 0);
        (self.sd_apps, self.sd_rejected, self.sd_shadowed) = (0, 0, 0);
        self.walk = Walk::START;
        while !self.walk_one(sys, false) {}
        self.settle();
        self.walk = if self.sd == Some(true) { Walk::START } else { Walk::DONE };
        self.walk.step == Step::Done
    }

    /// Go on with the card for about [WALK_MS]; true once its apps are listed.
    #[inline(never)]
    fn walk(&mut self, sys: &mut dyn System) -> bool {
        let start = sys.now_ms();
        while self.walk.step != Step::Done {
            if self.walk_one(sys, true) {
                self.settle();
            } else if sys.now_ms().saturating_sub(start) >= WALK_MS {
                return false;
            }
        }
        true
    }

    // Frames of their own: the stack of one step does not carry the others'.
    #[inline(never)]
    fn walk_names(&mut self, sys: &mut dyn System, sd: bool, at: usize) {
        match sys.read_name(if sd { SD_BIN } else { "/bin" }, at as u32) {
            Ok(Some(e)) => {
                if !e.dir {
                    self.see(&Buf::format(format_args!("{}", LowerAscii(e.name()))), sd);
                }
            }
            end => {
                // A card without /sd/bin, or one pulled mid-scan, only
                // ends the SD part; /bin is unaffected.
                self.error |= end.is_err() && !sd;
                self.walk = Walk { step: Step::Headers, at: self.count as u16, kept: self.count as u16 };
            }
        }
    }

    /// Keep what has an app; a card's app must not shadow an internal one and
    /// must name an app for this ABI.
    #[inline(never)]
    fn walk_header(&mut self, sys: &mut dyn System, sd: bool, at: usize) {
        let Some(e) = self.apps[at].filter(|e| e.xap) else { return };
        if sd {
            if self.apps[..self.count].iter().flatten().any(|a| a.file.as_str() == e.file.as_str()) {
                self.sd_shadowed = self.sd_shadowed.saturating_add(1);
                return;
            }
            if !app_header(sys, Buf::<64>::format(format_args!("{SD_BIN}/{}", e.file.as_str())).as_str()) {
                self.sd_rejected = self.sd_rejected.saturating_add(1);
                return;
            }
            self.sd_apps += 1;
        }
        self.apps[usize::from(self.walk.kept)] = Some(e);
        self.walk.kept += 1;
    }

    /// One directory entry, app header or sidecar; true after the last.
    /// Until [Self::settle], the new apps are those from `count` to `seen`.
    #[inline(never)]
    fn walk_one(&mut self, sys: &mut dyn System, sd: bool) -> bool {
        let at = usize::from(self.walk.at);
        self.walk.at += 1;
        match self.walk.step {
            Step::Names => self.walk_names(sys, sd, at),
            Step::Headers if at < self.seen => self.walk_header(sys, sd, at),
            Step::Headers => {
                self.seen = usize::from(self.walk.kept);
                self.walk = Walk { step: Step::Sidecars, at: self.count as u16, kept: 0 };
            }
            // Sidecar metadata (`NAME.xai` next to `NAME.xap`) overrides the catalog.
            Step::Sidecars if at < self.seen => {
                if self.apps[at].is_some_and(|e| e.xai) {
                    let left = self.apps[at + 1..self.seen].iter().flatten().filter(|e| e.xai).count();
                    self.load_manifest(sys, at, left);
                }
            }
            Step::Sidecars | Step::Done => {
                self.walk = Walk::DONE;
                return true;
            }
        }
        false
    }

    /// Show what was read, in a stable order: catalog order first, then
    /// internal before SD, then file name.
    fn settle(&mut self) {
        self.count = self.seen;
        let rank = |e: &Entry| e.known.map_or(CATALOG.len(), usize::from);
        let apps = &mut self.apps[..self.count];
        for i in 1..apps.len() {
            let mut j = i;
            while j > 0 {
                let (a, b) = (apps[j - 1].unwrap(), apps[j].unwrap());
                if (rank(&a), a.sd, a.file.as_str()) <= (rank(&b), b.sd, b.file.as_str()) {
                    break;
                }
                apps.swap(j - 1, j);
                j -= 1;
            }
        }
    }

    /// One directory entry: `NAME.xap`, or an optional file beside it.
    fn see(&mut self, name: &Buf<48>, sd: bool) {
        let ext = extension(name.as_str());
        if !matches!(ext, "xap" | "xai" | "lda") {
            return;
        }
        let file = Buf::<48>::format(format_args!("{}.xap", &name.as_str()[..name.len() - 4]));
        if HIDDEN.contains(&file.as_str()) {
            return;
        }
        let at = (self.count..self.seen).find(|&i| self.apps[i].is_some_and(|e| e.sd == sd && e.file.as_str() == file.as_str()));
        let at = match at {
            Some(i) => i,
            None if self.seen < MAX_APPS => {
                let known = if sd { None } else { CATALOG.iter().position(|k| k.file == file.as_str()) };
                let category = known.map_or(Category::Other, |k| CATALOG[k].category);
                self.apps[self.seen] = Some(Entry { file, sd, category, known: known.map(|k| k as u8), manifest: None, xap: false, xai: false, art: false });
                self.seen += 1;
                self.seen - 1
            }
            None => return,
        };
        if let Some(e) = self.apps[at].as_mut() {
            match ext {
                "xap" => e.xap = true,
                "xai" => e.xai = true,
                _ => e.art = true,
            }
        }
    }

    /// `left`: how many more follow. Their names must still find room.
    #[inline(never)]
    fn load_manifest(&mut self, sys: &mut dyn System, app: usize, left: usize) {
        let Some(e) = self.apps[app].as_mut() else { return };
        let file = e.file.as_str();
        let path = Buf::<64>::format(format_args!("{}/{}.xai", if e.sd { SD_BIN } else { "/bin" }, &file[..file.len() - 4]));
        let Ok(file) = sys.open(path.as_str()) else { return };
        let mut bytes = [0u8; manifest::MAX_BYTES];
        let mut n = 0;
        while n < bytes.len() {
            match sys.read(file, &mut bytes[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        let _ = sys.close(file);
        let text = match core::str::from_utf8(&bytes[..n]) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut m = Sidecar::read(text);
        if let Some(c) = m.category {
            e.category = c;
        }
        let at = self.manifests_len;
        let end = (manifest::POOL - left * manifest::NAMES).max(at);
        let used = m.pack(&mut self.manifests[at..end]).or_else(|| {
            m.shorten();
            m.pack(&mut self.manifests[at..])
        });
        if let Some(n) = used {
            e.manifest = Some(at as u16);
            self.manifests_len += n;
        }
    }

    fn manifest(&self, e: &Entry) -> Option<Manifest<'_>> {
        e.manifest.map(|at| Manifest(&self.manifests[usize::from(at)..]))
    }

    fn name_of<'s>(&'s self, e: &'s Entry, lang: Lang) -> &'s str {
        if let Some(name) = self.manifest(e).and_then(|m| m.name(lang as usize)) {
            return name;
        }
        match e.known {
            Some(k) => CATALOG[usize::from(k)].names[lang as usize],
            None => e.file.as_str(),
        }
    }

    /// Grid label: the manifest's `short` (or its `name`), the catalog's
    /// short name, else the formal name (ellipsized by the grid).
    fn short_of<'s>(&'s self, e: &'s Entry, lang: Lang) -> &'s str {
        if let Some(m) = self.manifest(e) {
            if let Some(s) = m.short(lang as usize).or_else(|| m.name(lang as usize)) {
                return s;
            }
        }
        match e.known {
            Some(k) => CATALOG[usize::from(k)].short[lang as usize],
            None => self.name_of(e, lang),
        }
    }

    fn desc_of<'s>(&'s self, e: &'s Entry, lang: Lang) -> Option<&'s str> {
        self.manifest(e)
            .and_then(|m| m.description(lang as usize))
            .or_else(|| e.known.map(|k| CATALOG[usize::from(k)].desc[lang as usize]))
    }

    /// The tile of an app without title art.
    fn face_of(&self, e: &Entry) -> Face<'_> {
        if let Some(&(_, g)) = COLOURED.iter().find(|(f, _)| *f == e.file.as_str()) {
            return Face::Glyph(g);
        }
        match self.manifest(e).map(Manifest::icon) {
            Some(IconRef::Custom(bits)) => Face::Bits(bits, match e.category {
                Category::System => Glyph::System,
                Category::Tools => Glyph::Math,
                Category::Office => Glyph::Notes,
                Category::Media => Glyph::Tracker,
                Category::Games => Glyph::Games,
                _ => Glyph::Generic,
            }),
            Some(IconRef::Builtin(i)) => Face::Glyph(skin::glyph(i)),
            _ => Face::Glyph(e.known.map_or(if e.category == Category::Games { Glyph::Games } else { Glyph::Generic }, |k| skin::glyph(CATALOG[usize::from(k)].icon))),
        }
    }

    fn has_art(&self, app: u8) -> bool {
        self.art.available() && self.apps[usize::from(app)].is_some_and(|e| e.art)
    }

    /// Where an app is run from: /bin, or [SD_BIN] for an SD app.
    fn path_of(&self, file: &str) -> Buf<64> {
        let sd = self.app_index(file).and_then(|i| self.apps[i]).is_some_and(|e| e.sd);
        Buf::format(format_args!("{}/{file}", if sd { SD_BIN } else { "/bin" }))
    }

    fn app_index(&self, file: &str) -> Option<usize> {
        (0..self.count).find(|&i| self.apps[i].is_some_and(|e| e.file.as_str() == file))
    }

    fn is_favorite(&self, file: &str) -> bool {
        self.favorites.iter().any(|f| !f.is_empty() && f.as_str() == file)
    }

    // ------------------------------------------------------------ state ----

    fn load_state(&mut self, sys: &mut dyn System) {
        let mut bytes = [0u8; CHUNK];
        let text = crate::prefs::read(sys, &mut bytes);
        self.apply_state(text.as_bytes());
        self.kept = crate::prefs::sum(self.state_text(CHUNK).as_str());
    }

    /// Persistent (file) or session (FRAME) state; later calls override.
    fn apply_state(&mut self, bytes: &[u8]) {
        let text = core::str::from_utf8(bytes).unwrap_or("");
        let prefs = crate::prefs::Prefs::parse(text);
        self.pref_lang = prefs.lang.or(self.pref_lang);
        self.pref_mono = prefs.mono.or(self.pref_mono);
        if prefs.lang.is_some() || prefs.mono.is_some() {
            self.shown = Some((self.pref_lang.unwrap_or(self.lang), self.pref_mono.unwrap_or(self.mono_seen)));
        }
        let has = |k: &str| text.lines().any(|l| l.split_once('=').is_some_and(|(a, _)| a.trim() == k));
        if has("fav") {
            self.favorites = [Buf::new(); FAVORITES];
        }
        if has("run") {
            self.recent = [Buf::new(); RECENT];
        }
        let (mut favs, mut runs) = (0, 0);
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let value = value.trim();
            match key.trim() {
                "view" => self.view = View::parse(value).unwrap_or(View::Home),
                "fav" if favs < FAVORITES => {
                    self.favorites[favs] = Buf::from(value);
                    favs += 1;
                }
                "run" if runs < RECENT => {
                    self.recent[runs] = Buf::from(value);
                    runs += 1;
                }
                "tab" => self.tab = value.parse::<usize>().unwrap_or(0) % TABS.len(),
                "start" => self.start_view = View::parse(value).or(self.start_view),
                "skin" => {
                    if let Some(&(_, l)) = LOOKS.iter().find(|(k, _)| *k == value) {
                        self.set.look = l;
                    }
                }
                "grid" => self.set.compact = value == "compact",
                "order" => self.set.order = index(&ORDERS, value).unwrap_or(0),
                "sound" => self.set.sound = value == "on",
                // kind, minutes to the saver, minutes to black, motion
                "saver" => {
                    let mut v = value.split(',').map(str::trim);
                    let minutes = |list: &[u8; 6], v: Option<&str>, or: u8| {
                        let m = v.and_then(|v| v.parse::<u8>().ok());
                        m.and_then(|m| list.iter().position(|&x| x == m)).map_or(or, |i| i as u8)
                    };
                    let d = Set::DEFAULT;
                    self.set.saver = v.next().and_then(|v| index(&SAVERS, v)).map_or(d.saver, |i| Kind::ALL[usize::from(i)]);
                    self.set.idle = minutes(&IDLE, v.next(), d.idle);
                    self.set.black = minutes(&BLACK, v.next(), d.black);
                    self.set.level = v.next().and_then(|v| index(&LEVELS, v)).unwrap_or(d.level);
                }
                "lang" | "theme" => {}
                k => {
                    if let Some(v) = View::parse(k) {
                        self.want[v as usize] = Buf::from(value);
                    }
                }
            }
        }
        self.stored = self.set;
    }

    fn tile_key(&self, t: Tile) -> Buf<48> {
        match t {
            Tile::App(i) => self.apps[usize::from(i)].map_or(Buf::new(), |e| e.file),
            Tile::Command => Buf::from("@command"),
            Tile::Status => Buf::from("@status"),
            Tile::Settings => Buf::from("@settings"),
        }
    }

    /// State lines in priority order; lines that do not fit are left out
    /// (the session copy is limited to STATE_BYTES).
    /// At most `cap` bytes (the file chunk or the session frame); one
    /// non-generic copy serves both (APP-8 size).
    #[inline(never)]
    fn state_text(&self, cap: usize) -> Buf<CHUNK> {
        let mut out = Buf::<CHUNK>::new();
        let line = |out: &mut Buf<CHUNK>, k: &str, v: &str| {
            let l = Buf::<64>::format(format_args!("{k}={v}\n"));
            if out.len() + l.len() <= cap {
                out.push(l.as_str());
            }
        };
        line(&mut out, "view", self.view.key());
        if let Some(l) = self.pref_lang {
            line(&mut out, "lang", crate::prefs::lang_key(l));
        }
        if let Some(m) = self.pref_mono {
            line(&mut out, "theme", if m { "mono" } else { "color" });
        }
        let (s, was, d) = (self.set, self.stored, Set::DEFAULT);
        if s.look != d.look || was.look != d.look {
            line(&mut out, "skin", LOOKS.iter().find(|l| l.1 == s.look).map_or("dark", |l| l.0));
        }
        if s.compact || was.compact {
            line(&mut out, "grid", if s.compact { "compact" } else { "standard" });
        }
        if s.order | was.order != 0 {
            line(&mut out, "order", ORDERS[usize::from(s.order)]);
        }
        let guard = |s: Set| (s.saver, s.idle, s.black, s.level);
        if guard(s) != guard(d) || guard(was) != guard(d) {
            let v = Buf::<40>::format(format_args!("{},{},{},{}", SAVERS[s.saver as usize], IDLE[usize::from(s.idle)], BLACK[usize::from(s.black)], LEVELS[usize::from(s.level)]));
            line(&mut out, "saver", v.as_str());
        }
        if s.sound || was.sound {
            line(&mut out, "sound", if s.sound { "on" } else { "off" });
        }
        if let Some(v) = self.start_view {
            line(&mut out, "start", v.key());
        }
        let tab = Buf::<4>::format(format_args!("{}", self.tab));
        line(&mut out, "tab", tab.as_str());
        for v in [View::Home, View::Apps, View::Recent, View::System, View::Games] {
            let key = if v == self.view && self.grid_len > 0 {
                self.tile_key(self.grid[self.sel[v as usize].min(self.grid_len - 1)])
            } else {
                // Not shown last: keep what was remembered or restored.
                self.want[v as usize]
            };
            if !key.is_empty() {
                line(&mut out, v.key(), key.as_str());
            }
        }
        if self.view == View::List {
            if let Some(e) = self.list_selected() {
                line(&mut out, "list", e.file.as_str());
            }
        } else if !self.want[View::List as usize].is_empty() {
            line(&mut out, "list", self.want[View::List as usize].as_str());
        }
        for r in self.recent.iter().filter(|r| !r.is_empty()) {
            line(&mut out, "run", r.as_str());
        }
        // The session copy is short: what the card holds is read from there.
        let from_card = cap < CHUNK && self.on_card && self.synced;
        for f in self.favorites.iter().filter(|f| !f.is_empty() && !from_card) {
            line(&mut out, "fav", f.as_str());
        }
        out
    }

    /// Save the state where it can be kept. Returns true if a job runs. The
    /// card is written only for a setting the user has changed.
    #[inline(never)]
    fn save(&mut self, then_exit: bool) -> bool {
        self.due = 0;
        if !self.writable {
            return false;
        }
        let text = self.state_text(if self.on_card { crate::jobs::settings::TEXT } else { CHUNK });
        self.keeping = crate::prefs::sum(text.as_str());
        if self.on_card {
            if self.keeping == self.kept {
                return false;
            }
            self.job = Some(Job::settings(text.as_str().as_bytes()));
        } else {
            self.job = Some(Job::save(STATE_PATH, text.as_str().as_bytes()));
        }
        self.exit_after_job = then_exit;
        true
    }

    /// The same, for changes that often come several at a time.
    fn save_soon(&mut self) {
        if self.on_card {
            self.due = self.now_ms.max(1) + 1000;
        } else {
            self.save(false);
        }
    }

    fn finish(&mut self) -> Effect {
        if self.save(true) { Effect::Repaint } else { Effect::Exit }
    }

    /// Keep the session copy in Core RAM (read-only roots included).
    fn save_session(&mut self, sys: &mut dyn System) {
        if self.lifecycle {
            // What is not kept yet is about to be, if it can be.
            self.synced = self.writable;
            let text = self.state_text(crate::sys::STATE_BYTES);
            let _ = sys.save_session(text.as_str().as_bytes());
        }
    }

    /// Leave the lifecycle for the IME command editor or the Native Shell.
    pub(crate) fn leave(&mut self, sys: &mut dyn System, kind: u8) -> Effect {
        self.save_session(sys);
        if sys.request(kind, "", "").is_err() {
            self.error = true;
            return Effect::Repaint;
        }
        self.finish()
    }

    // ------------------------------------------------------------ views ----

    /// Remember the current selection by name before the view changes.
    fn remember(&mut self) {
        if self.view == View::List {
            if let Some(e) = self.list_selected() {
                self.want[View::List as usize] = e.file;
            }
        } else if self.grid_len > 0 {
            let v = self.view as usize;
            self.want[v] = self.tile_key(self.grid[self.sel[v].min(self.grid_len - 1)]);
        }
    }

    fn set_view(&mut self, v: View, sys: &mut dyn System) {
        self.remember();
        self.view = v;
        self.message = None;
        if v == View::System {
            self.info = sys.info();
        }
        self.rebuild();
    }

    /// App indices in the order the user chose.
    fn ordered(&self) -> [u8; MAX_APPS] {
        let mut out = core::array::from_fn(|i| i as u8);
        if self.set.order == 0 {
            return out;
        }
        let less = |a: u8, b: u8| {
            let (Some(a), Some(b)) = (&self.apps[usize::from(a)], &self.apps[usize::from(b)]) else { return false };
            let (ca, cb) = if self.set.order == 2 { (a.category as u8, b.category as u8) } else { (0, 0) };
            let (na, nb) = (self.name_of(a, self.lang), self.name_of(b, self.lang));
            ca < cb || ca == cb && na.chars().flat_map(char::to_lowercase).lt(nb.chars().flat_map(char::to_lowercase))
        };
        for i in 1..self.count {
            let mut j = i;
            while j > 0 && less(out[j], out[j - 1]) {
                out.swap(j, j - 1);
                j -= 1;
            }
        }
        out
    }

    fn rebuild(&mut self) {
        let visible = LIST_ROWS;
        let order = self.ordered();
        let order = &order[..self.count];
        if self.view == View::List {
            self.filter();
            let want = self.want[View::List as usize];
            if !want.is_empty() {
                if let Some(pos) = (0..self.list.len).find(|&i| self.apps[usize::from(self.list_view[i])].is_some_and(|e| e.file.as_str() == want.as_str())) {
                    self.list.sel = pos;
                    self.list.follow(visible);
                }
            }
            return;
        }
        let mut grid = [Tile::Status; TILES];
        let mut n = 0;
        let mut add = |t: Tile| {
            if n < TILES && !grid[..n].contains(&t) {
                grid[n] = t;
                n += 1;
            }
        };
        match self.view {
            View::Home => {
                for f in &self.favorites {
                    if let Some(i) = self.app_index(f.as_str()) {
                        add(Tile::App(i as u8));
                    }
                }
                for i in 0..self.count {
                    if self.apps[i].is_some_and(|e| e.known.is_some_and(|k| CATALOG[usize::from(k)].primary)) {
                        add(Tile::App(i as u8));
                    }
                }
            }
            View::Apps => order.iter().for_each(|&i| add(Tile::App(i))),
            // Whatever says it is a game, internal or on the card.
            View::Games => {
                for &i in order {
                    if self.apps[usize::from(i)].is_some_and(|e| e.category == Category::Games) {
                        add(Tile::App(i));
                    }
                }
            }
            View::Recent => {
                for r in &self.recent {
                    if let Some(i) = self.app_index(r.as_str()) {
                        add(Tile::App(i as u8));
                    }
                }
            }
            View::System => {
                for i in 0..self.count {
                    if self.apps[i].is_some_and(|e| e.category == Category::System) {
                        add(Tile::App(i as u8));
                    }
                }
                add(Tile::Command);
                add(Tile::Status);
                add(Tile::Settings);
            }
            View::List => {}
        }
        self.grid = grid;
        self.grid_len = n;
        let v = self.view as usize;
        let want = self.want[v];
        if !want.is_empty() {
            if let Some(pos) = (0..n).find(|&i| self.tile_key(self.grid[i]).as_str() == want.as_str()) {
                self.sel[v] = pos;
            }
        }
        self.sel[v] = self.sel[v].min(n.saturating_sub(1));
    }

    // ------------------------------------------------------- list view ----

    fn filter(&mut self) {
        let visible = LIST_ROWS;
        let order = self.ordered();
        let tab = TABS[self.tab];
        let mut n = 0;
        let needle = self.search;
        let lang = self.lang;
        let mut out = [0u8; MAX_APPS];
        {
            let matches = |e: &Entry| {
                let needle = needle.as_str();
                needle.is_empty() || contains_ci(self.name_of(e, lang), needle) || contains_ci(e.file.as_str(), needle)
            };
            if tab == Category::Recent {
                for r in &self.recent {
                    if let Some(i) = self.app_index(r.as_str()) {
                        if matches(&self.apps[i].unwrap()) {
                            out[n] = i as u8;
                            n += 1;
                        }
                    }
                }
            } else {
                for &i in &order[..self.count] {
                    let e = self.apps[usize::from(i)].unwrap();
                    if (tab == Category::All || e.category == tab) && matches(&e) {
                        out[n] = i;
                        n += 1;
                    }
                }
            }
        }
        self.list_view = out;
        self.list.set_len(n);
        self.list.follow(visible);
    }

    fn list_selected(&self) -> Option<Entry> {
        (self.list.len > 0).then(|| self.apps[usize::from(self.list_view[self.list.sel])]).flatten()
    }

    fn launch(&mut self, sys: &mut dyn System, file: &str) -> Effect {
        let path = self.path_of(file);
        let sent = if self.lifecycle {
            sys.request(crate::sys::EXEC, path.as_str(), "")
        } else {
            let command = Buf::<64>::format(format_args!("RUN {}", path.as_str()));
            sys.emit(command.as_str())
        };
        if sent.is_err() {
            self.message = Some(S::StartFailed);
            return Effect::Repaint;
        }
        // Move the app to the front of the recent list.
        let mut next = [Buf::<48>::new(); RECENT];
        next[0] = Buf::from(file);
        let mut n = 1;
        for r in &self.recent {
            if n < RECENT && !r.is_empty() && r.as_str() != file {
                next[n] = *r;
                n += 1;
            }
        }
        self.recent = next;
        self.save_session(sys);
        self.finish()
    }

    fn key_list(&mut self, key: Key, sys: &mut dyn System) -> Effect {
        self.message = None;
        match key {
            Key::Left | Key::Right => {
                let n = TABS.len();
                self.tab = if key == Key::Left { (self.tab + n - 1) % n } else { (self.tab + 1) % n };
                self.list = ListState::default();
            }
            Key::Enter => {
                if let Some(e) = self.list_selected() {
                    return self.launch(sys, e.file.as_str());
                }
                return Effect::None;
            }
            Key::Esc if !self.search.is_empty() => self.search.clear(),
            Key::Esc => {
                self.set_view(View::Home, sys);
                return Effect::Repaint;
            }
            Key::Backspace => {
                let mut s = self.search;
                let end = crate::text::last_unit_start(s.as_str());
                s.truncate(end);
                self.search = s;
            }
            Key::Char(c) if !c.is_control() => {
                let mut b = [0; 4];
                self.search.push(c.encode_utf8(&mut b));
                self.list.sel = 0;
            }
            k => {
                let (top, from) = (self.list.top, self.list.sel);
                if !self.list.key(k, LIST_ROWS) {
                    return Effect::None;
                }
                if self.list.top != top {
                    return Effect::Repaint;
                }
                let mut d = Damage::new();
                d.push(Self::list_row(from - top));
                d.push(Self::list_row(self.list.sel - top));
                return Effect::Damage(d);
            }
        }
        self.filter();
        Effect::Repaint
    }

    // -------------------------------------------------------- settings ----

    fn open_settings(&mut self, sys: &mut dyn System) {
        self.sound.probe(sys);
        let before = (self.pref_lang, self.pref_mono, self.start_view, self.set);
        self.overlay = Some(Overlay::Settings(Settings { sel: 0, guard: None, clear_favorites: false, before, shown: (self.lang, self.mono_seen) }));
    }

    fn shown_look(&self, mono: bool) -> Look {
        if self.pref_mono.unwrap_or(mono) { Look::Mono } else { self.set.look }
    }

    fn key_settings(&mut self, key: Key, sys: &mut dyn System) -> Effect {
        let Some(Overlay::Settings(s)) = &mut self.overlay else { return Effect::None };
        let rows = home::SETTINGS_ROWS;
        let from = s.sel;
        let mut d = Damage::new();
        match key {
            Key::Esc => {
                (self.pref_lang, self.pref_mono, self.start_view, self.set) = s.before;
                self.shown = Some(s.shown);
                self.overlay = None;
                self.rebuild();
                return Effect::Repaint;
            }
            Key::Up => s.sel = (from + rows - 1) % rows,
            Key::Down | Key::Tab => s.sel = (from + 1) % rows,
            Key::Left | Key::Right | Key::Char(' ') if from == 5 => {
                s.guard = Some(0);
                self.saver.start(self.set.saver, home::PREVIEW, self.set.level, sys.now_ms());
                return Effect::Repaint;
            }
            Key::Enter if from == 7 => s.clear_favorites = !s.clear_favorites,
            Key::Enter => return self.keep_settings(sys),
            Key::Left | Key::Right | Key::Char(' ') => {
                let back = key == Key::Left;
                match from {
                    0 => {
                        let l = Lang::ALL[turn(self.pref_lang.unwrap_or(self.lang) as usize, 3, back)];
                        self.pref_lang = Some(l);
                    }
                    1 => {
                        let now = if self.pref_mono.unwrap_or(self.mono_seen) { Look::Mono } else { self.set.look };
                        let next = Look::ALL[turn(now as usize, 4, back)];
                        self.pref_mono = Some(next == Look::Mono);
                        if next != Look::Mono {
                            self.set.look = next;
                        }
                    }
                    2 => self.set.compact = !self.set.compact,
                    3 => self.set.order = turn(usize::from(self.set.order), 3, back) as u8,
                    4 => {
                        // In the order of the tabs on screen.
                        let at = home::NAV.iter().position(|&v| v == self.start_view.unwrap_or(View::Home)).unwrap_or(0);
                        self.start_view = Some(home::NAV[turn(at, home::NAV.len(), back)]);
                    }
                    6 if !self.sound.unavailable() => self.set.sound = !self.set.sound,
                    7 => s.clear_favorites = !s.clear_favorites,
                    _ => return Effect::None,
                }
                self.shown = Some((self.pref_lang.unwrap_or(self.lang), self.pref_mono.unwrap_or(self.mono_seen)));
                if from < 2 {
                    return Effect::Repaint;
                }
            }
            _ => return Effect::None,
        }
        d.push(Self::settings_row(from));
        if s.sel != from {
            d.push(Self::settings_row(s.sel));
            if (s.sel == 5) != (from == 5) {
                // "Change" becomes "Open".
                d.push(home::keys_rect());
            }
        }
        Effect::Damage(d)
    }

    /// Enter on either page: apply and save everything.
    fn keep_settings(&mut self, sys: &mut dyn System) -> Effect {
        if matches!(&self.overlay, Some(Overlay::Settings(s)) if s.clear_favorites) {
            self.favorites = [Buf::new(); FAVORITES];
        }
        self.overlay = None;
        self.rebuild();
        self.save_session(sys);
        self.save(false);
        self.message = (!self.writable).then_some(if self.locked { S::CheckCard } else { S::SessionOnly });
        Effect::Repaint
    }

    /// The screen protection page. Its values are part of the Settings page:
    /// Enter saves all of them, Esc returns there (and there restores).
    fn key_guard(&mut self, key: Key, sys: &mut dyn System) -> Effect {
        let Some(Overlay::Settings(s)) = &mut self.overlay else { return Effect::None };
        let sel = s.guard.unwrap_or(0);
        let rows = home::GUARD_ROWS;
        let now = sys.now_ms();
        let mut d = Damage::new();
        let next = match key {
            Key::Enter => return self.keep_settings(sys),
            Key::Esc | Key::Backspace => {
                s.guard = None;
                return Effect::Repaint;
            }
            Key::Char('p' | 'P') => {
                self.guard.state = Sleep::Saver(true);
                self.saver.start(self.set.saver, ui::screen(), self.set.level, now);
                return Effect::Repaint;
            }
            Key::Up => (sel + rows - 1) % rows,
            Key::Down | Key::Tab => (sel + 1) % rows,
            Key::Left | Key::Right | Key::Char(' ') => {
                let back = key == Key::Left;
                let set = &mut self.set;
                match sel {
                    0 => set.saver = Kind::ALL[turn(set.saver as usize, Kind::ALL.len(), back)],
                    1 => set.idle = turn(usize::from(set.idle), IDLE.len(), back) as u8,
                    2 => set.black = turn(usize::from(set.black), BLACK.len(), back) as u8,
                    _ => set.level = turn(usize::from(set.level), 3, back) as u8,
                }
                if matches!(sel, 0 | 3) {
                    self.saver.start(self.set.saver, home::PREVIEW, self.set.level, now);
                    d.push(home::PREVIEW);
                }
                sel
            }
            _ => return Effect::None,
        };
        s.guard = Some(next);
        d.push(Self::guard_row(sel));
        if next != sel {
            d.push(Self::guard_row(next));
        }
        Effect::Damage(d)
    }

    // ----------------------------------------------- screen protection ----

    /// Start the saver or the black screen when its time has come.
    fn doze(&mut self, now: u64) -> Effect {
        let idle = now.saturating_sub(self.guard.last_key);
        let due = |list: &[u8; 6], i: u8| {
            let m = u64::from(list[usize::from(i)]);
            m > 0 && idle >= m * 60_000
        };
        if self.guard.state == Sleep::Black || self.guard.state == Sleep::Saver(true) {
            return Effect::None;
        }
        let (state, kind) = if due(&BLACK, self.set.black) || due(&IDLE, self.set.idle) && self.set.saver == Kind::Black {
            (Sleep::Black, Kind::Black)
        } else if self.guard.state == Sleep::Awake && due(&IDLE, self.set.idle) {
            (Sleep::Saver(false), self.set.saver)
        } else {
            return Effect::None;
        };
        self.guard.state = state;
        self.saver.start(kind, ui::screen(), self.set.level, now);
        Effect::Repaint
    }

    /// The key that ends the saver does nothing else.
    fn wake(&mut self, sys: &mut dyn System, l: Lang) -> Effect {
        self.guard.state = Sleep::Awake;
        self.refresh_status(sys, l, self.guard.last_key);
        if matches!(&self.overlay, Some(Overlay::Settings(s)) if s.guard.is_some()) {
            self.saver.start(self.set.saver, home::PREVIEW, self.set.level, sys.now_ms());
        }
        Effect::Repaint
    }

    // ------------------------------------------------------- title art ----

    /// Icon size, apps and title band that the page on screen shows.
    fn art_wanted(&self) -> (i16, [u8; art::SLOTS], usize, Option<u8>) {
        let mut out = [0; art::SLOTS];
        let mut n = 0;
        if self.guard.asleep() || self.mono_seen {
            return (0, out, 0, None);
        }
        match &self.overlay {
            Some(Overlay::Detail(d)) if self.has_art(d.app) => {
                out[0] = d.app;
                (56, out, 1, None)
            }
            Some(_) => (0, out, 0, None),
            None => {
                let (size, _, per) = self.shape();
                for slot in 0..per.min(art::SLOTS) {
                    if let Some(Tile::App(i)) = self.visible(slot)
                        && self.has_art(i)
                    {
                        out[n] = i;
                        n += 1;
                    }
                }
                (size, out, n, self.hero_app())
            }
        }
    }

    fn load_art(&mut self, sys: &mut dyn System) -> Effect {
        if !self.art_due {
            return Effect::None;
        }
        let (size, want, n, hero) = self.art_wanted();
        if size == 0 || !self.art.wanted(size, &want[..n], hero) {
            self.art_due = false;
            return Effect::None;
        }
        let apps = &self.apps;
        let news = self.art.step(sys, size, &want[..n], hero, |sys, app| {
            let e = apps[usize::from(app)].ok_or(crate::sys::status::NOT_FOUND)?;
            let file = e.file.as_str();
            sys.open(Buf::<64>::format(format_args!("{}/{}.lda", if e.sd { SD_BIN } else { "/bin" }, &file[..file.len() - 4])).as_str())
        });
        let mut d = Damage::new();
        match news {
            News::None => return Effect::None,
            News::Icon(app) => self.art_damage(app, &mut d),
            News::Hero(from, to) => {
                d.push(Self::hero_damage(from, to));
            }
            News::Bad(app) => {
                if let Some(e) = self.apps[usize::from(app)].as_mut() {
                    e.art = false;
                }
                return Effect::Repaint;
            }
        }
        Effect::Damage(d)
    }

    // ------------------------------------------------------ status text ----

    fn sd_text(&self, l: Lang) -> &'static str {
        match self.sd {
            Some(true) => S::SdPresent.get(l),
            Some(false) => S::SdNone.get(l),
            None => S::Unavailable.get(l),
        }
    }

    fn root_text(&self, l: Lang) -> &'static str {
        if self.root_writable { S::Writable.get(l) } else { Common::ReadOnly.get(l) }
    }

    /// RTC time when the OS has one; otherwise uptime, labelled as such.
    #[inline(never)]
    fn clock_text(&self, l: Lang) -> Buf<48> {
        if let Some(c) = self.clock {
            return Buf::format(format_args!("{:04}-{:02}-{:02} {:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute));
        }
        // MONOTONIC counts from boot: this is uptime, not a clock. Minute
        // resolution (as the RTC clock): an idle panel changes once a minute.
        let up = self.now_ms / 60_000;
        Buf::format(format_args!("{} {}:{:02} {}", Common::Uptime.get(l), up / 60, up % 60, Common::NoClock.get(l)))
    }

    /// Right end of the header: a running save, else the time.
    fn bar_text(&self, l: Lang) -> Buf<64> {
        if self.job.is_some() {
            return Buf::from(S::Saving.get(l));
        }
        if self.clock.is_some() {
            return self.status_right(l);
        }
        let up = self.now_ms / 60_000;
        let mut s = Buf::format(format_args!("{} {}:{:02}", Common::Uptime.get(l), up / 60, up % 60));
        if let Some(b) = self.battery {
            let _ = core::fmt::Write::write_fmt(&mut s, format_args!(" {b}%"));
        }
        s
    }

    #[inline(never)]
    fn status_right(&self, l: Lang) -> Buf<64> {
        let mut s = Buf::<64>::from(self.clock_text(l).as_str());
        if let Some(b) = self.battery {
            let _ = core::fmt::Write::write_fmt(&mut s, format_args!(" {b}%"));
        }
        s
    }

    /// Sample the time sources at most once a second; report the status
    /// text before and after when what is shown changed (APP-7).
    fn refresh_status(&mut self, sys: &mut dyn System, l: Lang, now: u64) -> Option<(Buf<64>, Buf<64>)> {
        if now / 1000 == self.now_ms / 1000 {
            self.now_ms = now;
            return None;
        }
        let before = self.bar_text(l);
        self.now_ms = now;
        self.clock = sys.clock();
        self.battery = sys.battery();
        let after = self.bar_text(l);
        (before.as_str() != after.as_str()).then_some((before, after))
    }
}

struct LowerAscii<'a>(&'a str);

impl core::fmt::Display for LowerAscii<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for c in self.0.chars() {
            core::fmt::Write::write_char(f, c.to_ascii_lowercase())?;
        }
        Ok(())
    }
}

fn index(list: &[&str], v: &str) -> Option<u8> {
    list.iter().position(|&k| k == v).map(|i| i as u8)
}

/// The next (or previous) of `n` choices.
fn turn(at: usize, n: usize, back: bool) -> usize {
    (at + if back { n - 1 } else { 1 }) % n
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.len() <= h.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

impl App for Launcher {
    fn start(&mut self, sys: &mut dyn System) -> Effect {
        self.now_ms = sys.now_ms();
        self.guard.last_key = self.now_ms;
        self.clock = sys.clock();
        self.battery = sys.battery();
        self.sd = sd_state(sys);
        self.scan(sys);
        self.load_state(sys);
        let mut returning = false;
        if let Some(frame) = sys.launch() {
            self.lifecycle = true;
            returning = !frame.state().is_empty();
            self.apply_state(frame.state());
            self.message = match frame.returned() {
                Some(littledors_sdk::launch::NOT_FOUND) => Some(S::NotFound),
                Some(littledors_sdk::launch::START_FAILED) => Some(S::StartFailed),
                Some(littledors_sdk::launch::DEPTH) => Some(S::TooDeep),
                // The app ran and reported NOT_FOUND: e.g. game assets absent.
                Some(crate::sys::status::NOT_FOUND) => Some(S::Missing),
                // 0x103: the user cancelled (Ctrl+C), not a failure.
                Some(0) | Some(0x103) | None => None,
                Some(_) => Some(S::AppError),
            };
        }
        self.info = sys.info();
        self.find_place(sys);
        if self.locked && self.message.is_none() {
            self.message = Some(S::CheckCard);
        }
        // The start view applies at boot only: under the lifecycle a return
        // carries the session (view, selection); without it every return
        // restarts this app, so the saved view= is kept instead.
        if self.lifecycle && !returning {
            if let Some(v) = self.start_view {
                self.view = v;
            }
        }
        if let Some((l, mono)) = self.shown {
            (self.lang, self.mono_seen) = (l, mono);
        }
        self.rebuild();
        Effect::Repaint
    }

    fn ui_prefs(&self) -> Option<(Lang, ui::Theme)> {
        self.shown.map(|(l, mono)| (l, crate::prefs::theme_for(mono)))
    }

    fn key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.guard.last_key = sys.now_ms();
        self.art_due = true;
        if self.guard.asleep() {
            return self.wake(sys, ui.lang);
        }
        let failed = self.message;
        let effect = self.key_awake(key, sys, ui);
        if effect == Effect::Exit || self.exit_after_job {
            // Nothing stays open when another app takes over.
            self.art.cancel(sys);
            self.sound.release(sys);
        } else if self.set.sound && effect != Effect::None {
            let note = if self.message.is_some() && self.message != failed {
                sound::Note::Error
            } else if matches!(key, Key::Enter | Key::Esc | Key::Tab | Key::F(_)) {
                sound::Note::Open
            } else {
                sound::Note::Move
            };
            self.sound.play(note, sys);
        }
        effect
    }

    fn tick(&mut self, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        let now = sys.now_ms();
        if self.guard.asleep() {
            // No clock, no card check, no file: only the picture moves.
            return match self.doze(now) {
                Effect::None => some(self.saver.tick(now)),
                e => e,
            };
        }
        let second = self.now_ms / 1000;
        let status = self.refresh_status(sys, ui.lang, now);
        if self.now_ms / 1000 != second && self.job.is_none() && self.refresh_sd(sys) {
            return Effect::Repaint;
        }
        if self.job.is_none() && self.walk.step != Step::Done && !sys.drawing() && self.walk(sys) {
            self.card_read(sys);
            return Effect::Repaint;
        }
        if let Some(job) = self.job.as_mut() {
            // A failed save never blocks the launch: the RUN line is out.
            let progress = job.step(sys);
            if !matches!(progress, Progress::Running(_)) {
                self.job = None;
                if progress == Progress::Done {
                    self.kept = self.keeping;
                }
                if self.exit_after_job {
                    return Effect::Exit;
                }
                if progress != Progress::Done {
                    self.message = Some(S::SessionOnly);
                    return Effect::Repaint;
                }
                let mut d = Damage::new();
                d.push(home::clock_rect());
                return Effect::Damage(d);
            }
        } else if self.due != 0 && now >= self.due && self.save(false) {
            let mut d = Damage::new();
            d.push(home::clock_rect());
            return Effect::Damage(d);
        } else if let e @ Effect::Repaint = self.doze(now) {
            self.art.cancel(sys);
            self.sound.release(sys);
            return e;
        }
        if self.sound.busy() {
            self.sound.tick(sys, now);
        }
        let mut d = match &self.overlay {
            Some(Overlay::Settings(s)) if s.guard.is_some() => self.saver.tick(now),
            _ => Damage::new(),
        };
        if let Some((before, after)) = status {
            // Only the characters of the header clock that changed.
            d.push(home::clock_change(ui, before.as_str(), after.as_str()));
            match (&self.overlay, self.view) {
                (Some(Overlay::Status), _) => {
                    d.push(home::status_time());
                }
                (None, View::System) => {
                    d.push(Self::time_card());
                }
                _ => {}
            }
        }
        if self.job.is_some() {
            return some(d);
        }
        some(d).or(self.load_art(sys))
    }

    /// Idle unless a save runs or title art is being read: no periodic
    /// wake-ups (Phase 10-A power rule: event-driven redraw). Where the shell
    /// still calls `tick` every turn (XAP), nothing is drawn until the shown
    /// minute changes or the screen protection starts.
    fn busy(&self) -> bool {
        if self.walk.step != Step::Done {
            return true;
        }
        if self.job.is_some() || self.due != 0 || self.sound.busy() || !self.art_due {
            return self.job.is_some() || self.due != 0 || self.sound.busy();
        }
        let (size, want, n, hero) = self.art_wanted();
        size != 0 && self.art.wanted(size, &want[..n], hero)
    }

    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        self.paint_page(pb, band, ui);
    }
}

fn some(d: Damage) -> Effect {
    if d.as_slice().is_empty() { Effect::None } else { Effect::Damage(d) }
}

impl Launcher {
    fn key_awake(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.touched = true;
        let lang_changed = self.lang != ui.lang;
        self.lang = ui.lang;
        self.mono_seen = ui.theme.mono;
        if lang_changed && self.view == View::List {
            self.filter();
        }
        if self.job.is_some() {
            return Effect::None;
        }
        if self.overlay.is_some() {
            return self.key_overlay(key, sys, ui);
        }
        // The app on screen changed under the user's finger: this Enter was
        // meant for the one that is gone. The next key acts on what is shown.
        let mut cleared = false;
        if core::mem::take(&mut self.lost) {
            if key == Key::Enter {
                return Effect::None;
            }
            // The text goes away wherever it was shown.
            cleared = self.message.take().is_some();
        }
        match self.key_page(key, sys, ui) {
            Effect::None | Effect::Damage(_) if cleared => Effect::Repaint,
            e => e,
        }
    }

    fn key_page(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        // View switching works the same everywhere: Tab cycles in the order
        // of the tabs on screen, F1..F6 jump.
        let next = match key {
            Key::Tab => {
                let at = home::NAV.iter().position(|&v| v == self.view).unwrap_or(0);
                Some(home::NAV[(at + 1) % home::NAV.len()])
            }
            Key::F(n @ 1..=6) => Some(View::ALL[usize::from(n - 1)]),
            Key::Ctrl('q') => {
                self.save_session(sys);
                return self.finish();
            }
            Key::Ctrl('n') if self.lifecycle => return self.leave(sys, crate::sys::NATIVE),
            _ => None,
        };
        if let Some(v) = next {
            if v != self.view {
                self.set_view(v, sys);
                return Effect::Repaint;
            }
            return Effect::None;
        }
        if self.view == View::List {
            return self.key_list(key, sys);
        }
        self.key_grid(key, sys, ui)
    }
}

/// Whether a card is mounted; None if the Core gave no usable answer.
fn sd_state(sys: &mut dyn System) -> Option<bool> {
    match sys.stat("/sd") {
        Ok(e) => Some(e.dir),
        Err(crate::sys::status::NOT_FOUND) => Some(false),
        Err(_) => None,
    }
}

/// The LDM1 header (bare or after an LZDM prefix) names an app for this
/// ABI: the same fields the Core's loader checks first. Read errors count
/// as invalid.
fn app_header(sys: &mut dyn System, path: &str) -> bool {
    const PREFIX: usize = 12;
    let Ok(file) = sys.open(path) else { return false };
    let mut bytes = [0u8; PREFIX + 12];
    let mut n = 0;
    while n < bytes.len() {
        match sys.read(file, &mut bytes[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    let _ = sys.close(file);
    let header = if n >= 4 && &bytes[..4] == b"LZDM" { &bytes[PREFIX.min(n)..n] } else { &bytes[..n.min(12)] };
    header.len() == 12
        && header[..8] == *b"LDM1\x01\x00\x40\x00"
        && header[8] == 1
        && header[9] == 1
        && header[10] == littledors_sdk::ABI_MAJOR
        && header[11] <= littledors_sdk::ABI_MINOR
}
