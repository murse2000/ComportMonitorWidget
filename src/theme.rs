//! 위젯/업데이트 대화상자 공용 테마 (논리 픽셀은 96 DPI 기준).

use crate::gfx::{argb, rgb};

pub const FONT: &str = "Malgun Gothic";
pub const FONT_LATIN: &str = "Segoe UI";

pub const WINDOW_WIDTH: f32 = 360.0;
pub const HEADER_HEIGHT: f32 = 61.0;
pub const PADDING_X: f32 = 14.0;
pub const ROW_HEIGHT: f32 = 48.0;
pub const ROW_GAP: f32 = 6.0;
pub const MAX_VISIBLE_ROWS: usize = 6;
pub const CARD_RADIUS: f32 = 10.0;
pub const BOTTOM_PADDING: f32 = 14.0;
pub const EMPTY_HEIGHT: f32 = 100.0;

// 브랜드/배경
pub const BG_TOP: u32 = rgb(20, 25, 36);
pub const BG_BOTTOM: u32 = rgb(14, 18, 27);
pub const BORDER_DWM: u32 = rgb(38, 46, 64);
pub const DIVIDER: u32 = rgb(34, 42, 58);

// 텍스트
pub const TEXT_PRIMARY: u32 = rgb(242, 245, 250);
pub const TEXT_SECONDARY: u32 = rgb(163, 173, 191);
pub const TEXT_MUTED: u32 = rgb(125, 136, 156);

// 포인트 색
pub const ACCENT: u32 = rgb(92, 200, 255);
pub const ACCENT_BRIGHT: u32 = rgb(125, 211, 252);
pub const ACCENT_DEEP: u32 = rgb(56, 189, 248);
pub const GREEN: u32 = rgb(52, 211, 153);
pub const GREEN_BRIGHT: u32 = rgb(110, 231, 183);
pub const GREEN_HALO: u32 = rgb(23, 57, 48);
pub const RED: u32 = rgb(248, 113, 113);
pub const RED_SOFT: u32 = rgb(252, 165, 165);
pub const RED_HALO: u32 = rgb(62, 30, 35);
pub const RED_ROW_BG: u32 = rgb(37, 26, 31);
pub const RED_ROW_BORDER: u32 = rgb(91, 45, 53);

// 카드/표면
pub const CARD_BG: u32 = rgb(27, 33, 48);
pub const CARD_BORDER: u32 = rgb(37, 45, 62);
pub const NEW_ROW_BG: u32 = rgb(24, 40, 54);
pub const NEW_ROW_BORDER: u32 = argb(180, 92, 200, 255);
pub const BUTTON_HOVER: u32 = rgb(35, 43, 61);
pub const BUTTON_PRESSED: u32 = rgb(28, 35, 51);

// 헤더 아이콘 타일 / 빈 상태
pub const TILE_BG: u32 = rgb(28, 42, 58);
pub const TILE_BORDER: u32 = rgb(39, 64, 90);
pub const EMPTY_BG: u32 = rgb(23, 28, 39);
pub const EMPTY_BORDER: u32 = rgb(44, 54, 72);
pub const EMPTY_CIRCLE_BG: u32 = rgb(27, 37, 54);
pub const EMPTY_CIRCLE_BORDER: u32 = rgb(46, 60, 82);

// 업데이트 배너/대화상자
pub const UPDATE_BG: u32 = rgb(17, 40, 58);
pub const UPDATE_BG_HOVER: u32 = rgb(22, 52, 75);
pub const UPDATE_BORDER: u32 = argb(120, 56, 189, 248);
pub const PANEL_BG: u32 = rgb(15, 23, 37);
pub const PANEL_BORDER: u32 = rgb(32, 45, 64);

// 버튼
pub const PRIMARY_BG: u32 = rgb(56, 189, 248);
pub const PRIMARY_BG_HOVER: u32 = rgb(92, 200, 255);
pub const PRIMARY_BG_PRESSED: u32 = rgb(37, 154, 214);
pub const PRIMARY_TEXT: u32 = rgb(7, 22, 38);
pub const SECONDARY_BG: u32 = rgb(28, 40, 58);
pub const SECONDARY_BG_HOVER: u32 = rgb(37, 52, 74);
pub const SECONDARY_BORDER: u32 = rgb(47, 63, 88);
