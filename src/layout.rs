//! 위젯 창의 논리 픽셀(96 DPI 기준) 레이아웃 계산. 순수 함수라 단위 테스트 가능.

use crate::theme::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    pub const fn right(&self) -> f32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub menu_button: Rect,
    pub hide_button: Rect,
    pub banner: Option<Rect>,
    pub list: Rect,
    pub content_height: f32,
    pub max_scroll: f32,
}

impl Layout {
    pub fn compute(port_count: usize, has_banner: bool, _scroll: f32) -> Self {
        let banner = has_banner.then(|| Rect::new(PADDING_X, 70.0, WINDOW_WIDTH - PADDING_X * 2.0, 34.0));
        let list_top = if banner.is_some() {
            HEADER_HEIGHT + 9.0 + 34.0 + 8.0
        } else {
            HEADER_HEIGHT + 9.0
        };

        let total_content = if port_count == 0 {
            EMPTY_HEIGHT
        } else {
            port_count as f32 * ROW_HEIGHT + (port_count - 1) as f32 * ROW_GAP
        };
        let content_height = if port_count == 0 {
            EMPTY_HEIGHT
        } else {
            let visible = port_count.min(MAX_VISIBLE_ROWS) as f32;
            visible * ROW_HEIGHT + (visible - 1.0) * ROW_GAP
        };
        let max_scroll = (total_content - content_height).max(0.0);

        Self {
            width: WINDOW_WIDTH,
            height: list_top + content_height + BOTTOM_PADDING,
            menu_button: Rect::new(282.0, 14.0, 28.0, 28.0),
            hide_button: Rect::new(314.0, 14.0, 28.0, 28.0),
            banner,
            list: Rect::new(PADDING_X, list_top, WINDOW_WIDTH - PADDING_X * 2.0, content_height),
            content_height,
            max_scroll,
        }
    }

    pub fn scrollbar_thumb(&self, scroll: f32) -> Option<Rect> {
        if self.max_scroll <= 0.5 {
            return None;
        }
        let total = self.content_height + self.max_scroll;
        let thumb_h = (self.list.h * (self.content_height / total)).max(26.0);
        let travel = (self.list.h - thumb_h).max(0.0);
        let ratio = (scroll / self.max_scroll).clamp(0.0, 1.0);
        Some(Rect::new(
            self.width - 10.0,
            self.list.y + travel * ratio,
            4.0,
            thumb_h,
        ))
    }

    pub fn row_rect(&self, index: usize, scroll: f32) -> Rect {
        Rect::new(
            self.list.x,
            self.list.y + index as f32 * (ROW_HEIGHT + ROW_GAP) - scroll,
            self.list.w,
            ROW_HEIGHT,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_follows_port_count() {
        let empty = Layout::compute(0, false, 0.0);
        assert_eq!(empty.height, 70.0 + EMPTY_HEIGHT + BOTTOM_PADDING);
        assert_eq!(empty.max_scroll, 0.0);

        let one = Layout::compute(1, false, 0.0);
        assert_eq!(one.height, 70.0 + ROW_HEIGHT + BOTTOM_PADDING);

        let three = Layout::compute(3, false, 0.0);
        assert_eq!(three.height, 240.0);

        let six = Layout::compute(6, false, 0.0);
        assert_eq!(six.height, 402.0);
        assert_eq!(six.max_scroll, 0.0);

        let seven = Layout::compute(7, false, 0.0);
        assert_eq!(seven.height, six.height);
        assert_eq!(seven.max_scroll, ROW_HEIGHT + ROW_GAP);
    }

    #[test]
    fn banner_shifts_content_down() {
        let plain = Layout::compute(2, false, 0.0);
        let banner = Layout::compute(2, true, 0.0);
        assert!(banner.banner.is_some());
        assert_eq!(banner.list.y - plain.list.y, 42.0);
        assert_eq!(banner.height - plain.height, 42.0);
    }

    #[test]
    fn scrollbar_thumb_is_clamped() {
        let layout = Layout::compute(8, false, 1000.0);
        let thumb = layout.scrollbar_thumb(1000.0).unwrap();
        assert!(thumb.h >= 26.0);
        assert!(thumb.y + thumb.h <= layout.list.bottom() + 0.01);
    }

    #[test]
    fn hit_testing() {
        let layout = Layout::compute(0, false, 0.0);
        assert!(layout.hide_button.contains(320.0, 20.0));
        assert!(!layout.hide_button.contains(10.0, 20.0));
        assert!(layout.menu_button.contains(285.0, 18.0));
    }
}
