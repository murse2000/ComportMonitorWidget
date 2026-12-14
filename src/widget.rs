//! 메인 위젯 창 + 트레이 아이콘 + 메뉴 + 업데이트 오케스트레이션.

use std::collections::VecDeque;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, ScreenToClient, HDC, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_RESPECT_QUIET_TIME,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::demo::{self, DemoMode};
use crate::layout::Layout;
use crate::paint::{paint_widget, Hot, WidgetModel};
use crate::ports::{self, PortInfo, PortSnapshot};
use crate::settings;
use crate::startup;
use crate::theme::*;
use crate::update::{self, ReleaseInfo, UpdateError};
use crate::update_dialog;
use crate::window::{self, LoadedIcon};
use crate::winutil::to_wide;

pub const CLASS_NAME: &str = "ComportMonitorWidgetMain";
pub const WINDOW_TITLE: &str = "COM 포트 모니터";
const TRAY_UID: u32 = 1;

const WM_TRAY: u32 = WM_APP + 1;
const WM_PORTS_READY: u32 = WM_APP + 2;
const WM_UPDATE_CHECKED: u32 = WM_APP + 3;
const WM_SHOW_WIDGET: u32 = WM_APP + 32;

const TIMER_REFRESH: usize = 1;
const TIMER_NEW_PORTS: usize = 2;
const TIMER_STARTUP_UPDATE: usize = 3;
const TIMER_PERIODIC_UPDATE: usize = 4;
const TIMER_PERIODIC_PORTS: usize = 5;
const TIMER_TRAY_CLICK: usize = 6;

const CMD_TOGGLE: u32 = 101;
const CMD_REFRESH: u32 = 102;
const CMD_UPDATE: u32 = 103;
const CMD_TOPMOST: u32 = 104;
const CMD_STARTUP: u32 = 105;
const CMD_EXIT: u32 = 106;

const WM_MOUSELEAVE_CONST: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_PRINTCLIENT: u32 = 0x0318;
const TME_LEAVE_CONST: u32 = 2;
const DBT_DEVICEARRIVAL: u32 = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: u32 = 0x8004;
const VK_ESCAPE_KEY: usize = 0x1B;
const VK_CONTROL_KEY: i32 = 0x11;
const KEY_R: usize = 0x52;

struct UpdateCheckPayload {
    manual: bool,
    result: Result<Option<ReleaseInfo>, UpdateError>,
}

/// 워커 스레드 → UI 스레드 전달용 메시지. lParam 포인터 대신 큐로 소유권을 옮긴다.
enum WidgetMail {
    Ports(PortSnapshot),
    UpdateChecked(UpdateCheckPayload),
    Declined(String),
}

static MAILBOX: Mutex<VecDeque<WidgetMail>> = Mutex::new(VecDeque::new());

fn post_mail(hwnd: HWND, msg: u32, mail: WidgetMail) {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return;
        }
        MAILBOX
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(mail);
        let _ = PostMessageW(hwnd, msg, 0, 0);
    }
}

/// 큐에서 특정 종류의 메시지만 꺼낸다.
fn take_mails<T>(mut extract: impl FnMut(WidgetMail) -> Result<T, WidgetMail>) -> Vec<T> {
    let mut queue = MAILBOX.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = Vec::new();
    let mut keep = VecDeque::new();
    while let Some(mail) = queue.pop_front() {
        match extract(mail) {
            Ok(value) => found.push(value),
            Err(mail) => keep.push_back(mail),
        }
    }
    *queue = keep;
    found
}

/// 업데이트 대화상자에서 "나중에"를 선택했을 때 위젯으로 태그를 전달한다.
pub(crate) fn post_declined(owner: HWND, tag: String) {
    post_mail(owner, update_dialog::WM_APP_DLG_DECLINED, WidgetMail::Declined(tag));
}

