//! Native GDI rendering for the compact bar, edge tab and detail card.
//! All painting goes through a memory DC double buffer; shapes are opaque and
//! Windows 11 DWM supplies the rounded window corners.

use crate::platform::{IRect, client_rect, wide};
use windows_sys::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DeleteDC, DeleteObject, DrawTextW, Ellipse, FillRect, FrameRect, GetDC, GetStockObject, HDC,
    HFONT, HGDIOBJ, NULL_PEN, Polygon, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};

pub const BAR_W_DP: i32 = 190;
pub const BAR_H_DP: i32 = 26;
pub const PEEK_W_DP: i32 = 16;
pub const DETAIL_W_DP: i32 = 292;
pub const DETAIL_H_DP: i32 = 172;
pub const WINDOW_MARGIN_DP: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardButton {
    Pause,
    Menu,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderKind {
    Compact,
    PeekTab,
    Detail,
}

pub struct RenderModel<'a> {
    pub kind: RenderKind,
    pub paused: bool,
    pub hovered: bool,
    pub dragging: bool,
    /// For `PeekTab`: true when the visible part of the window is at its left
    /// edge (the window slides off the right side of the monitor).
    pub tab_on_left: bool,
    pub up_text: &'a str,
    pub down_text: &'a str,
    pub adapter_label: &'a str,
    pub hover_button: Option<CardButton>,
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}

const BG: COLORREF = rgb(23, 27, 34);
const BG_HOVER: COLORREF = rgb(31, 38, 48);
const BG_DRAG: COLORREF = rgb(37, 46, 59);
const BORDER: COLORREF = rgb(53, 64, 80);
const BORDER_HOVER: COLORREF = rgb(80, 98, 122);
const TEXT: COLORREF = rgb(232, 238, 246);
const MUTED: COLORREF = rgb(143, 157, 176);
const FAINT: COLORREF = rgb(93, 107, 125);
const UP: COLORREF = rgb(255, 181, 84);
const DOWN: COLORREF = rgb(111, 214, 255);
const BUTTON_BG: COLORREF = rgb(36, 44, 57);
const BUTTON_HOVER: COLORREF = rgb(55, 69, 88);
const DIVIDER: COLORREF = rgb(44, 54, 69);

pub fn px(dp: i32, dpi: u32) -> i32 {
    ((dp as f32) * (dpi as f32) / 96.0).round() as i32
}

pub struct Fonts {
    bar_value: HFONT,
    bar_cn: HFONT,
    title: HFONT,
    label: HFONT,
    big: HFONT,
    text: HFONT,
    hint: HFONT,
    close: HFONT,
    button: HFONT,
}

fn make_font(px_height: i32, weight: i32, face: &str) -> HFONT {
    let face = wide(face);
    unsafe {
        CreateFontW(
            -px_height.max(1),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        )
    }
}

