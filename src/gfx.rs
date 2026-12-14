//! GDI+ 평면 API 얇은 래퍼. 모든 리소스는 RAII로 해제한다.

use std::ptr::null_mut;

use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, SelectObject, HDC,
    SRCCOPY,
};
use windows_sys::Win32::Graphics::GdiPlus::*;

use crate::winutil::to_wide;

/// 오프스크린 비트맵에 그린 뒤 대상 HDC로 한 번에 복사한다(깜빡임 방지 + 일관된 합성).
pub fn paint_buffered(target: HDC, width: i32, height: i32, draw: impl FnOnce(&Canvas)) {
    if width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let mem = CreateCompatibleDC(target);
        if mem.is_null() {
            return;
        }
        let bitmap = CreateCompatibleBitmap(target, width, height);
        if bitmap.is_null() {
            DeleteDC(mem);
            return;
        }
        let old = SelectObject(mem, bitmap);
        if let Some(canvas) = Canvas::from_hdc(mem) {
            draw(&canvas);
        }
        BitBlt(target, 0, 0, width, height, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bitmap);
        DeleteDC(mem);
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    argb(255, r, g, b)
}

pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

pub struct GdiPlus {
    token: usize,
}

impl GdiPlus {
    pub fn init() -> Option<Self> {
        unsafe {
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                DebugEventCallback: 0,
                SuppressBackgroundThread: 0,
                SuppressExternalCodecs: 1,
            };
            let mut token = 0usize;
            let mut output: GdiplusStartupOutput = std::mem::zeroed();
            if GdiplusStartup(&mut token, &input, &mut output) == 0 {
                Some(Self { token })
            } else {
                None
            }
        }
    }
}

impl Drop for GdiPlus {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.token) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub struct Canvas {
    graphics: *mut GpGraphics,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.graphics);
        }
    }
}

