#![windows_subsystem = "windows"]

use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::{env, fs, mem};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const DEFAULT_IGNORE_TITLES: &[&str] = &[
    "Task Switching", "PopupHost", "Start", "Search", "Cortana", "Task Manager",
    "Notification Center", "Volume Mixer", "LockApp", "Windows Shell Experience Host",
    "On-Screen Keyboard", "System tray overflow window.",
];
const BLACKLIST_HELP: &str = "# Programs that should NOT be centered, one per line.\r\n\
# Use the name from Task Manager's Details tab, for example:\r\n\
# notepad.exe\r\n\
# Save the file and it applies to the next window. No restart needed.\r\n";

const WM_TRAY: u32 = WM_APP + 1;
const ID_WORK_AREA: usize = 1;
const ID_FULL_MONITOR: usize = 2;
const ID_EXE_LIST: usize = 3;
const ID_TITLE_LIST: usize = 4;
const ID_GITHUB: usize = 5;
const ID_DONATE: usize = 6;
const ID_QUIT: usize = 7;
const ID_AUTOSTART: usize = 8;
const ID_WHITELIST: usize = 9;

const WHITELIST_HELP: &str = "# Programs to center even when their window is borderless, one per line.\r\n\
# Use the name from Task Manager's Details tab, for example:\r\n\
# mpv.exe\r\n\
# The executable and title blacklists take priority over this list.\r\n";

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager records startup apps the user has switched off
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const RUN_VALUE: &str = "Center-Windows";

thread_local! {
    static SEEN: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    /// timer id -> (window, is this the first attempt)
    static PENDING: RefCell<HashMap<usize, (isize, bool)>> = RefCell::new(HashMap::new());
    static TASKBAR_CREATED: std::cell::Cell<u32> = std::cell::Cell::new(0);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ---------- settings ----------

fn data_dir() -> PathBuf {
    let base = env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir);
    base.join("Center-Windows")
}

fn config_path() -> PathBuf {
    data_dir().join("center_windows_config.json")
}

fn blacklist_path() -> PathBuf {
    data_dir().join("blacklist.txt")
}

/// None means the file exists but is invalid, so it must not be overwritten.
fn read_config() -> Option<Value> {
    match fs::read_to_string(config_path()) {
        Ok(text) => serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
            .ok()
            .filter(Value::is_object),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(json!({})),
        Err(_) => None,
    }
}

fn write_config(value: &Value) {
    let _ = fs::create_dir_all(data_dir());
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let _ = fs::write(config_path(), text);
    }
}

fn ensure_files() {
    let _ = fs::create_dir_all(data_dir());
    if !config_path().exists() {
        write_config(&json!({"respect_taskbar": true, "extra_ignore_titles": []}));
    }
    if !blacklist_path().exists() {
        let _ = fs::write(blacklist_path(), BLACKLIST_HELP);
    }
    if !whitelist_path().exists() {
        let _ = fs::write(whitelist_path(), WHITELIST_HELP);
    }
}

struct Settings {
    respect_taskbar: bool,
    titles: Vec<String>,
}

thread_local! {
    static SETTINGS: RefCell<Settings> =
        RefCell::new(Settings { respect_taskbar: true, titles: Vec::new() });
}

/// Re-reads the config. An invalid file keeps the last good settings.
fn load_config() {
    let Some(config) = read_config() else { return };
    SETTINGS.with_borrow_mut(|s| {
        if let Some(v) = config["respect_taskbar"].as_bool() {
            s.respect_taskbar = v;
        }
        s.titles = config["extra_ignore_titles"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
            .unwrap_or_default();
    });
}

fn set_respect_taskbar(value: bool) {
    SETTINGS.with_borrow_mut(|s| s.respect_taskbar = value);
    if let Some(mut config) = read_config() {
        config["respect_taskbar"] = json!(value);
        write_config(&config);
    }
}

fn is_listed(list: PathBuf, name: &str) -> bool {
    let text = fs::read_to_string(list).unwrap_or_default();
    text.trim_start_matches('\u{feff}').lines().any(|line| {
        let entry = line.trim().trim_matches('"').to_lowercase();
        if entry.is_empty() || entry.starts_with('#') {
            return false;
        }
        let file = entry.rsplit(['\\', '/']).next().unwrap_or("");
        file == name || format!("{file}.exe") == name
    })
}

fn whitelist_path() -> PathBuf {
    data_dir().join("whitelist.txt")
}

// ---------- autostart ----------

fn autostart_command() -> Option<String> {
    env::current_exe().ok().map(|p| format!("\"{}\"", p.display()))
}

unsafe fn read_value(key: &str, flags: u32) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 65536];
    let mut len = buf.len() as u32;
    let status = RegGetValueW(
        HKEY_CURRENT_USER, wide(key).as_ptr(), wide(RUN_VALUE).as_ptr(), flags,
        null_mut(), buf.as_mut_ptr().cast(), &mut len,
    );
    (status == ERROR_SUCCESS).then(|| {
        buf.truncate(len as usize);
        buf
    })
}