impl Fonts {
    pub fn new(dpi: u32) -> Self {
        let s = |dp: i32| px(dp, dpi).max(1);
        Self {
            bar_value: make_font(s(12), 600, "Segoe UI"),
            bar_cn: make_font(s(12), 500, "Microsoft YaHei UI"),
            title: make_font(s(15), 600, "Microsoft YaHei UI"),
            label: make_font(s(11), 400, "Microsoft YaHei UI"),
            big: make_font(s(22), 600, "Segoe UI"),
            text: make_font(s(11), 400, "Microsoft YaHei UI"),
            hint: make_font(s(10), 400, "Microsoft YaHei UI"),
            close: make_font(s(16), 400, "Segoe UI"),
            button: make_font(s(11), 500, "Microsoft YaHei UI"),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [
            self.bar_value,
            self.bar_cn,
            self.title,
            self.label,
            self.big,
            self.text,
            self.hint,
            self.close,
            self.button,
        ] {
            if !font.is_null() {
                unsafe {
                    DeleteObject(font as HGDIOBJ);
                }
            }
        }
    }
}

fn fill_rect(hdc: HDC, rect: IRect, color: COLORREF) {
    let brush = unsafe { CreateSolidBrush(color) };
    if brush.is_null() {
        return;
    }
    let native = rect.to_win32();
    unsafe {
        FillRect(hdc, &native, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn frame_rect(hdc: HDC, rect: IRect, color: COLORREF) {
    let brush = unsafe { CreateSolidBrush(color) };
    if brush.is_null() {
        return;
    }
    let native = rect.to_win32();
    unsafe {
        FrameRect(hdc, &native, brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(hdc: HDC, text: &str, rect: IRect, color: COLORREF, font: HFONT, flags: u32) {
    let mut native: RECT = rect.to_win32();
    let text = wide(text);
    unsafe {
        let old = SelectObject(hdc, font as HGDIOBJ);
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            text.as_ptr(),
            (text.len() - 1) as i32,
            &mut native,
            flags | DT_NOPREFIX,
        );
        SelectObject(hdc, old);
    }
}

fn background(model: &RenderModel<'_>) -> COLORREF {
    if model.dragging {
        BG_DRAG
    } else if model.hovered {
        BG_HOVER
    } else {
        BG
    }
}

/// Draw a small upward/downward arrow from a filled triangular head and stem.
/// At 11–13 dp, font arrow glyphs can look like the digit `1`; these primitives
/// stay unambiguous at the bar's compact size.
fn draw_arrow(hdc: HDC, rect: IRect, color: COLORREF, up: bool, dpi: u32) {
    let mut height = px(15, dpi).min(rect.height() - px(6, dpi)).max(px(7, dpi));
    if height % 2 == 0 {
        height += 1;
    }
    let mut width = (height * 3 / 5).max(px(7, dpi));
    if width % 2 == 0 {
        width += 1;
    }
    let mut stem_width = px(3, dpi).max(2);
    if stem_width % 2 == 0 {
        stem_width += 1;
    }
    let head_height = (height * 2 / 5).max(px(4, dpi));
    let cx = rect.left + rect.width() / 2;
    let top = rect.top + (rect.height() - height) / 2;
    let left = cx - width / 2;
    let right = left + width;
    let bottom = top + height;
    let stem_left = cx - stem_width / 2;

    let brush = unsafe { CreateSolidBrush(color) };
    if brush.is_null() {
        return;
    }
    unsafe {
        let old_brush = SelectObject(hdc, brush as HGDIOBJ);
        let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
        if up {
            fill_rect(
                hdc,
                IRect::new(
                    stem_left,
                    top + head_height - 1,
                    stem_left + stem_width,
                    bottom,
                ),
                color,
            );
            let points = [
                POINT { x: cx, y: top },
                POINT {
                    x: right,
                    y: top + head_height,
                },
                POINT {
                    x: left,
                    y: top + head_height,
                },
            ];
            Polygon(hdc, points.as_ptr(), points.len() as i32);
        } else {
            let shoulder = bottom - head_height;
            fill_rect(
                hdc,
                IRect::new(stem_left, top, stem_left + stem_width, shoulder + 1),
                color,
            );
            let points = [
                POINT {
                    x: cx,
                    y: bottom - 1,
                },
                POINT {
                    x: right,
                    y: shoulder,
                },
                POINT {
                    x: left,
                    y: shoulder,
                },
            ];
            Polygon(hdc, points.as_ptr(), points.len() as i32);
        }
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(brush as HGDIOBJ);
    }
}

fn draw_compact(
    hdc: HDC,
    width: i32,
    height: i32,
    dpi: u32,
    fonts: &Fonts,
    model: &RenderModel<'_>,
) {
    let bg = background(model);
    fill_rect(hdc, IRect::new(0, 0, width, height), bg);
    frame_rect(
        hdc,
        IRect::new(0, 0, width, height),
        if model.hovered || model.dragging {
            BORDER_HOVER
        } else {
            BORDER
        },
    );

    // Subtle two-column grip. The whole bar is the real drag target; this is
    // only a visual affordance.
    let dot = px(2, dpi).max(1);
    let gap = px(3, dpi).max(1);
    let grip_x = px(5, dpi);
    let grip_top = height / 2 - (px(2, dpi) * 3 + gap) / 2;
    for col in 0..2 {
        for row in 0..3 {
            let x = grip_x + col * (dot + gap);
            let y = grip_top + row * (dot + gap);
            fill_rect(hdc, IRect::new(x, y, x + dot, y + dot), FAINT);
        }
    }

    if model.paused {
        draw_text(
            hdc,
            "已暂停",
            IRect::new(px(12, dpi), 0, width - px(8, dpi), height),
            MUTED,
            fonts.bar_cn,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        return;
    }

    let top = 0;
    let bottom = height;

    // Up: arrow cell then a fixed, right-aligned value cell.
    let up_arrow = IRect::new(px(16, dpi), top, px(28, dpi), bottom);
    let up_value = IRect::new(px(29, dpi), top, px(94, dpi), bottom);
    draw_arrow(hdc, up_arrow, UP, true, dpi);
    draw_text(
        hdc,
        model.up_text,
        up_value,
        TEXT,
        fonts.bar_value,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    // Down: same layout, with a slightly larger gap between the two groups.
    let down_arrow = IRect::new(px(103, dpi), top, px(115, dpi), bottom);
    let down_value = IRect::new(px(116, dpi), top, px(181, dpi), bottom);
    draw_arrow(hdc, down_arrow, DOWN, false, dpi);
    draw_text(
        hdc,
        model.down_text,
        down_value,
        TEXT,
        fonts.bar_value,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );
}

fn draw_peek_tab(hdc: HDC, width: i32, height: i32, dpi: u32, model: &RenderModel<'_>) {
    fill_rect(hdc, IRect::new(0, 0, width, height), background(model));
    frame_rect(
        hdc,
        IRect::new(0, 0, width, height),
        if model.hovered { BORDER_HOVER } else { BORDER },
    );

    let tab_w = px(PEEK_W_DP, dpi);
    let cx = if model.tab_on_left {
        tab_w / 2
    } else {
        width - tab_w / 2
    };
    let radius = px(2, dpi).max(2);
    let spacing = px(5, dpi).max(3);

    for (dy, color) in [(-spacing, UP), (spacing, DOWN)] {
        let cy = height / 2 + dy;
        let brush = unsafe { CreateSolidBrush(color) };
        if !brush.is_null() {
            unsafe {
                let old = SelectObject(hdc, brush as HGDIOBJ);
                Ellipse(
                    hdc,
                    cx - radius,
                    cy - radius,
                    cx + radius + 1,
                    cy + radius + 1,
                );
                SelectObject(hdc, old);
                DeleteObject(brush as HGDIOBJ);
            }
        }
    }
}

fn button_rect(button: CardButton, dpi: u32) -> IRect {
    let w = px(DETAIL_W_DP, dpi);
    let h = px(DETAIL_H_DP, dpi);
    match button {
        CardButton::Close => IRect::new(w - px(34, dpi), px(6, dpi), w - px(8, dpi), px(32, dpi)),
        CardButton::Pause => IRect::new(px(14, dpi), h - px(38, dpi), px(82, dpi), h - px(12, dpi)),
        CardButton::Menu => IRect::new(px(88, dpi), h - px(38, dpi), px(142, dpi), h - px(12, dpi)),
    }
}

pub fn detail_button_rect(button: CardButton, dpi: u32) -> IRect {
    button_rect(button, dpi)
}

/// Hit-test a detail-card button using client coordinates in physical pixels.
pub fn detail_button_at(x: i32, y: i32, dpi: u32) -> Option<CardButton> {
    [CardButton::Close, CardButton::Pause, CardButton::Menu]
        .into_iter()
        .find(|button| button_rect(*button, dpi).contains(x, y))
}

fn draw_button(hdc: HDC, rect: IRect, text: &str, font: HFONT, hovered: bool) {
    fill_rect(hdc, rect, if hovered { BUTTON_HOVER } else { BUTTON_BG });
    frame_rect(hdc, rect, if hovered { BORDER_HOVER } else { DIVIDER });
    draw_text(
        hdc,
        text,
        rect,
        TEXT,
        font,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
}

fn draw_detail(
    hdc: HDC,
    width: i32,
    height: i32,
    dpi: u32,
    fonts: &Fonts,
    model: &RenderModel<'_>,
) {
    fill_rect(hdc, IRect::new(0, 0, width, height), BG);
    frame_rect(hdc, IRect::new(0, 0, width, height), BORDER);

    let pad = IRect::new(px(14, dpi), px(7, dpi), width - px(14, dpi), px(35, dpi));
    draw_text(
        hdc,
        "网络速度",
        pad,
        TEXT,
        fonts.title,
        DT_SINGLELINE | DT_VCENTER,
    );

    let close = button_rect(CardButton::Close, dpi);
    if model.hover_button == Some(CardButton::Close) {
        fill_rect(hdc, close, BUTTON_HOVER);
    }
    draw_text(
        hdc,
        "×",
        close,
        if model.hover_button == Some(CardButton::Close) {
            TEXT
        } else {
            MUTED
        },
        fonts.close,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );

    let left = px(14, dpi);
    let right = width - px(14, dpi);

    // Upload row.
    draw_arrow(
        hdc,
        IRect::new(left, px(37, dpi), px(28, dpi), px(66, dpi)),
        UP,
        true,
        dpi,
    );
    draw_text(
        hdc,
        "上传",
        IRect::new(px(31, dpi), px(37, dpi), px(72, dpi), px(66, dpi)),
        MUTED,
        fonts.label,
        DT_SINGLELINE | DT_VCENTER,
    );
    draw_text(
        hdc,
        model.up_text,
        IRect::new(px(70, dpi), px(33, dpi), right, px(67, dpi)),
        TEXT,
        fonts.big,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    // Download row.
    draw_arrow(
        hdc,
        IRect::new(left, px(67, dpi), px(28, dpi), px(96, dpi)),
        DOWN,
        false,
        dpi,
    );
    draw_text(
        hdc,
        "下载",
        IRect::new(px(31, dpi), px(67, dpi), px(72, dpi), px(96, dpi)),
        MUTED,
        fonts.label,
        DT_SINGLELINE | DT_VCENTER,
    );
    draw_text(
        hdc,
        model.down_text,
        IRect::new(px(70, dpi), px(63, dpi), right, px(97, dpi)),
        TEXT,
        fonts.big,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    fill_rect(
        hdc,
        IRect::new(
            left,
            px(103, dpi),
            right,
            px(104, dpi).max(px(103, dpi) + 1),
        ),
        DIVIDER,
    );

    let adapter = format!("网卡  {}", model.adapter_label);
    draw_text(
        hdc,
        &adapter,
        IRect::new(left, px(108, dpi), right, px(126, dpi)),
        MUTED,
        fonts.text,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );

    let pause = button_rect(CardButton::Pause, dpi);
    draw_button(
        hdc,
        pause,
        if model.paused { "继续" } else { "暂停" },
        fonts.button,
        model.hover_button == Some(CardButton::Pause),
    );

    let menu = button_rect(CardButton::Menu, dpi);
    draw_button(
        hdc,
        menu,
        "菜单",
        fonts.button,
        model.hover_button == Some(CardButton::Menu),
    );

    draw_text(
        hdc,
        "Esc 或点击外部收起",
        IRect::new(px(148, dpi), px(134, dpi), right, px(160, dpi)),
        MUTED,
        fonts.hint,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
    );
}

/// Paint the entire client area with a memory-DC double buffer.
pub fn paint_window(hwnd: HWND, fonts: &Fonts, dpi: u32, model: &RenderModel<'_>) {
    let size = client_rect(hwnd);
    let width = size.width();
    let height = size.height();
    if width <= 0 || height <= 0 {
        return;
    }

    unsafe {
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return;
        }
        let memory = CreateCompatibleDC(dc);
        if memory.is_null() {
            ReleaseDC(hwnd, dc);
            return;
        }
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        if bitmap.is_null() {
            DeleteDC(memory);
            ReleaseDC(hwnd, dc);
            return;
        }
        let old_bitmap = SelectObject(memory, bitmap as HGDIOBJ);
        SetBkMode(memory, TRANSPARENT as i32);

        match model.kind {
            RenderKind::Compact => draw_compact(memory, width, height, dpi, fonts, model),
            RenderKind::PeekTab => draw_peek_tab(memory, width, height, dpi, model),
            RenderKind::Detail => draw_detail(memory, width, height, dpi, fonts, model),
        }

        BitBlt(dc, 0, 0, width, height, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old_bitmap);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory);
        ReleaseDC(hwnd, dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_hit_areas_are_disjoint_and_track_dpi() {
        for dpi in [96, 120, 144, 192] {
            let w = px(DETAIL_W_DP, dpi);
            let h = px(DETAIL_H_DP, dpi);
            let close = button_rect(CardButton::Close, dpi);
            let pause = button_rect(CardButton::Pause, dpi);
            let menu = button_rect(CardButton::Menu, dpi);
            assert!(close.right <= w && close.bottom <= h);
            assert!(pause.bottom <= h && menu.right <= w);
            assert!(!pause.contains(menu.left, menu.top));
            assert_eq!(detail_button_at(w / 2, h / 2, dpi), None);
            assert_eq!(
                detail_button_at(
                    (close.left + close.right) / 2,
                    (close.top + close.bottom) / 2,
                    dpi
                ),
                Some(CardButton::Close)
            );
            assert_eq!(
                detail_button_at(
                    (pause.left + pause.right) / 2,
                    (pause.top + pause.bottom) / 2,
                    dpi
                ),
                Some(CardButton::Pause)
            );
            assert_eq!(
                detail_button_at(
                    (menu.left + menu.right) / 2,
                    (menu.top + menu.bottom) / 2,
                    dpi
                ),
                Some(CardButton::Menu)
            );
        }
    }
}