impl Canvas {
    pub fn from_hdc(hdc: HDC) -> Option<Self> {
        unsafe {
            let mut graphics: *mut GpGraphics = null_mut();
            if GdipCreateFromHDC(hdc, &mut graphics) != 0 || graphics.is_null() {
                return None;
            }
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(graphics, PixelOffsetModeHighQuality);
            GdipSetCompositingQuality(graphics, CompositingQualityHighQuality);
            GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit);
            Some(Self { graphics })
        }
    }

    pub fn clear(&self, color: u32) {
        unsafe { GdipGraphicsClear(self.graphics, color) };
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        if let Some(brush) = SolidBrush::new(color) {
            unsafe { GdipFillRectangle(self.graphics, brush.ptr(), x, y, w, h) };
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_round_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        let Some(path) = Path::round_rect(x, y, w, h, radius) else {
            return;
        };
        let Some(brush) = SolidBrush::new(color) else {
            return;
        };
        unsafe { GdipFillPath(self.graphics, brush.ptr(), path.0) };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_round_rect_vertical_gradient(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        top: u32,
        bottom: u32,
    ) {
        let Some(path) = Path::round_rect(x, y, w, h, radius) else {
            return;
        };
        unsafe {
            let rect = RectF { X: x, Y: y, Width: w, Height: h };
            let mut brush: *mut GpLineGradient = null_mut();
            if GdipCreateLineBrushFromRectWithAngle(
                &rect,
                top,
                bottom,
                90.0,
                1,
                WrapModeTile,
                &mut brush,
            ) != 0
                || brush.is_null()
            {
                return;
            }
            GdipFillPath(self.graphics, brush.cast(), path.0);
            GdipDeleteBrush(brush.cast());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_round_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, width: f32, color: u32) {
        let Some(path) = Path::round_rect(x, y, w, h, radius) else {
            return;
        };
        let Some(pen) = Pen::new(color, width) else {
            return;
        };
        unsafe { GdipDrawPath(self.graphics, pen.0, path.0) };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_round_rect_dashed(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        width: f32,
        color: u32,
    ) {
        let Some(path) = Path::round_rect(x, y, w, h, radius) else {
            return;
        };
        let Some(pen) = Pen::new(color, width) else {
            return;
        };
        unsafe {
            GdipSetPenDashStyle(pen.0, 1); // DashStyleDash
            GdipDrawPath(self.graphics, pen.0, path.0);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: u32) {
        if let Some(brush) = SolidBrush::new(color) {
            unsafe { GdipFillEllipse(self.graphics, brush.ptr(), cx - radius, cy - radius, radius * 2.0, radius * 2.0) };
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, width: f32, color: u32) {
        if let Some(pen) = Pen::new(color, width) {
            unsafe { GdipDrawEllipse(self.graphics, pen.0, cx - radius, cy - radius, radius * 2.0, radius * 2.0) };
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32) {
        if let Some(pen) = Pen::new(color, width) {
            unsafe {
                GdipSetPenStartCap(pen.0, LineCapRound);
                GdipSetPenEndCap(pen.0, LineCapRound);
                GdipDrawLine(self.graphics, pen.0, x1, y1, x2, y2);
            }
        }
    }

    pub fn stroke_polyline(&self, pts: &[(f32, f32)], width: f32, color: u32, closed: bool) {
        if pts.len() < 2 {
            return;
        }
        let Some(pen) = Pen::new(color, width) else {
            return;
        };
        unsafe {
            GdipSetPenLineJoin(pen.0, LineJoinRound);
            GdipSetPenStartCap(pen.0, LineCapRound);
            GdipSetPenEndCap(pen.0, LineCapRound);
            let mut path: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut path) != 0 {
                return;
            }
            GdipAddPathLine(path, pts[0].0, pts[0].1, pts[1].0, pts[1].1);
            for pair in pts.windows(2).skip(1) {
                GdipAddPathLine(path, pair[0].0, pair[0].1, pair[1].0, pair[1].1);
            }
            if closed {
                let last = pts[pts.len() - 1];
                GdipAddPathLine(path, last.0, last.1, pts[0].0, pts[0].1);
                GdipClosePathFigure(path);
            }
            GdipDrawPath(self.graphics, pen.0, path);
            GdipDeletePath(path);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_arc_ring(&self, cx: f32, cy: f32, radius: f32, width: f32, start_angle: f32, sweep: f32, color: u32) {
        // 진행률 링/스피너용.
        unsafe {
            let Some(pen) = Pen::new(color, width) else { return };
            GdipSetPenStartCap(pen.0, LineCapRound);
            GdipSetPenEndCap(pen.0, LineCapRound);
            let mut path: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut path) != 0 {
                return;
            }
            GdipAddPathArc(path, cx - radius, cy - radius, radius * 2.0, radius * 2.0, start_angle, sweep);
            GdipDrawPath(self.graphics, pen.0, path);
            GdipDeletePath(path);
        }
    }

    pub fn clip_rect(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { GdipSetClipRect(self.graphics, x, y, w, h, CombineModeReplace) };
    }

    pub fn reset_clip(&self) {
        unsafe { GdipResetClip(self.graphics) };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        family: &str,
        size_px: f32,
        bold: bool,
        color: u32,
        align: TextAlign,
        ellipsis: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let Some((_ff, font)) = create_font(family, size_px, bold) else {
            return;
        };
        let Some(brush) = SolidBrush::new(color) else {
            return;
        };
        let Some(format) = StringFormat::new(align, ellipsis) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rect = RectF { X: x, Y: y, Width: w, Height: h };
        unsafe {
            GdipDrawString(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                font.0,
                &rect,
                format.0,
                brush.ptr(),
            );
        }
    }

    /// 여러 줄 텍스트(줄바꿈 포함). `ellipsis=true`면 마지막 줄 말줄임.
    #[allow(clippy::too_many_arguments)]
    pub fn text_wrapped(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        family: &str,
        size_px: f32,
        bold: bool,
        color: u32,
        align: TextAlign,
    ) {
        if text.is_empty() {
            return;
        }
        let Some((_ff, font)) = create_font(family, size_px, bold) else {
            return;
        };
        let Some(brush) = SolidBrush::new(color) else {
            return;
        };
        let Some(format) = StringFormat::wrapped(align) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let rect = RectF { X: x, Y: y, Width: w, Height: h };
        unsafe {
            GdipDrawString(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                font.0,
                &rect,
                format.0,
                brush.ptr(),
            );
        }
    }
}

impl Canvas {
    /// 여러 줄 텍스트를 주어진 폭에서 줄바꿈했을 때의 높이를 픽셀 단위로 측정한다.
    #[allow(clippy::too_many_arguments)]
    pub fn measure_wrapped(
        &self,
        text: &str,
        width: f32,
        family: &str,
        size_px: f32,
        bold: bool,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Some((_ff, font)) = create_font(family, size_px, bold) else {
            return size_px;
        };
        let Some(format) = StringFormat::wrapped(TextAlign::Left) else {
            return size_px;
        };
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = RectF { X: 0.0, Y: 0.0, Width: width.max(1.0), Height: 8192.0 };
            let mut bounds = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
            GdipMeasureString(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                font.0,
                &layout,
                format.0,
                &mut bounds,
                null_mut(),
                null_mut(),
            );
            bounds.Height
        }
    }

    /// 한 줄 텍스트의 대략적인 폭을 측정한다(정렬/배치용).
    pub fn measure_line(&self, text: &str, family: &str, size_px: f32, bold: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Some((_ff, font)) = create_font(family, size_px, bold) else {
            return 0.0;
        };
        let Some(format) = StringFormat::new(TextAlign::Left, false) else {
            return 0.0;
        };
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = RectF { X: 0.0, Y: 0.0, Width: 8192.0, Height: 200.0 };
            let mut bounds = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
            GdipMeasureString(
                self.graphics,
                wide.as_ptr(),
                wide.len() as i32,
                font.0,
                &layout,
                format.0,
                &mut bounds,
                null_mut(),
                null_mut(),
            );
            bounds.Width
        }
    }
}

fn create_font(family: &str, size_px: f32, bold: bool) -> Option<(FontFamily, Font)> {
    unsafe {
        let mut ff: *mut GpFontFamily = null_mut();
        let name = to_wide(family);
        let mut status = GdipCreateFontFamilyFromName(name.as_ptr(), null_mut(), &mut ff);
        if status != 0 || ff.is_null() {
            let fallback = to_wide("Segoe UI");
            status = GdipCreateFontFamilyFromName(fallback.as_ptr(), null_mut(), &mut ff);
            if status != 0 || ff.is_null() {
                return None;
            }
        }
        let family_guard = FontFamily(ff);
        let mut font: *mut GpFont = null_mut();
        let style: i32 = if bold { 1 } else { 0 }; // FontStyleBold
        if GdipCreateFont(ff, size_px.max(1.0), style, UnitPixel, &mut font) != 0 || font.is_null()
        {
            return None;
        }
        Some((family_guard, Font(font)))
    }
}

struct SolidBrush(*mut GpBrush);

impl SolidBrush {
    fn new(color: u32) -> Option<Self> {
        unsafe {
            let mut brush: *mut GpSolidFill = null_mut();
            if GdipCreateSolidFill(color, &mut brush) != 0 {
                return None;
            }
            Some(Self(brush.cast()))
        }
    }
    fn ptr(&self) -> *mut GpBrush {
        self.0
    }
}

impl Drop for SolidBrush {
    fn drop(&mut self) {
        unsafe { GdipDeleteBrush(self.0) };
    }
}

struct Pen(*mut GpPen);

impl Pen {
    fn new(color: u32, width: f32) -> Option<Self> {
        unsafe {
            let mut pen: *mut GpPen = null_mut();
            if GdipCreatePen1(color, width.max(0.5), UnitPixel, &mut pen) != 0 {
                return None;
            }
            Some(Self(pen))
        }
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        unsafe { GdipDeletePen(self.0) };
    }
}

struct Path(*mut GpPath);

impl Path {
    fn new() -> Option<Self> {
        unsafe {
            let mut path: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut path) != 0 {
                return None;
            }
            Some(Self(path))
        }
    }

    fn round_rect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Self> {
        let path = Self::new()?;
        let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
        unsafe {
            if r <= 0.1 {
                GdipAddPathRectangle(path.0, x, y, w, h);
            } else {
                let d = r * 2.0;
                GdipAddPathArc(path.0, x, y, d, d, 180.0, 90.0);
                GdipAddPathArc(path.0, x + w - d, y, d, d, 270.0, 90.0);
                GdipAddPathArc(path.0, x + w - d, y + h - d, d, d, 0.0, 90.0);
                GdipAddPathArc(path.0, x, y + h - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(path.0);
            }
        }
        Some(path)
    }
}

impl Drop for Path {
    fn drop(&mut self) {
        unsafe { GdipDeletePath(self.0) };
    }
}

struct FontFamily(*mut GpFontFamily);

impl Drop for FontFamily {
    fn drop(&mut self) {
        unsafe { GdipDeleteFontFamily(self.0) };
    }
}

struct Font(*mut GpFont);

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.0) };
    }
}

