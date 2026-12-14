//! 위젯 창 커스텀 페인팅 (GDI+). 모든 좌표는 논리 픽셀 * scale.

use std::collections::HashSet;

use crate::gfx::{argb, rgb, Canvas, TextAlign};
use crate::layout::{Layout, Rect};
use crate::ports::{PortInfo, PortStatus};
use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hot {
    None,
    Hide,
    Menu,
    Banner,
}

pub struct WidgetModel<'a> {
    pub ports: &'a [PortInfo],
    pub ports_error: Option<&'a str>,
    pub new_ports: &'a HashSet<String>,
    pub scroll: f32,
    pub hover: Hot,
    pub pressed: Hot,
    pub update_version: Option<&'a str>,
}

pub fn paint_widget(c: &Canvas, model: &WidgetModel<'_>, layout: &Layout, scale: f32) {
    let s = scale;
    let w = layout.width * s;
    let h = layout.height * s;
    c.clear(BG_BOTTOM);
    c.fill_round_rect_vertical_gradient(0.0, 0.0, w, h, 0.0, BG_TOP, BG_BOTTOM);

    paint_header(c, model, layout, s);

    if let Some(banner) = layout.banner {
        paint_banner(c, model, banner, s);
    }

    c.clip_rect(
        layout.list.x * s,
        layout.list.y * s,
        layout.list.w * s,
        layout.list.h * s,
    );
    if model.ports.is_empty() {
        paint_empty(c, model, layout, s);
    } else {
        for (index, port) in model.ports.iter().enumerate() {
            let row = layout.row_rect(index, model.scroll);
            if row.bottom() < layout.list.y || row.y > layout.list.bottom() {
                continue;
            }
            paint_row(c, port, model, row, s);
        }
    }
    c.reset_clip();

    if let Some(thumb) = layout.scrollbar_thumb(model.scroll) {
        c.fill_round_rect(
            thumb.x * s,
            thumb.y * s,
            thumb.w * s,
            thumb.h * s,
            2.0 * s,
            rgb(66, 79, 104),
        );
    }
}

fn paint_header(c: &Canvas, model: &WidgetModel<'_>, layout: &Layout, s: f32) {
    paint_logo_mark(c, 14.0 * s, 12.0 * s, 32.0 * s);

    c.text(
        "COM 포트 모니터",
        56.0 * s,
        10.0 * s,
        214.0 * s,
        23.0 * s,
        FONT,
        14.0 * s,
        true,
        TEXT_PRIMARY,
        TextAlign::Left,
        false,
    );

    paint_status_line(c, model, 61.0 * s, 41.0 * s, 69.0 * s, 32.0 * s, s);

    // 헤더 하단 구분선.
    c.fill_rect(14.0 * s, 60.0 * s, (layout.width - 28.0) * s, 1.0 * s, DIVIDER);

    paint_icon_button(
        c,
        layout.menu_button,
        model.hover == Hot::Menu || model.pressed == Hot::Menu,
        model.pressed == Hot::Menu,
        IconGlyph::More,
        s,
    );
    paint_icon_button(
        c,
        layout.hide_button,
        model.hover == Hot::Hide || model.pressed == Hot::Hide,
        model.pressed == Hot::Hide,
        IconGlyph::Minus,
        s,
    );
}

