//! 업데이트 안내/승인/다운로드 진행 대화상자 (커스텀 GDI+ 페인팅).

use std::cell::{Cell, RefCell};
use std::ptr::{null_mut, null};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, ScreenToClient, UpdateWindow, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, IsWindow,
    LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WNDCLASSEXW, CS_DROPSHADOW, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HTCAPTION, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCLBUTTONDOWN, WM_PAINT, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::gfx::{rgb, Canvas, TextAlign};
use crate::layout::Rect;
use crate::paint::paint_logo_mark;
use crate::theme::*;
use crate::update::{self, ReleaseInfo, Version};
use crate::window::{apply_rounded_chrome, center_on_owner_monitor, dpi_of, scale_of};
use crate::winutil::to_wide;

pub const UPDATE_CLASS: &str = "ComportMonitorWidgetUpdate";
pub const WM_APP_DLG_RESTART: u32 = WM_APP + 30;
pub const WM_APP_DLG_CLOSED: u32 = WM_APP + 31;
pub const WM_APP_DLG_DECLINED: u32 = WM_APP + 33;
const WM_APP_DLG_PROGRESS: u32 = WM_APP + 20;
const WM_APP_DLG_STAGE: u32 = WM_APP + 21;
const WM_APP_DLG_DONE: u32 = WM_APP + 22;

const DIALOG_W: f32 = 420.0;
const DIALOG_H: f32 = 460.0;
const CLOSE_RECT: Rect = Rect::new(DIALOG_W - 20.0 - 28.0, 16.0, 28.0, 28.0);
const NOTES_BOX: Rect = Rect::new(20.0, 148.0, DIALOG_W - 40.0, 184.0);
const TME_LEAVE: u32 = 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_PRINTCLIENT: u32 = 0x0318;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Btn {
    None,
    Close,
    Primary,
    Secondary,
}

enum DialogState {
    Prompt,
    Downloading { done: u64, total: u64 },
    Installing,
    Done,
    Error(String),
}

struct UpdateDialog {
    hwnd: HWND,
    owner: HWND,
    release: ReleaseInfo,
    current: Version,
    notes: String,
    state: DialogState,
    hover: Btn,
    pressed: Btn,
    scroll: f32,
    max_scroll: f32,
    cancel: Option<Arc<AtomicBool>>,
    progress: Arc<(AtomicU64, AtomicU64)>,
    outcome: Arc<Mutex<Option<Result<(), String>>>>,
    demo: bool,
    declined: bool,
    mouse_tracked: bool,
    scale: f32,
}

pub fn is_open() -> bool {
    unsafe { !find_window_exact(UPDATE_CLASS).is_null() }
}

unsafe fn find_window_exact(class: &str) -> HWND {
    let class_wide = to_wide(class);
    windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(class_wide.as_ptr(), null())
}

/// 업데이트 대화상자를 연다. 이미 열려 있으면 앞으로 가져온다.
pub fn open(owner: HWND, release: &ReleaseInfo, current: Version, demo: bool) -> bool {
    unsafe {
        let existing = find_window_exact(UPDATE_CLASS);
        if !existing.is_null() {
            ShowWindow(existing, SW_SHOW);
            SetForegroundWindow(existing);
            return false;
        }

        let hinst = GetModuleHandleW(null());
        let class_name = to_wide(UPDATE_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW;
        wc.lpfnWndProc = Some(dialog_proc);
        wc.hInstance = hinst;
        wc.hIcon = null_mut();
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassExW(&wc);

        let title = to_wide("업데이트 - COM 포트 모니터");
        let dialog = Box::new(UpdateDialog {
            hwnd: null_mut(),
            owner,
            release: release.clone(),
            current,
            notes: prepare_notes(&release.body),
            state: DialogState::Prompt,
            hover: Btn::None,
            pressed: Btn::None,
            scroll: 0.0,
            max_scroll: 0.0,
            cancel: None,
            progress: Arc::new((AtomicU64::new(0), AtomicU64::new(0))),
            outcome: Arc::new(Mutex::new(None)),
            demo,
            declined: false,
            mouse_tracked: false,
            scale: 1.0,
        });
        let ptr = Box::into_raw(dialog);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            420,
            460,
            owner,
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(ptr));
            // 창이 만들어지지 않았으므로 WM_NCDESTROY도 오지 않는다.
            let _ = ptr;
            return false;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        {
            let app = &mut *ptr;
            app.hwnd = hwnd;
            app.scale = scale_of(hwnd);
            let w = (DIALOG_W * app.scale).round() as i32;
            let h = (DIALOG_H * app.scale).round() as i32;
            let (x, y) = center_on_owner_monitor(owner, w, h);
            SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            apply_rounded_chrome(hwnd, (16.0 * app.scale).round() as i32, BORDER_DWM);
        }
        crate::window::allow_dark_window(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        true
    }
}

unsafe fn cursor_logical(hwnd: HWND, scale: f32) -> (f32, f32) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    ScreenToClient(hwnd, &mut pt);
    (pt.x as f32 / scale, pt.y as f32 / scale)
}