struct StringFormat(*mut GpStringFormat);

fn create_string_format(flags: i32, align: TextAlign, line_align: i32) -> Option<StringFormat> {
    unsafe {
        let mut format: *mut GpStringFormat = null_mut();
        // GenericTypographic 대신 속성을 자유롭게 바꿀 수 있는 새 포맷을 만든다.
        if GdipCreateStringFormat(flags, 0, &mut format) != 0 || format.is_null() {
            return None;
        }
        let guard = StringFormat(format);
        GdipSetStringFormatHotkeyPrefix(format, HotkeyPrefixNone);
        GdipSetStringFormatAlign(
            format,
            match align {
                TextAlign::Left => StringAlignmentNear,
                TextAlign::Center => StringAlignmentCenter,
                TextAlign::Right => StringAlignmentFar,
            },
        );
        GdipSetStringFormatLineAlign(format, line_align);
        Some(guard)
    }
}

impl StringFormat {
    fn new(align: TextAlign, ellipsis: bool) -> Option<Self> {
        let format = create_string_format(
            StringFormatFlagsNoWrap | StringFormatFlagsMeasureTrailingSpaces,
            align,
            StringAlignmentCenter,
        )?;
        unsafe {
            GdipSetStringFormatTrimming(
                format.0,
                if ellipsis { StringTrimmingEllipsisCharacter } else { StringTrimmingNone },
            );
        }
        Some(format)
    }

    fn wrapped(align: TextAlign) -> Option<Self> {
        let format = create_string_format(0, align, StringAlignmentNear)?;
        unsafe {
            GdipSetStringFormatTrimming(format.0, StringTrimmingNone);
        }
        Some(format)
    }
}

impl Drop for StringFormat {
    fn drop(&mut self) {
        unsafe { GdipDeleteStringFormat(self.0) };
    }
}