struct App {
    hwnd: HWND,
    demo: DemoMode,
    scale: f32,
    layout: Layout,
    ports: Vec<PortInfo>,
    ports_error: Option<String>,
    known_ports: std::collections::HashSet<String>,
    initialized: bool,
    new_ports: std::collections::HashSet<String>,
    new_port_expiry: Option<Instant>,
    scroll: f32,
    hover: Hot,
    pressed: Hot,
    mouse_tracked: bool,
    exiting: bool,
    tray_icon: Option<LoadedIcon>,
    tray_added: bool,
    always_on_top: bool,
    update: Option<ReleaseInfo>,
    skipped_update: Option<String>,
    checking_update: bool,
    update_check_manual: bool,
    dialog_open: bool,
    refresh_running: bool,
    refresh_again: bool,
    has_saved_position: bool,
    first_layout_applied: bool,
    suppress_next_tray_up: bool,
    taskbar_created_msg: u32,
}

pub fn run_app(demo: DemoMode) -> i32 {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class_name = to_wide(CLASS_NAME);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = class_name.as_ptr();
        if RegisterClassExW(&wc) == 0 {
            return 1;
        }

        let title = to_wide(WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            360,
            190,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return 1;
        }

        let app = Box::new(App::new(hwnd, demo));
        let ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        (*ptr).initialize();

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnregisterClassW(class_name.as_ptr(), hinst);
        // DestroyWindow 이후에도 &mut App 빌림이 끝날 때까지 Box를 유지한 뒤 여기서 해제한다.
        drop(Box::from_raw(ptr));
        MAILBOX.lock().unwrap_or_else(|e| e.into_inner()).clear();
        msg.wParam as i32
    }
}

fn copy_wide<const N: usize>(dest: &mut [u16; N], text: &str) {
    dest.fill(0);
    let mut i = 0usize;
    for ch in text.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if i + encoded.len() >= N {
            break;
        }
        dest[i..i + encoded.len()].copy_from_slice(encoded);
        i += encoded.len();
    }
    if N > 0 {
        dest[i.min(N - 1)] = 0;
    }
}

fn show_message(hwnd: HWND, title: &str, text: &str, flags: u32) {
    unsafe {
        let title = to_wide(title);
        let text = to_wide(text);
        MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), flags);
    }
}

fn cursor_screen() -> POINT {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    pt
}

fn cursor_logical_client(hwnd: HWND, scale: f32) -> (f32, f32) {
    let mut pt = cursor_screen();
    unsafe { ScreenToClient(hwnd, &mut pt) };
    (pt.x as f32 / scale, pt.y as f32 / scale)
}

fn pixel_size(layout: &Layout, scale: f32) -> (i32, i32) {
    (
        (layout.width * scale).round() as i32,
        (layout.height * scale).round() as i32,
    )
}

impl App {
    fn new(hwnd: HWND, demo: DemoMode) -> Self {
        Self {
            hwnd,
            demo,
            scale: 1.0,
            layout: Layout::compute(0, false, 0.0),
            ports: Vec::new(),
            ports_error: None,
            known_ports: std::collections::HashSet::new(),
            initialized: false,
            new_ports: std::collections::HashSet::new(),
            new_port_expiry: None,
            scroll: 0.0,
            hover: Hot::None,
            pressed: Hot::None,
            mouse_tracked: false,
            exiting: false,
            tray_icon: None,
            tray_added: false,
            always_on_top: true,
            update: None,
            skipped_update: None,
            checking_update: false,
            update_check_manual: false,
            dialog_open: false,
            refresh_running: false,
            refresh_again: false,
            has_saved_position: false,
            first_layout_applied: false,
            suppress_next_tray_up: false,
            taskbar_created_msg: 0,
        }
    }