fn buttons_for(state: &DialogState) -> Vec<(Btn, &'static str, Rect)> {
    let mut list = Vec::new();
    match state {
        DialogState::Prompt => {
            let primary = Rect::new(DIALOG_W - 20.0 - 128.0, 404.0, 128.0, 36.0);
            let secondary = Rect::new(primary.x - 10.0 - 84.0, 404.0, 84.0, 36.0);
            list.push((Btn::Secondary, "나중에", secondary));
            list.push((Btn::Primary, "업데이트 설치", primary));
        }
        DialogState::Downloading { .. } => {
            list.push((Btn::Secondary, "취소", Rect::new(DIALOG_W - 20.0 - 84.0, 404.0, 84.0, 36.0)));
        }
        DialogState::Error(_) => {
            let primary = Rect::new(DIALOG_W - 20.0 - 112.0, 404.0, 112.0, 36.0);
            let secondary = Rect::new(primary.x - 10.0 - 80.0, 404.0, 80.0, 36.0);
            list.push((Btn::Secondary, "닫기", secondary));
            list.push((Btn::Primary, "다시 시도", primary));
        }
        DialogState::Installing | DialogState::Done => {}
    }
    list
}

impl UpdateDialog {
    fn hit_test(&self, lx: f32, ly: f32) -> Btn {
        if CLOSE_RECT.contains(lx, ly) {
            return Btn::Close;
        }
        for (btn, _, rect) in buttons_for(&self.state) {
            if rect.contains(lx, ly) {
                return btn;
            }
        }
        Btn::None
    }

