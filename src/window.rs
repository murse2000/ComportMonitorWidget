//! 공용 Win32 창/모니터/아이콘 유틸리티.

use std::ffi::c_void;
use std::ptr::{null_mut, null};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
    SetWindowRgn, MONITORINFO, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetSystemMetrics, GetWindowRect, LoadIconW, LoadImageW, SetWindowPos, HICON,
    HWND_NOTOPMOST, HWND_TOPMOST, IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXSMICON, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE,
};

use crate::winutil::to_wide;

pub fn dpi_of(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

pub fn scale_of(hwnd: HWND) -> f32 {
    dpi_of(hwnd) as f32 / 96.0
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
    if monitor.is_null() {
        return None;
    }
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            Some(info)
        } else {
            None
        }
    }
}

pub fn primary_work_area() -> RECT {
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_info(monitor)
        .map(|info| info.rcWork)
        .unwrap_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 })
}

pub fn work_area_for_window(hwnd: HWND) -> RECT {
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor)
        .map(|info| info.rcWork)
        .unwrap_or_else(primary_work_area)
}

pub fn work_area_for_point(x: i32, y: i32) -> RECT {
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_info(monitor)
        .map(|info| info.rcWork)
        .unwrap_or_else(primary_work_area)
}

/// 창 사각형이 어떤 모니터와라도 겹치는지 확인한다.
pub fn intersects_any_monitor(x: i32, y: i32, w: i32, h: i32) -> bool {
    let rect = RECT { left: x, top: y, right: x + w, bottom: y + h };
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) };
    !monitor.is_null()
}

/// 지정한 사각형이 작업 영역 안에 완전히 들어오도록 이동 좌표를 보정한다.
pub fn clamp_to_work_area(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let area = work_area_for_point(x + w / 2, y + h / 2);
    let max_x = (area.right - w).max(area.left);
    let max_y = (area.bottom - h).max(area.top);
    (x.clamp(area.left, max_x), y.clamp(area.top, max_y))
}

/// 소유 창이 있는 모니터 작업 영역 중앙에 배치할 좌표.
pub fn center_on_owner_monitor(owner: HWND, w: i32, h: i32) -> (i32, i32) {
    let area = if owner.is_null() {
        primary_work_area()
    } else {
        work_area_for_window(owner)
    };
    (
        area.left + ((area.right - area.left) - w) / 2,
        area.top + ((area.bottom - area.top) - h) / 2,
    )
}

pub fn window_width_height(hwnd: HWND) -> Option<(i32, i32)> {
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) != 0 {
            Some((rect.right - rect.left, rect.bottom - rect.top))
        } else {
            None
        }
    }
}

fn colorref(color: u32) -> u32 {
    let r = (color >> 16) & 0xff;
    let g = (color >> 8) & 0xff;
    let b = color & 0xff;
    (b << 16) | (g << 8) | r
}

/// Windows 11 DWM 둥근 모서리 + 테두리 색. 실패하면(Windows 10 등) 둥근 영역 폴백.
/// 반환값: DWM 둥근 모서리가 적용되었는지 여부.
pub fn apply_rounded_chrome(hwnd: HWND, radius_px: i32, border_color: u32) -> bool {
    unsafe {
        let preference: u32 = 2; // DWMWCP_ROUND
        let hr = DwmSetWindowAttribute(
            hwnd,
            33, // DWMWA_WINDOW_CORNER_PREFERENCE
            &preference as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let border = colorref(border_color);
        DwmSetWindowAttribute(
            hwnd,
            34, // DWMWA_BORDER_COLOR
            &border as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if hr >= 0 {
            return true;
        }
    }
    if let Some((w, h)) = window_width_height(hwnd) {
        unsafe {
            let diameter = radius_px.max(1) * 2;
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
            if !region.is_null() && SetWindowRgn(hwnd, region, 1) == 0 {
                // SetWindowRgn 실패 시 소유권이 넘어가지 않으므로 직접 해제한다.
                windows_sys::Win32::Graphics::Gdi::DeleteObject(region as _);
            }
        }
    }
    false
}

pub fn set_topmost(hwnd: HWND, topmost: bool) {
    unsafe {
        SetWindowPos(
            hwnd,
            if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub struct LoadedIcon {
    pub handle: HICON,
    /// true면 DestroyIcon으로 해제해야 하는 소유 핸들.
    pub owned: bool,
}

impl Drop for LoadedIcon {
    fn drop(&mut self) {
        if self.owned && !self.handle.is_null() {
            unsafe {
                DestroyIcon(self.handle);
            }
            self.owned = false;
        }
    }
}

/// exe 리소스(ID 1)에서 지정 크기의 아이콘을 로드한다. 실패 시 시스템 기본 아이콘.
pub fn load_app_icon(size: i32) -> LoadedIcon {
    unsafe {
        let instance = GetModuleHandleW(null());
        let size = if size > 0 { size } else { GetSystemMetrics(SM_CXSMICON) };
        let icon = LoadImageW(
            instance,
            std::ptr::without_provenance::<u16>(1),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        ) as HICON;
        if !icon.is_null() {
            return LoadedIcon { handle: icon, owned: true };
        }
        let fallback = LoadIconW(
            null_mut(),
            windows_sys::Win32::UI::WindowsAndMessaging::IDI_APPLICATION,
        );
        LoadedIcon { handle: fallback, owned: false }
    }
}

/// Windows 11 앱 다크 모드(컨텍스트 메뉴 등)를 best-effort로 활성화한다.
pub fn enable_dark_app_mode() {
    unsafe {
        let name = to_wide("uxtheme.dll");
        let module = LoadLibraryW(name.as_ptr());
        if module.is_null() {
            return;
        }
        let set_preferred = GetProcAddress(module, 135 as *const u8);
        if let Some(func) = set_preferred {
            let func: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(func);
            func(2); // ForceDark
        }
    }
}

pub fn allow_dark_window(hwnd: HWND) {
    unsafe {
        let name = to_wide("uxtheme.dll");
        let module = LoadLibraryW(name.as_ptr());
        if module.is_null() {
            return;
        }
        let allow = GetProcAddress(module, 133 as *const u8);
        if let Some(func) = allow {
            let func: unsafe extern "system" fn(HWND, i32) -> i32 = std::mem::transmute(func);
            func(hwnd, 1);
        }
    }
}