/// True only if Windows will actually start this copy of the program.
unsafe fn autostart_enabled() -> bool {
    let Some(bytes) = read_value(RUN_KEY, RRF_RT_REG_SZ) else { return false };
    let text: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    let same = autostart_command()
        .is_some_and(|c| c.to_lowercase() == String::from_utf16_lossy(&text).to_lowercase());
    let disabled = read_value(APPROVED_KEY, RRF_RT_REG_BINARY)
        .is_some_and(|v| v.first().is_some_and(|b| b & 1 == 1));
    same && !disabled
}

unsafe fn set_autostart(on: bool) {
    let name = wide(RUN_VALUE);
    // Clears an earlier "disabled" choice made in Task Manager
    RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(APPROVED_KEY).as_ptr(), name.as_ptr());
    if !on {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), name.as_ptr());
        return;
    }
    if let Some(command) = autostart_command() {
        let data = wide(&command);
        RegSetKeyValueW(
            HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), name.as_ptr(), REG_SZ,
            data.as_ptr().cast(), (data.len() * 2) as u32,
        );
    }
}

// ---------- windows ----------

unsafe fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..len.max(0) as usize])
}

unsafe extern "system" fn find_core_window(child: HWND, found: LPARAM) -> BOOL {
    let mut class = [0u16; 64];
    let len = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32);
    if String::from_utf16_lossy(&class[..len.max(0) as usize]) == "Windows.UI.Core.CoreWindow" {
        *(found as *mut HWND) = child;
        return 0;
    }
    1
}

unsafe fn process_name(hwnd: HWND) -> String {
    let mut inner: HWND = null_mut();
    EnumChildWindows(hwnd, Some(find_core_window), &mut inner as *mut HWND as LPARAM);
    let mut pid = 0;
    GetWindowThreadProcessId(if inner.is_null() { hwnd } else { inner }, &mut pid);
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return String::new();
    }
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(process);
    if ok == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit('\\').next().unwrap_or("").to_lowercase()
}

/// Neither a title bar nor a resizable border.
unsafe fn is_borderless(hwnd: HWND) -> bool {
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    style & WS_CAPTION != WS_CAPTION && style & WS_THICKFRAME == 0
}

unsafe fn window_size(hwnd: HWND) -> (i32, i32) {
    let mut r: RECT = mem::zeroed();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return (0, 0);
    }
    (r.right - r.left, r.bottom - r.top)
}

unsafe fn center_window(hwnd: HWND, forced: bool) {
    if IsZoomed(hwnd) != 0 {
        return;
    }
    let (w, h) = window_size(hwnd);
    if w <= 0 || h <= 0 || (!forced && is_borderless(hwnd)) {
        return;
    }
    let mut info: MONITORINFO = mem::zeroed();
    info.cbSize = mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
        return;
    }
    // A borderless window filling the screen is fullscreen: moving it would break that
    let screen = info.rcMonitor;
    if is_borderless(hwnd) && w >= screen.right - screen.left && h >= screen.bottom - screen.top {
        return;
    }
    let respect = SETTINGS.with_borrow(|s| s.respect_taskbar);
    let area = if respect { info.rcWork } else { info.rcMonitor };
    let x = area.left + (area.right - area.left - w) / 2;
    let y = area.top + (area.bottom - area.top - h) / 2;
    SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let ok = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut _, 4);
    ok == 0 && cloaked != 0
}

unsafe fn schedule(hwnd: isize, delay_ms: u32, first: bool) {
    let id = SetTimer(null_mut(), 0, delay_ms, Some(on_timer));
    if id != 0 {
        PENDING.with_borrow_mut(|p| p.insert(id, (hwnd, first)));
    }
}

/// Runs shortly after a window appears, once it has settled.
unsafe extern "system" fn on_timer(_: HWND, _: u32, id: usize, _: u32) {
    KillTimer(null_mut(), id);
    let Some((key, first)) = PENDING.with_borrow_mut(|p| p.remove(&id)) else { return };
    let hwnd = key as HWND;
    if IsWindow(hwnd) == 0 {
        return;
    }
    load_config();
    let title = window_title(hwnd);
    let ignored = DEFAULT_IGNORE_TITLES.contains(&title.as_str())
        || SETTINGS.with_borrow(|s| s.titles.contains(&title));
    let exe = process_name(hwnd);
    if ignored || is_listed(blacklist_path(), &exe) {
        return;
    }
    center_window(hwnd, is_listed(whitelist_path(), &exe));
    if first {
        schedule(key, 350, false); // some apps restore their old position late
    }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _thread: u32, _time: u32,
) {
    if hwnd.is_null() || object != OBJID_WINDOW || child != 0 {
        return;
    }
    let key = hwnd as isize;
    if event == EVENT_OBJECT_DESTROY {
        SEEN.with_borrow_mut(|s| s.remove(&key)); // Windows can reuse handles
        return;
    }
    if !matches!(event, EVENT_OBJECT_SHOW | EVENT_OBJECT_NAMECHANGE | EVENT_OBJECT_UNCLOAKED)
        || SEEN.with_borrow(|s| s.contains(&key))
    {
        return;
    }
    // Not ready yet: leave it unmarked so that a later event can pick it up
    if GetAncestor(hwnd, GA_ROOT) != hwnd
        || IsWindowVisible(hwnd) == 0
        || is_cloaked(hwnd)
        || window_title(hwnd).is_empty()
    {
        return;
    }
    SEEN.with_borrow_mut(|s| s.insert(key));
    schedule(key, 100, true);
}

