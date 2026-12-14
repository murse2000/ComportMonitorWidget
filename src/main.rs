#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod demo;
mod gfx;
mod layout;
mod paint;
mod ports;
mod settings;
mod startup;
mod theme;
mod update;
mod update_dialog;
mod widget;
mod window;
mod winutil;

use std::ffi::OsString;
use std::ptr::null_mut;
use std::process::ExitCode;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS,
};
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::winutil::to_wide;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();

    // 업데이트 설치 헬퍼 모드: UI/뮤텍스 없이 즉시 교체 작업 수행.
    if args.len() >= 3 && args[1] == "--apply-update" {
        let code = update::run_install_helper(&args[2]);
        return ExitCode::from(code as u8);
    }

    if args.iter().skip(1).any(|arg| arg == "--self-test") {
        return ExitCode::from(run_self_test() as u8);
    }

    // 단일 인스턴스: 두 번째 실행이면 기존 위젯을 표시하도록 신호만 보내고 종료.
    // (구버전 C# 위젯과 이름이 겹치지 않도록 별도 이름을 사용한다.)
    let mutex_name = to_wide(r"Local\ComportMonitorWidget.SingleInstance.rust");
    unsafe { SetLastError(0) };
    let mutex = unsafe { CreateMutexW(null_mut(), 0, mutex_name.as_ptr()) };
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_running {
        widget::signal_existing_instance();
        if !mutex.is_null() {
            unsafe {
                CloseHandle(mutex);
            }
        }
        return ExitCode::SUCCESS;
    }

    window::enable_dark_app_mode();
    let Some(_gdiplus) = gfx::GdiPlus::init() else {
        unsafe {
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
        }
        return ExitCode::from(1);
    };

    let exit_code = widget::run_app(demo_mode(&args));

    // _gdiplus는 main 반환 시 drop되며 GdiplusShutdown이 호출된다.
    unsafe {
        if !mutex.is_null() {
            CloseHandle(mutex);
        }
    }
    ExitCode::from(exit_code as u8)
}

fn demo_mode(args: &[OsString]) -> demo::DemoMode {
    if args.iter().skip(1).any(|a| a == "--demo-dialog") {
        demo::DemoMode::Dialog
    } else if args.iter().skip(1).any(|a| a == "--demo-update") {
        demo::DemoMode::Update
    } else if args.iter().skip(1).any(|a| a == "--demo-many") {
        demo::DemoMode::Many
    } else if args.iter().skip(1).any(|a| a == "--demo") {
        demo::DemoMode::Ports
    } else {
        demo::DemoMode::None
    }
}

fn run_self_test() -> i32 {
    let checks = [
        ports::extract_port("USB Serial Device (COM12)").as_deref() == Some("COM12"),
        ports::extract_port("Not a serial device").is_none(),
        ports::extract_port("(COM3 )").is_none(),
        ports::normalize_port("com03").as_deref() == Some("COM3"),
        ports::normalize_port("éé").is_none(),
        ports::port_number("COM10") == 10,
        ports::port_number("COM") == u32::MAX,
        update::Version::parse("v1.2.3")
            == Some(update::Version {
                major: 1,
                minor: 2,
                patch: 3,
            }),
        update::current_version().label() == env!("CARGO_PKG_VERSION"),
        update::parse_release_json("{}", &update::current_version(), update::ASSET_NAME).is_err(),
    ];
    if checks.iter().all(|&ok| ok) { 0 } else { 1 }
}