    fn request_close(&mut self) {
        match self.state {
            DialogState::Prompt => self.decline(),
            DialogState::Downloading { .. } => {
                if let Some(cancel) = &self.cancel {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            DialogState::Installing | DialogState::Done | DialogState::Error(_) => {}
        }
    }

    /// 설치 중/완료 직후에는 창을 닫지 못하게 막는다.
    fn is_locked(&self) -> bool {
        matches!(self.state, DialogState::Installing | DialogState::Done)
    }

    fn decline(&mut self) {
        if !self.declined {
            self.declined = true;
            crate::widget::post_declined(self.owner, self.release.tag.clone());
        }
    }

    fn click(&mut self, btn: Btn) {
        match btn {
            Btn::None => {}
            Btn::Close => {
                if self.is_locked() {
                    return;
                }
                self.request_close();
                unsafe { DestroyWindow(self.hwnd) };
            }
            Btn::Secondary => match self.state {
                DialogState::Prompt => {
                    self.decline();
                    unsafe { DestroyWindow(self.hwnd) };
                }
                DialogState::Downloading { .. } => {
                    if let Some(cancel) = &self.cancel {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    unsafe { DestroyWindow(self.hwnd) };
                }
                _ => unsafe {
                    DestroyWindow(self.hwnd);
                },
            },
            Btn::Primary => {
                if matches!(self.state, DialogState::Prompt | DialogState::Error(_)) {
                    self.start_download();
                }
            }
        }
    }

    fn start_download(&mut self) {
        if self.demo {
            self.state = DialogState::Error(
                "데모 모드에서는 실제로 업데이트를 설치하지 않습니다.".to_string(),
            );
            unsafe { InvalidateRect(self.hwnd, null(), 0) };
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.progress = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        self.outcome = Arc::new(Mutex::new(None));
        let progress = Arc::clone(&self.progress);
        let outcome = Arc::clone(&self.outcome);
        self.state = DialogState::Downloading {
            done: 0,
            total: self.release.asset_size,
        };
        self.hover = Btn::None;
        self.pressed = Btn::None;
        unsafe { InvalidateRect(self.hwnd, null(), 0) };

        let hwnd_addr = self.hwnd as usize;
        let release = self.release.clone();
        thread::spawn(move || {
            let hwnd = hwnd_addr as HWND;
            let notify = |msg: u32| {
                if unsafe { IsWindow(hwnd) } != 0 {
                    unsafe {
                        let _ = PostMessageW(hwnd, msg, 0, 0);
                    }
                }
            };
            let mut last_post: Option<Instant> = None;
            let mut on_progress = |done: u64, total: u64| {
                progress.0.store(done, Ordering::Relaxed);
                progress.1.store(total, Ordering::Relaxed);
                let should_post = match last_post {
                    None => true,
                    Some(t) => t.elapsed() >= Duration::from_millis(50),
                };
                if should_post || (total > 0 && done >= total) {
                    last_post = Some(Instant::now());
                    notify(WM_APP_DLG_PROGRESS);
                }
            };
            let cleanup_dir = |path: &std::path::Path| {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::remove_dir_all(dir);
                }
            };

            let result: Result<(), String> = match update::download_and_verify(
                &release,
                &mut on_progress,
                &cancel,
            ) {
                Ok(path) => {
                    // 다운로드 완료 직후 취소되었다면 설치 준비로 넘어가지 않는다.
                    if cancel.load(Ordering::SeqCst) {
                        cleanup_dir(&path);
                        Err("업데이트가 취소되었습니다.".to_string())
                    } else {
                        notify(WM_APP_DLG_STAGE);
                        match std::env::current_exe() {
                            Err(e) => {
                                cleanup_dir(&path);
                                Err(format!("실행 파일 경로를 확인할 수 없습니다: {e}"))
                            }
                            Ok(target) => {
                                if cancel.load(Ordering::SeqCst) {
                                    cleanup_dir(&path);
                                    Err("업데이트가 취소되었습니다.".to_string())
                                } else {
                                    match update::prepare_install(&release, &path, &target) {
                                        Ok(()) => Ok(()),
                                        Err(e) => Err(e.to_string()),
                                    }
                                }
                            }
                        }
                    }
                }
                Err(update::UpdateError::Cancelled) => {
                    Err("업데이트가 취소되었습니다.".to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            *outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            notify(WM_APP_DLG_DONE);
        });
    }

    fn paint_canvas(&mut self, c: &Canvas) {
        let s = self.scale;
        let w = DIALOG_W * s;
        let h = DIALOG_H * s;
        c.clear(BG_BOTTOM);
        c.fill_round_rect_vertical_gradient(0.0, 0.0, w, h, 0.0, BG_TOP, BG_BOTTOM);

        // 헤더.
        paint_logo_mark_icon(c, 20.0 * s, 16.0 * s, 30.0 * s);
        c.text(
            "업데이트 사용 가능",
            60.0 * s,
            9.0 * s,
            300.0 * s,
            23.0 * s,
            FONT,
            15.0 * s,
            true,
            TEXT_PRIMARY,
            TextAlign::Left,
            false,
        );
        let subtitle = {
            let name = self.release.name.trim();
            if name.is_empty() {
                "COM 포트 모니터".to_string()
            } else {
                name.chars().take(120).collect()
            }
        };
        c.text(
            &subtitle,
            60.0 * s,
            31.0 * s,
            304.0 * s,
            18.0 * s,
            FONT,
            11.0 * s,
            false,
            TEXT_MUTED,
            TextAlign::Left,
            true,
        );
        paint_close_button(c, CLOSE_RECT, self.hover == Btn::Close, self.pressed == Btn::Close, s);
        c.fill_rect(20.0 * s, 63.0 * s, (DIALOG_W - 40.0) * s, 1.0 * s, DIVIDER);

        // 버전 비교 바.
        let bar = Rect::new(20.0, 74.0, DIALOG_W - 40.0, 36.0);
        c.fill_round_rect(bar.x * s, bar.y * s, bar.w * s, bar.h * s, 10.0 * s, PANEL_BG);
        c.stroke_round_rect(
            (bar.x + 0.5) * s,
            (bar.y + 0.5) * s,
            (bar.w - 1.0) * s,
            (bar.h - 1.0) * s,
            10.0 * s,
            s,
            PANEL_BORDER,
        );
        c.text(
            &format!("현재 버전  v{}", self.current.label()),
            34.0 * s,
            bar.y * s,
            150.0 * s,
            bar.h * s,
            FONT,
            11.0 * s,
            false,
            TEXT_SECONDARY,
            TextAlign::Left,
            true,
        );
        // 가운데 화살표.
        let ax = 200.0 * s;
        let ay = (bar.y + bar.h / 2.0) * s;
        c.line(ax - 7.0 * s, ay, ax + 6.0 * s, ay, 1.4 * s, TEXT_MUTED);
        c.stroke_polyline(
            &[(ax + 2.0 * s, ay - 3.6 * s), (ax + 6.0 * s, ay), (ax + 2.0 * s, ay + 3.6 * s)],
            1.4 * s,
            TEXT_MUTED,
            false,
        );
        c.text(
            &format!("새 버전  {}", self.release.tag),
            214.0 * s,
            bar.y * s,
            (DIALOG_W - 20.0 - 14.0 - 214.0) * s,
            bar.h * s,
            FONT,
            11.0 * s,
            true,
            ACCENT_BRIGHT,
            TextAlign::Right,
            true,
        );

        // 변경 내용 제목.
        c.text(
            "변경 내용",
            20.0 * s,
            124.0 * s,
            160.0 * s,
            18.0 * s,
            FONT,
            12.0 * s,
            true,
            TEXT_PRIMARY,
            TextAlign::Left,
            false,
        );
        c.text(
            &format!("다운로드 {}", format_bytes(self.release.asset_size)),
            20.0 * s + 180.0 * s,
            124.0 * s,
            (DIALOG_W - 40.0 - 180.0) * s,
            18.0 * s,
            FONT,
            10.0 * s,
            false,
            TEXT_MUTED,
            TextAlign::Right,
            false,
        );

        // 변경 내용 박스.
        let box_rect = NOTES_BOX;
        c.fill_round_rect(
            box_rect.x * s,
            box_rect.y * s,
            box_rect.w * s,
            box_rect.h * s,
            12.0 * s,
            PANEL_BG,
        );
        c.stroke_round_rect(
            (box_rect.x + 0.5) * s,
            (box_rect.y + 0.5) * s,
            (box_rect.w - 1.0) * s,
            (box_rect.h - 1.0) * s,
            12.0 * s,
            s,
            PANEL_BORDER,
        );
        let text_x = box_rect.x + 14.0;
        let text_y = box_rect.y + 12.0;
        let text_w = box_rect.w - 28.0 - 8.0;
        let inner_h = box_rect.h - 24.0;
        let text_h = c.measure_wrapped(&self.notes, text_w * s, FONT, 11.5 * s, false) / s;
        self.max_scroll = (text_h - inner_h).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.max_scroll);

        c.clip_rect(
            (box_rect.x + 8.0) * s,
            (box_rect.y + 6.0) * s,
            (box_rect.w - 16.0) * s,
            (box_rect.h - 12.0) * s,
        );
        c.text_wrapped(
            &self.notes,
            text_x * s,
            (text_y - self.scroll) * s,
            text_w * s,
            (text_h + 8.0) * s,
            FONT,
            11.5 * s,
            false,
            rgb(196, 207, 224),
            TextAlign::Left,
        );
        c.reset_clip();
        if self.max_scroll > 0.5 {
            let track_h = inner_h;
            let thumb_h = (track_h * (inner_h / text_h.max(1.0))).max(24.0);
            let travel = (track_h - thumb_h).max(0.0);
            let thumb_y = text_y + travel * (self.scroll / self.max_scroll).clamp(0.0, 1.0);
            c.fill_round_rect(
                (box_rect.right() - 11.0) * s,
                thumb_y * s,
                4.0 * s,
                thumb_h * s,
                2.0 * s,
                rgb(66, 79, 104),
            );
        }

        // 상태 영역.
        match &self.state {
            DialogState::Prompt => {
                c.text(
                    "설치하면 앱이 종료된 뒤 새 버전으로 다시 시작됩니다.",
                    20.0 * s,
                    344.0 * s,
                    (DIALOG_W - 40.0) * s,
                    36.0 * s,
                    FONT,
                    10.5 * s,
                    false,
                    TEXT_MUTED,
                    TextAlign::Left,
                    true,
                );
            }
            DialogState::Downloading { done, total } => {
                paint_progress(c, 20.0, 350.0, DIALOG_W - 40.0, if *total > 0 { (*done as f32 / *total as f32).clamp(0.0, 1.0) } else { 0.0 }, s);
                let detail = if *total > 0 {
                    format!(
                        "다운로드 중  {}%  ·  {} / {}",
                        (*done as f64 / *total as f64 * 100.0).round() as u32,
                        format_bytes(*done),
                        format_bytes(*total)
                    )
                } else {
                    format!("다운로드 중  ·  {}", format_bytes(*done))
                };
                c.text(
                    &detail,
                    20.0 * s,
                    362.0 * s,
                    (DIALOG_W - 40.0) * s,
                    18.0 * s,
                    FONT,
                    10.5 * s,
                    false,
                    TEXT_SECONDARY,
                    TextAlign::Left,
                    true,
                );
            }
            DialogState::Installing => {
                paint_progress(c, 20.0, 350.0, DIALOG_W - 40.0, 1.0, s);
                c.text(
                    "다운로드 확인 및 설치 준비 중...",
                    20.0 * s,
                    362.0 * s,
                    (DIALOG_W - 40.0) * s,
                    18.0 * s,
                    FONT,
                    10.5 * s,
                    false,
                    ACCENT_BRIGHT,
                    TextAlign::Left,
                    true,
                );
            }
            DialogState::Done => {
                let cy = 362.0 * s;
                let cx = 32.0 * s;
                c.fill_circle(cx, cy, 10.0 * s, GREEN_HALO);
                c.stroke_polyline(
                    &[
                        (cx - 4.5 * s, cy),
                        (cx - 1.4 * s, cy + 3.2 * s),
                        (cx + 5.0 * s, cy - 3.4 * s),
                    ],
                    1.8 * s,
                    GREEN_BRIGHT,
                    false,
                );
                c.text(
                    "설치 준비 완료 · 앱을 다시 시작합니다",
                    50.0 * s,
                    344.0 * s,
                    (DIALOG_W - 50.0 - 20.0) * s,
                    36.0 * s,
                    FONT,
                    11.0 * s,
                    true,
                    GREEN_BRIGHT,
                    TextAlign::Left,
                    true,
                );
            }
            DialogState::Error(message) => {
                let text = format!("업데이트하지 못했습니다.\n{message}");
                c.text_wrapped(
                    &text,
                    20.0 * s,
                    342.0 * s,
                    (DIALOG_W - 40.0) * s,
                    44.0 * s,
                    FONT,
                    10.5 * s,
                    false,
                    RED_SOFT,
                    TextAlign::Left,
                );
            }
        }

        // 버튼.
        for (btn, label, rect) in buttons_for(&self.state) {
            let hovered = self.hover == btn;
            let pressed = self.pressed == btn;
            paint_button(c, rect, label, btn == Btn::Primary, hovered, pressed, s);
        }
    }
}

fn paint_logo_mark_icon(c: &Canvas, x: f32, y: f32, size: f32) {
    paint_logo_mark(c, x, y, size);
}

fn paint_close_button(c: &Canvas, rect: Rect, hovered: bool, pressed: bool, s: f32) {
    if hovered {
        let bg = if pressed { BUTTON_PRESSED } else { BUTTON_HOVER };
        c.fill_round_rect(rect.x * s, rect.y * s, rect.w * s, rect.h * s, 8.0 * s, bg);
    }
    let color = if hovered { TEXT_PRIMARY } else { rgb(154, 166, 186) };
    let cx = (rect.x + rect.w / 2.0) * s;
    let cy = (rect.y + rect.h / 2.0) * s;
    c.line(cx - 4.5 * s, cy - 4.5 * s, cx + 4.5 * s, cy + 4.5 * s, 1.8 * s, color);
    c.line(cx + 4.5 * s, cy - 4.5 * s, cx - 4.5 * s, cy + 4.5 * s, 1.8 * s, color);
}

fn paint_progress(c: &Canvas, x: f32, y: f32, w: f32, ratio: f32, s: f32) {
    c.fill_round_rect(x * s, y * s, w * s, 6.0 * s, 3.0 * s, rgb(27, 39, 58));
    let fill_w = (w * ratio.clamp(0.0, 1.0)).max(0.0);
    if fill_w > 1.0 {
        c.fill_round_rect(x * s, y * s, fill_w * s, 6.0 * s, 3.0 * s, ACCENT_DEEP);
    }
}

fn paint_button(c: &Canvas, rect: Rect, label: &str, primary: bool, hovered: bool, pressed: bool, s: f32) {
    let (x, y, w, h) = (rect.x * s, rect.y * s, rect.w * s, rect.h * s);
    if primary {
        let bg = if pressed {
            PRIMARY_BG_PRESSED
        } else if hovered {
            PRIMARY_BG_HOVER
        } else {
            PRIMARY_BG
        };
        c.fill_round_rect(x, y, w, h, 9.0 * s, bg);
        c.text(
            label, x, y, w, h, FONT, 11.5 * s, true, PRIMARY_TEXT, TextAlign::Center, false,
        );
    } else {
        let bg = if pressed {
            BUTTON_PRESSED
        } else if hovered {
            SECONDARY_BG_HOVER
        } else {
            SECONDARY_BG
        };
        c.fill_round_rect(x, y, w, h, 9.0 * s, bg);
        c.stroke_round_rect(x + 0.5 * s, y + 0.5 * s, w - s, h - s, 9.0 * s, s, SECONDARY_BORDER);
        c.text(
            label,
            x,
            y,
            w,
            h,
            FONT,
            11.5 * s,
            false,
            rgb(214, 224, 240),
            TextAlign::Center,
            false,
        );
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// 릴리스 노트 마크다운을 대화상자에 맞게 가볍게 정리한다.
fn prepare_notes(body: &str) -> String {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    for raw in normalized.lines() {
        let trimmed = raw.trim();
        let line = if let Some(rest) = trimmed.strip_prefix("### ") {
            rest.to_string()
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            rest.to_string()
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            rest.to_string()
        } else if let Some(rest) = trimmed.strip_prefix("- ") {
            format!("• {rest}")
        } else if let Some(rest) = trimmed.strip_prefix("* ") {
            format!("• {rest}")
        } else {
            trimmed.to_string()
        };
        lines.push(line.replace("**", "").replace("__", ""));
    }

    let mut result = String::new();
    let mut blank_run = 0usize;
    for line in lines {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(&line);
    }
    let trimmed = result.trim().to_string();
    if trimmed.is_empty() {
        "변경 내용이 등록되지 않았습니다.".to_string()
    } else if trimmed.chars().count() > 6000 {
        let mut shortened: String = trimmed.chars().take(6000).collect();
        shortened.push('…');
        shortened
    } else {
        trimmed
    }
}

thread_local! {
    static DIALOG_PROC_DEPTH: Cell<u32> = const { Cell::new(0) };
    static DEFERRED_DIALOG_DROPS: RefCell<Vec<*mut UpdateDialog>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let depth = DIALOG_PROC_DEPTH.with(|d| {
        let v = d.get();
        d.set(v.saturating_add(1));
        v
    });
    let result = dialog_proc_inner(hwnd, msg, wparam, lparam);
    DIALOG_PROC_DEPTH.with(|d| d.set(depth));
    if depth == 0 {
        // DestroyWindow가 동기적으로 보낸 WM_NCDESTROY에서 예약된 해제를
        // 최상위 프로시저가 모두 반환한 뒤에 수행한다(use-after-free 방지).
        let pending = DEFERRED_DIALOG_DROPS.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for ptr in pending {
            drop(Box::from_raw(ptr));
        }
    }
    result
}

unsafe extern "system" fn dialog_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UpdateDialog;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DEFERRED_DIALOG_DROPS.with(|q| q.borrow_mut().push(ptr));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UpdateDialog;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;

    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client: RECT = std::mem::zeroed();
            windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
            let (w, h) = (client.right - client.left, client.bottom - client.top);
            crate::gfx::paint_buffered(hdc, w, h, |canvas| app.paint_canvas(canvas));
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PRINTCLIENT => {
            let hdc = wparam as windows_sys::Win32::Graphics::Gdi::HDC;
            let mut client: RECT = std::mem::zeroed();
            windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client);
            let (w, h) = (client.right - client.left, client.bottom - client.top);
            crate::gfx::paint_buffered(hdc, w, h, |canvas| app.paint_canvas(canvas));
            0
        }
        WM_CAPTURECHANGED => {
            if app.pressed != Btn::None {
                app.pressed = Btn::None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            let (lx, ly) = cursor_logical(hwnd, app.scale);
            let hit = app.hit_test(lx, ly);
            if hit != app.hover {
                app.hover = hit;
                InvalidateRect(hwnd, null(), 0);
            }
            if !app.mouse_tracked {
                let mut track: TRACKMOUSEEVENT = std::mem::zeroed();
                track.cbSize = std::mem::size_of_val(&track) as u32;
                track.dwFlags = TME_LEAVE;
                track.hwndTrack = hwnd;
                TrackMouseEvent(&mut track);
                app.mouse_tracked = true;
            }
            0
        }
        WM_MOUSELEAVE => {
            app.mouse_tracked = false;
            if app.hover != Btn::None {
                app.hover = Btn::None;
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (lx, ly) = cursor_logical(hwnd, app.scale);
            let hit = app.hit_test(lx, ly);
            if hit != Btn::None {
                app.pressed = hit;
                SetCapture(hwnd);
                InvalidateRect(hwnd, null(), 0);
            } else if ly < 64.0 {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if app.pressed != Btn::None {
                ReleaseCapture();
                let (lx, ly) = cursor_logical(hwnd, app.scale);
                let hit = app.hit_test(lx, ly);
                let was = app.pressed;
                app.pressed = Btn::None;
                if hit == was {
                    app.click(was);
                } else {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as f32;
            if app.max_scroll > 0.5 {
                app.scroll = (app.scroll - delta / 120.0 * 48.0).clamp(0.0, app.max_scroll);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            match wparam {
                0x1B => {
                    // Esc
                    if !app.is_locked() {
                        app.request_close();
                        DestroyWindow(hwnd);
                    }
                }
                0x0D => {
                    // Enter
                    if matches!(app.state, DialogState::Prompt | DialogState::Error(_)) {
                        app.click(Btn::Primary);
                    }
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            if !app.is_locked() {
                app.request_close();
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            app.request_close();
            if !app.owner.is_null() {
                PostMessageW(app.owner, WM_APP_DLG_CLOSED, 0, 0);
            }
            0
        }
        WM_APP_DLG_PROGRESS => {
            let done = app.progress.0.load(Ordering::Relaxed);
            let total = app.progress.1.load(Ordering::Relaxed);
            if let DialogState::Downloading { done: d, total: t } = &mut app.state {
                *d = done;
                if total > 0 {
                    *t = total;
                }
            }
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_APP_DLG_STAGE => {
            app.state = DialogState::Installing;
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_APP_DLG_DONE => {
            let outcome = app
                .outcome
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(result) = outcome {
                match result {
                    Ok(()) => {
                        app.state = DialogState::Done;
                        InvalidateRect(hwnd, null(), 0);
                        UpdateWindow(hwnd);
                        if !app.owner.is_null() {
                            PostMessageW(app.owner, WM_APP_DLG_RESTART, 0, 0);
                        }
                    }
                    Err(message) => {
                        app.state = DialogState::Error(message);
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
            0
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam >> 16) & 0xffff) as u32;
            if new_dpi > 0 {
                app.scale = new_dpi as f32 / 96.0;
            } else {
                app.scale = (dpi_of(hwnd) as f32) / 96.0;
            }
            let suggested = &*(lparam as *const RECT);
            let w = (DIALOG_W * app.scale).round() as i32;
            let h = (DIALOG_H * app.scale).round() as i32;
            SetWindowPos(hwnd, null_mut(), suggested.left, suggested.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            apply_rounded_chrome(hwnd, (16.0 * app.scale).round() as i32, BORDER_DWM);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "2 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn cleans_release_notes() {
        let notes = prepare_notes("## 변경 사항\r\n\r\n\r\n\r\n- **버그 수정**\r\n- 속도 개선\r\n");
        assert_eq!(notes, "변경 사항\n\n• 버그 수정\n• 속도 개선");
        assert_eq!(prepare_notes("   "), "변경 내용이 등록되지 않았습니다.");
    }

    #[test]
    fn limits_long_notes() {
        let long = "가".repeat(7000);
        let result = prepare_notes(&long);
        assert_eq!(result.chars().count(), 6001);
        assert!(result.ends_with('…'));
    }
}