fn paint_status_line(
    c: &Canvas,
    model: &WidgetModel<'_>,
    dot_x: f32,
    dot_y: f32,
    text_x: f32,
    text_y: f32,
    s: f32,
) {
    let error_count = model.ports.iter().filter(|p| p.is_error()).count();
    let unknown_count = model
        .ports
        .iter()
        .filter(|p| p.status == PortStatus::Unknown)
        .count();
    let working_count = model.ports.iter().filter(|p| p.is_working()).count();

    if model.ports.is_empty() {
        c.fill_circle(dot_x, dot_y, 3.2 * s, rgb(90, 107, 130));
        c.text(
            "대기 중 · 새 포트 자동 감지",
            text_x * s,
            text_y * s,
            220.0 * s,
            18.0 * s,
            FONT,
            11.0 * s,
            false,
            TEXT_MUTED,
            TextAlign::Left,
            false,
        );
        return;
    }

    c.fill_circle(dot_x, dot_y, 3.2 * s, GREEN);
    // 우측 메뉴/숨기기 버튼(x=282)과 겹치지 않도록 남은 폭 안에서만 그리고 말줄임한다.
    let max_right = 276.0;
    let first = format!("실시간 감시 중 · 정상 {working_count}개");
    let first_w = c.measure_line(&first, FONT, 11.0 * s, false) / s;
    let first_avail = (max_right - text_x).max(0.0);
    c.text(
        &first,
        text_x * s,
        text_y * s,
        first_avail * s,
        18.0 * s,
        FONT,
        11.0 * s,
        false,
        TEXT_SECONDARY,
        TextAlign::Left,
        true,
    );
    let mut cursor = text_x + first_w.min(first_avail) + 3.0;
    if error_count > 0 && cursor + 24.0 < max_right {
        let segment = format!("· 오류 {error_count}개");
        let seg_w = c.measure_line(&segment, FONT, 11.0 * s, true) / s;
        let avail = (max_right - cursor).max(0.0);
        c.text(
            &segment,
            cursor * s,
            text_y * s,
            avail * s,
            18.0 * s,
            FONT,
            11.0 * s,
            true,
            RED_SOFT,
            TextAlign::Left,
            true,
        );
        cursor += seg_w.min(avail) + 3.0;
    }
    if unknown_count > 0 && cursor + 24.0 < max_right {
        let segment = format!("· 확인 중 {unknown_count}개");
        let avail = (max_right - cursor).max(0.0);
        c.text(
            &segment,
            cursor * s,
            text_y * s,
            avail * s,
            18.0 * s,
            FONT,
            10.5 * s,
            false,
            ACCENT_BRIGHT,
            TextAlign::Left,
            true,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconGlyph {
    More,
    Minus,
}

fn paint_icon_button(
    c: &Canvas,
    rect: Rect,
    hovered: bool,
    pressed: bool,
    glyph: IconGlyph,
    s: f32,
) {
    if hovered {
        let bg = if pressed { BUTTON_PRESSED } else { BUTTON_HOVER };
        c.fill_round_rect(rect.x * s, rect.y * s, rect.w * s, rect.h * s, 8.0 * s, bg);
    }
    let color = if hovered { TEXT_PRIMARY } else { rgb(154, 166, 186) };
    let cx = (rect.x + rect.w / 2.0) * s;
    let cy = (rect.y + rect.h / 2.0) * s;
    match glyph {
        IconGlyph::Minus => c.line(cx - 5.2 * s, cy, cx + 5.2 * s, cy, 1.8 * s, color),
        IconGlyph::More => {
            for i in -1..=1 {
                c.fill_circle(cx + i as f32 * 5.5 * s, cy, 1.55 * s, color);
            }
        }
    }
}

fn paint_banner(c: &Canvas, model: &WidgetModel<'_>, banner: Rect, s: f32) {
    let (x, y, w, h) = (banner.x * s, banner.y * s, banner.w * s, banner.h * s);
    let active = model.hover == Hot::Banner || model.pressed == Hot::Banner;
    let bg = if active { UPDATE_BG_HOVER } else { UPDATE_BG };
    c.fill_round_rect(x, y, w, h, 10.0 * s, bg);
    c.stroke_round_rect(x + 0.5 * s, y + 0.5 * s, w - s, h - s, 10.0 * s, s, UPDATE_BORDER);

    // 다운로드 화살표 아이콘.
    let cx = x + 18.0 * s;
    let cy = y + h / 2.0;
    c.line(cx, cy - 5.0 * s, cx, cy + 3.0 * s, 1.6 * s, ACCENT_BRIGHT);
    c.stroke_polyline(
        &[
            (cx - 3.4 * s, cy - 0.2 * s),
            (cx, cy + 3.4 * s),
            (cx + 3.4 * s, cy - 0.2 * s),
        ],
        1.6 * s,
        ACCENT_BRIGHT,
        false,
    );

    let title = match model.update_version {
        Some(version) => format!("새 버전 {version} 사용 가능"),
        None => "새 버전 사용 가능".to_string(),
    };
    c.text(
        &title,
        x + 32.0 * s,
        y,
        w - 32.0 * s - 74.0 * s,
        h,
        FONT,
        11.0 * s,
        true,
        rgb(176, 231, 255),
        TextAlign::Left,
        true,
    );
    c.text(
        "자세히 보기 ›",
        x + w - 12.0 * s - 74.0 * s,
        y,
        74.0 * s,
        h,
        FONT,
        10.0 * s,
        false,
        ACCENT_BRIGHT,
        TextAlign::Right,
        false,
    );
}

fn paint_row(c: &Canvas, port: &PortInfo, model: &WidgetModel<'_>, row: Rect, s: f32) {
    let (x, y, w, h) = (row.x * s, row.y * s, row.w * s, row.h * s);
    let radius = CARD_RADIUS * s;
    let is_new = port.is_working() && model.new_ports.contains(&port.port);
    let (bg, border) = if port.is_error() {
        (RED_ROW_BG, RED_ROW_BORDER)
    } else if is_new {
        (NEW_ROW_BG, NEW_ROW_BORDER)
    } else {
        (CARD_BG, CARD_BORDER)
    };
    c.fill_round_rect(x, y, w, h, radius, bg);
    c.stroke_round_rect(x + 0.5 * s, y + 0.5 * s, w - s, h - s, radius, s, border);

    // 상태 점 (halo + dot).
    let dot_x = (row.x + 16.0) * s;
    let dot_y = (row.y + row.h / 2.0) * s;
    let (halo, dot) = match port.status {
        PortStatus::Working => (GREEN_HALO, GREEN),
        PortStatus::Error(_) => (RED_HALO, RED),
        PortStatus::Unknown => (rgb(33, 45, 63), rgb(112, 130, 156)),
    };
    c.fill_circle(dot_x, dot_y, 7.0 * s, halo);
    c.fill_circle(dot_x, dot_y, 3.6 * s, dot);

    // 포트 번호.
    let name_x = row.x + 94.0;
    c.text(
        &port.port,
        (row.x + 30.0) * s,
        row.y * s,
        (name_x - row.x - 30.0 - 4.0) * s,
        row.h * s,
        FONT_LATIN,
        14.0 * s,
        true,
        TEXT_PRIMARY,
        TextAlign::Left,
        true,
    );

    // 오른쪽 배지(오류 / 새 포트).
    let badge = if let PortStatus::Error(_) = port.status {
        Some((44.0, "오류", RED_SOFT, argb(42, 248, 113, 113), argb(105, 248, 113, 113), 10.5, true))
    } else if is_new {
        Some((54.0, "새 포트", ACCENT_BRIGHT, argb(28, 92, 200, 255), argb(120, 92, 200, 255), 10.0, true))
    } else {
        None
    };

    let mut name_right_limit = row.x + row.w - 12.0;
    if let Some((badge_w, label, text_color, bg_color, border_color, font_size, bold)) = badge {
        let badge_rect = Rect::new(
            row.x + row.w - 8.0 - badge_w,
            row.y + (row.h - 22.0) / 2.0,
            badge_w,
            22.0,
        );
        c.fill_round_rect(
            badge_rect.x * s,
            badge_rect.y * s,
            badge_rect.w * s,
            badge_rect.h * s,
            11.0 * s,
            bg_color,
        );
        c.stroke_round_rect(
            (badge_rect.x + 0.5) * s,
            (badge_rect.y + 0.5) * s,
            (badge_rect.w - 1.0) * s,
            (badge_rect.h - 1.0) * s,
            11.0 * s,
            s,
            border_color,
        );
        c.text(
            label,
            badge_rect.x * s,
            badge_rect.y * s,
            badge_rect.w * s,
            badge_rect.h * s,
            FONT,
            font_size * s,
            bold,
            text_color,
            TextAlign::Center,
            false,
        );
        name_right_limit = badge_rect.x - 8.0;
    }

    // 장치 이름.
    c.text(
        &port.name,
        name_x * s,
        row.y * s,
        (name_right_limit - name_x).max(10.0) * s,
        row.h * s,
        FONT,
        12.0 * s,
        false,
        TEXT_SECONDARY,
        TextAlign::Left,
        true,
    );
}

fn paint_empty(c: &Canvas, model: &WidgetModel<'_>, layout: &Layout, s: f32) {
    let list = layout.list;
    let (x, y, w, h) = (list.x * s, list.y * s, list.w * s, list.h * s);
    let has_error = model.ports_error.is_some();

    c.fill_round_rect(x, y, w, h, 12.0 * s, if has_error { RED_ROW_BG } else { EMPTY_BG });
    c.stroke_round_rect_dashed(
        x + 0.5 * s,
        y + 0.5 * s,
        w - s,
        h - s,
        12.0 * s,
        s,
        if has_error { RED_ROW_BORDER } else { EMPTY_BORDER },
    );

    let cx = (list.x + list.w / 2.0) * s;
    let cy = (list.y + 31.0) * s;
    let radius = 19.0 * s;
    c.fill_circle(cx, cy, radius, EMPTY_CIRCLE_BG);
    c.stroke_circle(cx, cy, radius, 1.0 * s, EMPTY_CIRCLE_BORDER);

    // 미니 커넥터 글리프.
    let glyph = if has_error { RED_SOFT } else { ACCENT };
    let gw = 20.0 * s;
    let gh = 13.0 * s;
    c.stroke_round_rect(cx - gw / 2.0, cy - gh / 2.0, gw, gh, 4.0 * s, 1.5 * s, glyph);
    for dx in [-5.0_f32, 0.0, 5.0] {
        for dy in [-2.4_f32, 2.4] {
            c.fill_circle(cx + dx * s, cy + dy * s, 1.35 * s, glyph);
        }
    }

    let (title, subtitle, title_color) = if has_error {
        (
            "포트 정보를 읽지 못했습니다",
            "잠시 후 자동으로 다시 시도합니다",
            RED_SOFT,
        )
    } else {
        (
            "연결된 COM 포트가 없습니다",
            "USB-UART 어댑터를 연결하면 자동으로 표시됩니다",
            rgb(163, 173, 191),
        )
    };
    c.text(
        title,
        list.x * s,
        (list.y + 56.0) * s,
        list.w * s,
        18.0 * s,
        FONT,
        12.0 * s,
        true,
        title_color,
        TextAlign::Center,
        true,
    );
    c.text(
        subtitle,
        list.x * s,
        (list.y + 73.0) * s,
        list.w * s,
        22.0 * s,
        FONT,
        11.0 * s,
        false,
        TEXT_MUTED,
        TextAlign::Center,
        true,
    );
}

/// 헤더/대화상자에 쓰는 미니 앱 마크(앱 아이콘의 C-케이블 + 라이브 도트 모티프).
pub fn paint_logo_mark(c: &Canvas, x: f32, y: f32, size: f32) {
    let radius = size * 0.3125;
    c.fill_round_rect(x, y, size, size, radius, TILE_BG);
    c.stroke_round_rect(
        x + 0.5 * (size / 32.0),
        y + 0.5 * (size / 32.0),
        size - (size / 32.0),
        size - (size / 32.0),
        radius,
        (size / 32.0).max(1.0),
        TILE_BORDER,
    );

    let cx = x + size * 0.45;
    let cy = y + size * 0.5;
    // 오른쪽이 열린 'C' 모양 케이블.
    c.fill_arc_ring(cx, cy, size * 0.25, size * 0.13, 48.0, 264.0, ACCENT);
    // 입구의 라이브 도트.
    let dot_x = x + size * 0.76;
    let dot_y = cy;
    c.fill_circle(dot_x, dot_y, size * 0.135, rgb(13, 25, 42));
    c.fill_circle(dot_x, dot_y, size * 0.095, GREEN_BRIGHT);
}