unsafe extern "system" fn remember_window(hwnd: HWND, _: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd) != 0 {
        SEEN.with_borrow_mut(|s| s.insert(hwnd as isize));
    }
    1
}

// ---------- tray ----------

unsafe fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = mem::zeroed();
    data.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data
}

unsafe fn update_tray(hwnd: HWND, action: NOTIFY_ICON_MESSAGE) {
    let mut data = tray_data(hwnd);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = LoadIconW(GetModuleHandleW(null()), 1 as *const u16);
    let tip = if SETTINGS.with_borrow(|s| s.respect_taskbar) {
        "Center-Windows (work area)"
    } else {
        "Center-Windows (full monitor)"
    };
    for (slot, c) in data.szTip.iter_mut().zip(wide(tip)) {
        *slot = c;
    }
    Shell_NotifyIconW(action, &data);
}

unsafe fn add_item(menu: HMENU, flags: u32, id: usize, text: &str) {
    AppendMenuW(menu, flags, id, wide(text).as_ptr());
}

unsafe fn show_menu(hwnd: HWND) {
    load_config();
    let respect = SETTINGS.with_borrow(|s| s.respect_taskbar);
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    let mode = CreatePopupMenu();
    add_item(mode, check(respect), ID_WORK_AREA, "Center within work area (respect taskbar)");
    add_item(mode, check(!respect), ID_FULL_MONITOR, "Center on full monitor (ignore taskbar)");
    let menu = CreatePopupMenu();
    add_item(menu, MF_POPUP, mode as usize, "Centering mode");
    add_item(menu, MF_STRING, ID_EXE_LIST, "Edit executable blacklist");
    add_item(menu, MF_STRING, ID_TITLE_LIST, "Edit window title blacklist");
    add_item(menu, MF_STRING, ID_WHITELIST, "Edit executable whitelist");
    add_item(menu, MF_STRING, ID_GITHUB, "Github Repo");
    add_item(menu, MF_STRING, ID_DONATE, "Donate");
    let autostart = autostart_enabled();
    add_item(menu, check(autostart), ID_AUTOSTART, "Start with Windows");
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    add_item(menu, MF_STRING, ID_QUIT, "Quit");

    let mut point = POINT { x: 0, y: 0 };
    GetCursorPos(&mut point);
    SetForegroundWindow(hwnd); // lets the menu close when clicking elsewhere
    let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, null());
    DestroyMenu(menu); // also destroys the submenu
    match choice as usize {
        ID_WORK_AREA | ID_FULL_MONITOR => {
            set_respect_taskbar(choice as usize == ID_WORK_AREA);
            update_tray(hwnd, NIM_MODIFY);
        }
        ID_EXE_LIST => edit(blacklist_path()),
        ID_TITLE_LIST => edit(config_path()),
        ID_WHITELIST => edit(whitelist_path()),
        ID_GITHUB => open("https://github.com/red9350/Center-Windows_rust"),
        ID_DONATE => open("https://www.paypal.com/paypalme/basigraphics"),
        ID_AUTOSTART => set_autostart(!autostart),
        ID_QUIT => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

fn edit(path: PathBuf) {
    ensure_files();
    let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
}

unsafe fn open(url: &str) {
    ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), null(), null(), SW_SHOWNORMAL);
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            if matches!(lparam as u32, WM_LBUTTONUP | WM_RBUTTONUP) {
                show_menu(hwnd);
            }
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd));
            PostQuitMessage(0);
            0
        }
        // Explorer restarted: put the icon back
        m if m == TASKBAR_CREATED.get() && m != 0 => {
            update_tray(hwnd, NIM_ADD);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        SetProcessDPIAware();
        ensure_files();
        load_config();
        EnumWindows(Some(remember_window), 0);

        let class = wide("CenterWindowsTray");
        let mut wc: WNDCLASSW = mem::zeroed();
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = GetModuleHandleW(null());
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        TASKBAR_CREATED.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let hwnd = CreateWindowExW(
            0, class.as_ptr(), null(), WS_OVERLAPPED, 0, 0, 0, 0,
            null_mut(), null_mut(), wc.hInstance, null(),
        );
        if hwnd.is_null() {
            return;
        }
        update_tray(hwnd, NIM_ADD);

        let hooks = [
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_SHOW),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED),
        ]
        .map(|(from, to)| {
            SetWinEventHook(from, to, null_mut(), Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT)
        });
        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for hook in hooks {
            UnhookWinEvent(hook);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn autostart_toggles() {
        unsafe {
            super::set_autostart(false);
            assert!(!super::autostart_enabled());
            super::set_autostart(true);
            assert!(super::autostart_enabled());
            super::set_autostart(false);
            assert!(!super::autostart_enabled());
        }
    }
}