    fn initialize(&mut self) {
        let saved = settings::load();
        self.always_on_top = saved.always_on_top.unwrap_or(true);
        self.skipped_update = saved.skipped_update;
        if !self.always_on_top {
            window::set_topmost(self.hwnd, false);
        } else {
            window::set_topmost(self.hwnd, true);
        }

        self.scale = window::scale_of(self.hwnd);
        self.layout = Layout::compute(0, false, 0.0);
        let (w, h) = pixel_size(&self.layout, self.scale);
        self.has_saved_position = saved.position.is_some();
        let (x, y) = match saved.position {
            Some((x, y)) if window::intersects_any_monitor(x, y, w, h) => {
                window::clamp_to_work_area(x, y, w, h)
            }
            _ => {
                let area = window::primary_work_area();
                let margin = (18.0 * self.scale).round() as i32;
                (area.right - w - margin, area.bottom - h - margin)
            }
        };
        unsafe {
            SetWindowPos(self.hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        window::apply_rounded_chrome(self.hwnd, (16.0 * self.scale).round() as i32, BORDER_DWM);
        window::allow_dark_window(self.hwnd);

        if let Some((demo_ports, demo_release)) = demo::build(self.demo) {
            self.initialized = true;
            self.ports = demo_ports;
            self.known_ports = self.ports.iter().map(|p| p.port.clone()).collect();
            if let Some(release) = demo_release {
                self.skipped_update = Some(release.tag.clone());
                self.update = Some(release);
            }
            self.apply_layout();
        }

        self.taskbar_created_msg = unsafe { RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()) };
        self.tray_icon = Some(window::load_app_icon(0));
        self.add_tray_icon();
        self.update_tray_tooltip();
        if self.demo == DemoMode::None {
            if let Some(message) = update::cleanup_update_dirs() {
                self.show_balloon(
                    "업데이트 알림",
                    &message,
                    NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
                );
            }
        }

        unsafe {
            ShowWindow(self.hwnd, if self.demo == DemoMode::None { SW_SHOWNOACTIVATE } else { SW_SHOW });
        }
        if self.demo == DemoMode::None {
            unsafe {
                let hwnd = self.hwnd;
                SetTimer(hwnd, TIMER_STARTUP_UPDATE, 3500, None);
                SetTimer(hwnd, TIMER_PERIODIC_UPDATE, 6 * 60 * 60 * 1000, None);
                SetTimer(hwnd, TIMER_PERIODIC_PORTS, 12_000, None);
            }
            self.spawn_port_refresh();
        } else if self.demo == DemoMode::Dialog {
            self.open_update_dialog();
        }
    }

    fn add_tray_icon(&mut self) {
        let Some(icon) = &self.tray_icon else { return };
        if icon.handle.is_null() {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon.handle;
            copy_wide(&mut nid.szTip, WINDOW_TITLE);
            self.tray_added = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
        }
    }

    fn remove_tray(&mut self) {
        if self.tray_added {
            unsafe {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd;
                nid.uID = TRAY_UID;
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.tray_added = false;
        }
        // LoadedIcon의 Drop이 소유한 HICON을 DestroyIcon으로 해제한다.
        self.tray_icon.take();
    }

    fn update_tray_tooltip(&mut self) {
        if !self.tray_added {
            return;
        }
        let mut tip = String::from(WINDOW_TITLE);
        if self.ports.is_empty() {
            if self.ports_error.is_some() {
                tip.push_str("\n포트 정보를 읽지 못했습니다");
            } else {
                tip.push_str("\n연결된 포트 없음");
            }
        } else {
            let errors = self.ports.iter().filter(|p| p.is_error()).count();
            tip.push_str(&format!("\n{}개 연결", self.ports.len()));
            if errors > 0 {
                tip.push_str(&format!(" · 오류 {errors}개"));
            }
        }
        if let Some(release) = &self.update {
            tip.push_str(&format!("\n새 버전 {} 사용 가능", release.tag));
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_TIP;
            copy_wide(&mut nid.szTip, &tip);
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn show_balloon(&self, title: &str, body: &str, info_flags: u32) {
        if !self.tray_added {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_INFO;
            copy_wide(&mut nid.szInfoTitle, title);
            copy_wide(&mut nid.szInfo, body);
            nid.dwInfoFlags = info_flags;
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn spawn_port_refresh(&mut self) {
        if self.exiting || self.demo != DemoMode::None {
            return;
        }
        if self.refresh_running {
            self.refresh_again = true;
            return;
        }
        self.refresh_running = true;
        let hwnd_addr = self.hwnd as usize;
        thread::spawn(move || {
            let snapshot = ports::read_ports();
            post_mail(hwnd_addr as HWND, WM_PORTS_READY, WidgetMail::Ports(snapshot));
        });
    }

    fn on_ports_ready(&mut self, snapshot: PortSnapshot) {
        self.refresh_running = false;
        let new_detected: Vec<PortInfo> = if self.initialized {
            snapshot
                .ports
                .iter()
                .filter(|p| !self.known_ports.contains(&p.port))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let first_snapshot = !self.initialized;
        self.initialized = true;
        self.known_ports = snapshot.ports.iter().map(|p| p.port.clone()).collect();

        let changed = first_snapshot
            || self.ports != snapshot.ports
            || self.ports_error != snapshot.error;
        self.ports = snapshot.ports;
        self.ports_error = snapshot.error;

        if !new_detected.is_empty() {
            for port in &new_detected {
                self.new_ports.insert(port.port.clone());
            }
            self.new_port_expiry = Some(Instant::now() + Duration::from_millis(2200));
            unsafe {
                SetTimer(self.hwnd, TIMER_NEW_PORTS, 100, None);
            }
            let visible = unsafe { IsWindowVisible(self.hwnd) != 0 };
            if !visible {
                let lines: Vec<String> = new_detected
                    .iter()
                    .take(4)
                    .map(|p| format!("{} · {}", p.port, p.name))
                    .collect();
                let mut body = lines.join("\n");
                if new_detected.len() > 4 {
                    body.push_str(&format!("\n외 {}개", new_detected.len() - 4));
                }
                self.show_balloon(
                    "새 COM 포트 감지",
                    &body,
                    NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
                );
            }
        }

        if changed {
            self.apply_layout();
            self.update_tray_tooltip();
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
        } else if !new_detected.is_empty() {
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
        }

        if self.refresh_again {
            self.refresh_again = false;
            self.spawn_port_refresh();
        }
    }

    fn apply_layout(&mut self) {
        let new_layout = Layout::compute(self.ports.len(), self.update.is_some(), self.scroll);
        self.scroll = self.scroll.clamp(0.0, new_layout.max_scroll);
        self.layout = new_layout;
        let (w, h) = pixel_size(&self.layout, self.scale);
        let margin = (18.0 * self.scale).round() as i32;
        let area = window::primary_work_area();
        let first = !self.first_layout_applied;
        self.first_layout_applied = true;
        unsafe {
            let mut rect: RECT = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut rect);
            let old_w = rect.right - rect.left;
            let old_h = rect.bottom - rect.top;
            let (x, y) = if first && !self.has_saved_position {
                // 최초 실행: 실제 내용 높이에 맞춰 우하단에 정확히 배치.
                (area.right - w - margin, area.bottom - h - margin)
            } else if first {
                // 저장된 위치는 좌상단 기준으로 유지해 실행할 때마다 위로 밀리지 않게 한다.
                window::clamp_to_work_area(rect.left, rect.top, w, h)
            } else {
                // 실행 중 내용 높이가 바뀌면 하단을 고정한 채 성장/축소.
                window::clamp_to_work_area(rect.left, rect.bottom - h, w, h)
            };
            if x != rect.left || y != rect.top || old_w != w || old_h != h {
                SetWindowPos(self.hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                window::apply_rounded_chrome(
                    self.hwnd,
                    (16.0 * self.scale).round() as i32,
                    BORDER_DWM,
                );
                if self.demo == DemoMode::None {
                    settings::save_position(x, y);
                }
            }
        }
    }

    fn hide_widget(&mut self) {
        unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    fn show_widget(&mut self) {
        if let Some((w, h)) = window::window_width_height(self.hwnd) {
            unsafe {
                let mut rect: RECT = std::mem::zeroed();
                GetWindowRect(self.hwnd, &mut rect);
                let (x, y) = if window::intersects_any_monitor(rect.left, rect.top, w, h) {
                    window::clamp_to_work_area(rect.left, rect.top, w, h)
                } else {
                    let area = window::primary_work_area();
                    let margin = (18.0 * self.scale).round() as i32;
                    (area.right - w - margin, area.bottom - h - margin)
                };
                if x != rect.left || y != rect.top {
                    SetWindowPos(self.hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
                ShowWindow(self.hwnd, SW_SHOW);
                SetForegroundWindow(self.hwnd);
            }
        }
        self.spawn_port_refresh();
    }

    fn toggle_widget(&mut self) {
        let visible = unsafe { IsWindowVisible(self.hwnd) != 0 };
        if visible {
            self.hide_widget();
        } else {
            self.show_widget();
        }
    }

    fn begin_exit(&mut self) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        self.remove_tray();
        unsafe { DestroyWindow(self.hwnd) };
    }

    fn spawn_update_check(&mut self, manual: bool) {
        if self.exiting || self.demo != DemoMode::None {
            return;
        }
        if manual {
            self.update_check_manual = true;
        }
        if self.checking_update {
            return;
        }
        self.checking_update = true;
        let hwnd_addr = self.hwnd as usize;
        let current = update::current_version();
        thread::spawn(move || {
            let result = update::check_latest(&current);
            post_mail(
                hwnd_addr as HWND,
                WM_UPDATE_CHECKED,
                WidgetMail::UpdateChecked(UpdateCheckPayload { manual, result }),
            );
        });
    }

    fn on_update_checked(&mut self, payload: UpdateCheckPayload) {
        self.checking_update = false;
        let manual = payload.manual || self.update_check_manual;
        self.update_check_manual = false;

        match payload.result {
            Ok(Some(release)) => {
                let tag = release.tag.clone();
                self.update = Some(release);
                self.apply_layout();
                self.update_tray_tooltip();
                unsafe { InvalidateRect(self.hwnd, null(), 0) };

                let skipped = self.skipped_update.as_deref() == Some(tag.as_str());
                let should_auto = !manual && !skipped;
                if !self.dialog_open && (manual || should_auto) {
                    self.open_update_dialog();
                }
            }
            Ok(None) => {
                if self.update.is_some() {
                    self.update = None;
                    self.apply_layout();
                    self.update_tray_tooltip();
                    unsafe { InvalidateRect(self.hwnd, null(), 0) };
                }
                if manual {
                    show_message(
                        self.hwnd,
                        "업데이트 확인",
                        &format!(
                            "최신 버전을 사용 중입니다.\n현재 버전 v{}",
                            update::current_version().label()
                        ),
                        MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
                    );
                }
            }
            Err(error) => {
                if manual {
                    show_message(
                        self.hwnd,
                        "업데이트 확인",
                        &format!("업데이트를 확인하지 못했습니다.\n{error}"),
                        MB_OK | MB_ICONWARNING | MB_TOPMOST,
                    );
                }
            }
        }
    }

    fn open_update_dialog(&mut self) {
        let Some(release) = self.update.clone() else {
            return;
        };
        let demo = self.demo != DemoMode::None;
        if update_dialog::is_open() {
            self.dialog_open = true;
            let _ = update_dialog::open(self.hwnd, &release, update::current_version(), demo);
            return;
        }
        if update_dialog::open(self.hwnd, &release, update::current_version(), demo) {
            self.dialog_open = true;
        }
    }

    fn append_item(menu: HMENU, id: u32, label: &str, flags: u32) {
        let wide = to_wide(label);
        unsafe {
            AppendMenuW(menu, flags, id as usize, wide.as_ptr());
        }
    }

    fn show_context_menu(&mut self, x: i32, y: i32) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let visible = IsWindowVisible(self.hwnd) != 0;
            if visible {
                Self::append_item(menu, CMD_TOGGLE, "위젯 숨기기", MF_STRING);
            } else {
                Self::append_item(menu, CMD_TOGGLE, "위젯 표시", MF_STRING);
            }
            Self::append_item(menu, CMD_REFRESH, "지금 새로고침\tCtrl+R", MF_STRING);
            let update_label = match &self.update {
                Some(release) => format!("업데이트 {} 설치...", release.tag),
                None => "업데이트 확인...".to_string(),
            };
            let update_flags = if self.checking_update && self.update.is_none() {
                MF_STRING | MF_GRAYED
            } else {
                MF_STRING
            };
            Self::append_item(menu, CMD_UPDATE, &update_label, update_flags);
            AppendMenuW(menu, MF_SEPARATOR, 0, null());

            let topmost_flags = if self.always_on_top {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            Self::append_item(menu, CMD_TOPMOST, "항상 위", topmost_flags);
            let startup_enabled = startup::is_startup_enabled();
            let startup_flags = if startup_enabled {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            Self::append_item(menu, CMD_STARTUP, "Windows 시작 시 자동 실행", startup_flags);
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            Self::append_item(menu, CMD_EXIT, "종료", MF_STRING);

            SetForegroundWindow(self.hwnd);
            window::allow_dark_window(self.hwnd);
            let command = TrackPopupMenuEx(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                x,
                y,
                self.hwnd,
                null(),
            ) as u32;
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            self.handle_command(command);
        }
    }

    fn handle_command(&mut self, command: u32) {
        match command {
            CMD_TOGGLE => self.toggle_widget(),
            CMD_REFRESH => {
                self.spawn_port_refresh();
            }
            CMD_UPDATE => {
                if self.update.is_some() {
                    self.open_update_dialog();
                } else {
                    self.spawn_update_check(true);
                }
            }
            CMD_TOPMOST => {
                self.always_on_top = !self.always_on_top;
                window::set_topmost(self.hwnd, self.always_on_top);
                if self.demo == DemoMode::None {
                    settings::save_always_on_top(self.always_on_top);
                }
            }
            CMD_STARTUP => {
                if self.demo != DemoMode::None {
                    show_message(
                        self.hwnd,
                        "시작 프로그램 설정",
                        "데모 모드에서는 자동 실행 설정을 변경하지 않습니다.",
                        MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
                    );
                    return;
                }
                let enabled = startup::is_startup_enabled();
                if let Err(error) = startup::set_startup(!enabled) {
                    show_message(
                        self.hwnd,
                        "시작 프로그램 설정",
                        &error,
                        MB_OK | MB_ICONWARNING | MB_TOPMOST,
                    );
                }
            }
            CMD_EXIT => self.begin_exit(),
            _ => {}
        }
    }

    fn handle_tray_event(&mut self, event: u32) {
        match event {
            WM_LBUTTONUP => {
                if self.suppress_next_tray_up {
                    self.suppress_next_tray_up = false;
                } else {
                    unsafe {
                        SetTimer(self.hwnd, TIMER_TRAY_CLICK, 230, None);
                    }
                }
            }
            WM_LBUTTONDBLCLK => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_TRAY_CLICK);
                }
                // 더블클릭 뒤 따라오는 두 번째 WM_LBUTTONUP이 토글 타이머를 다시 걸지 않게 한다.
                self.suppress_next_tray_up = true;
                self.show_widget();
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let pt = cursor_screen();
                self.show_context_menu(pt.x, pt.y);
            }
            NIN_BALLOONUSERCLICK => {
                self.show_widget();
            }
            _ => {}
        }
    }

    fn hit_test(&self, lx: f32, ly: f32) -> Hot {
        if self.layout.hide_button.contains(lx, ly) {
            Hot::Hide
        } else if self.layout.menu_button.contains(lx, ly) {
            Hot::Menu
        } else if self
            .layout
            .banner
            .map(|banner| banner.contains(lx, ly))
            .unwrap_or(false)
        {
            Hot::Banner
        } else {
            Hot::None
        }
    }

    fn paint_to_hdc(&self, hdc: HDC) {
        unsafe {
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut client);
            let (w, h) = (client.right - client.left, client.bottom - client.top);
            let model = WidgetModel {
                ports: &self.ports,
                ports_error: self.ports_error.as_deref(),
                new_ports: &self.new_ports,
                scroll: self.scroll,
                hover: self.hover,
                pressed: self.pressed,
                update_version: self.update.as_ref().map(|r| r.tag.as_str()),
            };
            crate::gfx::paint_buffered(hdc, w, h, |canvas| {
                paint_widget(canvas, &model, &self.layout, self.scale);
            });
        }
    }

    fn handle_message(&mut self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if self.taskbar_created_msg != 0 && msg == self.taskbar_created_msg {
            // Explorer 재시작 후 트레이 아이콘을 다시 등록한다.
            self.tray_added = false;
            self.add_tray_icon();
            self.update_tray_tooltip();
            return 0;
        }
        match msg {
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    self.paint_to_hdc(hdc);
                    EndPaint(hwnd, &ps);
                }
                0
            }
            WM_PRINTCLIENT => {
                self.paint_to_hdc(wparam as HDC);
                0
            }
            WM_CAPTURECHANGED => {
                if self.pressed != Hot::None {
                    self.pressed = Hot::None;
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_MOUSEMOVE => {
                let (lx, ly) = cursor_logical_client(hwnd, self.scale);
                let hot = self.hit_test(lx, ly);
                if hot != self.hover {
                    self.hover = hot;
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                if !self.mouse_tracked {
                    unsafe {
                        let mut track: TRACKMOUSEEVENT = std::mem::zeroed();
                        track.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                        track.dwFlags = TME_LEAVE_CONST;
                        track.hwndTrack = hwnd;
                        TrackMouseEvent(&mut track);
                    }
                    self.mouse_tracked = true;
                }
                0
            }
            WM_MOUSELEAVE_CONST => {
                self.mouse_tracked = false;
                if self.hover != Hot::None {
                    self.hover = Hot::None;
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                0
            }
            WM_LBUTTONDOWN => {
                let (lx, ly) = cursor_logical_client(hwnd, self.scale);
                let hot = self.hit_test(lx, ly);
                if hot != Hot::None {
                    self.pressed = hot;
                    unsafe {
                        SetCapture(hwnd);
                        InvalidateRect(hwnd, null(), 0);
                    }
                } else {
                    unsafe {
                        ReleaseCapture();
                        SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                if self.pressed != Hot::None {
                    unsafe { ReleaseCapture() };
                    let (lx, ly) = cursor_logical_client(hwnd, self.scale);
                    let hot = self.hit_test(lx, ly);
                    let was = self.pressed;
                    self.pressed = Hot::None;
                    if hot == was {
                        match was {
                            Hot::Hide => self.hide_widget(),
                            Hot::Menu => {
                                let pt = cursor_screen();
                                self.show_context_menu(pt.x, pt.y);
                            }
                            Hot::Banner => self.open_update_dialog(),
                            Hot::None => {}
                        }
                    }
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                0
            }
            WM_RBUTTONUP => {
                let pt = cursor_screen();
                self.show_context_menu(pt.x, pt.y);
                0
            }
            WM_MOUSEWHEEL => {
                if self.layout.max_scroll > 0.5 {
                    let delta = ((wparam >> 16) as u16 as i16) as f32;
                    self.scroll = (self.scroll - delta / 120.0 * 46.0)
                        .clamp(0.0, self.layout.max_scroll);
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                0
            }
            WM_KEYDOWN => {
                match wparam {
                    VK_ESCAPE_KEY => self.hide_widget(),
                    KEY_R => unsafe {
                        if GetKeyState(VK_CONTROL_KEY) < 0 {
                            self.spawn_port_refresh();
                        }
                    },
                    _ => {}
                }
                0
            }
            WM_DEVICECHANGE => {
                let event = wparam as u32;
                if matches!(event, DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE)
                {
                    unsafe {
                        SetTimer(hwnd, TIMER_REFRESH, 150, None);
                    }
                }
                1
            }
            WM_TIMER => {
                match wparam {
                    TIMER_REFRESH => {
                        unsafe { KillTimer(hwnd, TIMER_REFRESH) };
                        self.spawn_port_refresh();
                    }
                    TIMER_NEW_PORTS => {
                        let expired = self
                            .new_port_expiry
                            .map(|expiry| Instant::now() >= expiry)
                            .unwrap_or(true);
                        if expired {
                            self.new_ports.clear();
                            self.new_port_expiry = None;
                            unsafe { KillTimer(hwnd, TIMER_NEW_PORTS) };
                        }
                        unsafe { InvalidateRect(hwnd, null(), 0) };
                    }
                    TIMER_STARTUP_UPDATE => {
                        unsafe { KillTimer(hwnd, TIMER_STARTUP_UPDATE) };
                        self.spawn_update_check(false);
                    }
                    TIMER_PERIODIC_UPDATE => {
                        self.spawn_update_check(false);
                    }
                    TIMER_PERIODIC_PORTS => {
                        if !self.refresh_running {
                            self.spawn_port_refresh();
                        }
                    }
                    TIMER_TRAY_CLICK => {
                        unsafe { KillTimer(hwnd, TIMER_TRAY_CLICK) };
                        self.toggle_widget();
                    }
                    _ => {}
                }
                0
            }
            WM_TRAY => {
                self.handle_tray_event(lparam as u32);
                0
            }
            WM_PORTS_READY => {
                let snapshots = take_mails(|mail| match mail {
                    WidgetMail::Ports(snapshot) => Ok(snapshot),
                    other => Err(other),
                });
                for snapshot in snapshots {
                    self.on_ports_ready(snapshot);
                }
                0
            }
            WM_UPDATE_CHECKED => {
                let payloads = take_mails(|mail| match mail {
                    WidgetMail::UpdateChecked(payload) => Ok(payload),
                    other => Err(other),
                });
                for payload in payloads {
                    self.on_update_checked(payload);
                }
                0
            }
            update_dialog::WM_APP_DLG_RESTART => {
                self.begin_exit();
                0
            }
            update_dialog::WM_APP_DLG_CLOSED => {
                self.dialog_open = false;
                0
            }
            update_dialog::WM_APP_DLG_DECLINED => {
                let tags = take_mails(|mail| match mail {
                    WidgetMail::Declined(tag) => Ok(tag),
                    other => Err(other),
                });
                for tag in tags {
                    if self.demo == DemoMode::None {
                        settings::save_skipped_update(Some(&tag));
                    }
                    self.skipped_update = Some(tag);
                }
                0
            }
            WM_SHOW_WIDGET => {
                self.show_widget();
                0
            }
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                if wparam != 0 {
                    self.exiting = true;
                    self.remove_tray();
                    unsafe { DestroyWindow(hwnd) };
                }
                0
            }
            WM_CLOSE => {
                if self.exiting {
                    unsafe { DestroyWindow(hwnd) };
                } else {
                    self.hide_widget();
                }
                0
            }
            WM_EXITSIZEMOVE => {
                unsafe {
                    let mut rect: RECT = std::mem::zeroed();
                    if GetWindowRect(hwnd, &mut rect) != 0 {
                        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
                        let (x, y) = window::clamp_to_work_area(rect.left, rect.top, w, h);
                        if x != rect.left || y != rect.top {
                            SetWindowPos(hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        }
                        settings::save_position(x, y);
                    }
                }
                0
            }
            WM_DPICHANGED => {
                let new_dpi = ((wparam >> 16) & 0xffff) as u32;
                self.scale = if new_dpi > 0 {
                    new_dpi as f32 / 96.0
                } else {
                    window::scale_of(hwnd)
                };
                self.layout = Layout::compute(self.ports.len(), self.update.is_some(), self.scroll);
                let (w, h) = pixel_size(&self.layout, self.scale);
                unsafe {
                    let suggested = &*(lparam as *const RECT);
                    SetWindowPos(hwnd, null_mut(), suggested.left, suggested.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    window::apply_rounded_chrome(hwnd, (16.0 * self.scale).round() as i32, BORDER_DWM);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_DESTROY => {
                for timer in [
                    TIMER_REFRESH,
                    TIMER_NEW_PORTS,
                    TIMER_STARTUP_UPDATE,
                    TIMER_PERIODIC_UPDATE,
                    TIMER_PERIODIC_PORTS,
                    TIMER_TRAY_CLICK,
                ] {
                    unsafe { KillTimer(hwnd, timer) };
                }
                self.remove_tray();
                MAILBOX.lock().unwrap_or_else(|e| e.into_inner()).clear();
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        // Box<App> 해제는 DestroyWindow 호출 스택이 모두 끝난 뒤 run_app에서 수행한다.
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;
    app.handle_message(hwnd, msg, wparam, lparam)
}

/// 두 번째 인스턴스가 기존 위젯을 표시하도록 신호를 보낸다.
pub fn signal_existing_instance() -> bool {
    unsafe {
        let class_name = to_wide(CLASS_NAME);
        let hwnd = FindWindowW(class_name.as_ptr(), null());
        if hwnd.is_null() {
            return false;
        }
        PostMessageW(hwnd, WM_SHOW_WIDGET, 0, 0) != 0
    }
}


