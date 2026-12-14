//! UI 미리보기용 데모 데이터 (`--demo`, `--demo-many`, `--demo-update`, `--demo-dialog`).

use crate::ports::{self, PortInfo, PortStatus};
use crate::update::{self, ReleaseInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoMode {
    None,
    Ports,
    Many,
    Update,
    Dialog,
}

/// 데모 모드에 맞는 (포트 목록, 가짜 업데이트 릴리스)를 만든다.
pub fn build(mode: DemoMode) -> Option<(Vec<PortInfo>, Option<ReleaseInfo>)> {
    match mode {
        DemoMode::None => None,
        DemoMode::Ports => Some((ports_sample(), None)),
        DemoMode::Many => Some((many_ports_sample(), None)),
        DemoMode::Update | DemoMode::Dialog => Some((ports_sample(), Some(release_sample()))),
    }
}

fn ports_sample() -> Vec<PortInfo> {
    vec![
        PortInfo {
            port: "COM3".into(),
            name: "USB Serial Device".into(),
            status: PortStatus::Working,
        },
        PortInfo {
            port: "COM4".into(),
            name: "Silicon Labs CP210x USB to UART Bridge".into(),
            status: PortStatus::Working,
        },
        PortInfo {
            port: "COM12".into(),
            name: "USB Serial Device".into(),
            status: PortStatus::Error(43),
        },
        PortInfo {
            port: "COM14".into(),
            name: "STMicroelectronics STLink Virtual COM Port".into(),
            status: PortStatus::Working,
        },
    ]
}

fn many_ports_sample() -> Vec<PortInfo> {
    let mut ports = ports_sample();
    ports.extend([
        PortInfo {
            port: "COM1".into(),
            name: "Prolific USB-to-Serial Comm Port".into(),
            status: PortStatus::Working,
        },
        PortInfo {
            port: "COM5".into(),
            name: "Arduino Uno (Standard Serial over Bluetooth link)".into(),
            status: PortStatus::Working,
        },
        PortInfo {
            port: "COM7".into(),
            name: "STMicroelectronics STLink Virtual COM Port".into(),
            status: PortStatus::Error(10),
        },
        PortInfo {
            port: "COM9".into(),
            name: "USB-SERIAL CH340".into(),
            status: PortStatus::Unknown,
        },
    ]);
    ports::sort_ports(&mut ports);
    ports
}

fn release_sample() -> ReleaseInfo {
    ReleaseInfo {
        tag: "v1.1.0".into(),
        version: update::Version {
            major: 1,
            minor: 1,
            patch: 0,
        },
        name: "COM 포트 모니터 v1.1.0".into(),
        body: "## 변경 사항\n\n- **새 UI**: 더 깔끔해진 다크 테마 위젯\n- **자동 업데이트**: GitHub Releases에서 새 버전 확인 및 설치\n- 포트 오류 상태 표시 개선\n- 메모리 사용량 및 실행 파일 크기 대폭 감소\n\n## 수정\n\n- Windows 종료 시 트레이 정리 문제 수정\n- 긴 장치 이름 말줄임 처리".into(),
        asset_name: update::ASSET_NAME.into(),
        asset_url: "https://github.com/murse2000/ComportMonitorWidget/releases/download/v1.1.0/ComportMonitorWidget.exe".into(),
        asset_size: 690_000,
        sha256: "0".repeat(64),
    }
}
