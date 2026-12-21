//! Native GDI rendering for the compact bar, edge tab and detail card.
//! All painting goes through a memory DC double buffer; shapes are opaque and
//! Windows 11 DWM supplies the rounded window corners.

use crate::config::RateUnit;
use crate::history::{HISTORY_WINDOW, RateHistory, RatePoint};
use crate::net::{format_rate, rate_axis};
use crate::platform::{IRect, client_rect, wide};
use std::time::Duration;
use windows_sys::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CLEARTYPE_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DeleteDC, DeleteObject, DrawTextW, Ellipse, FillRect, FrameRect, GetDC, GetStockObject, HDC,
    HFONT, HGDIOBJ, NULL_PEN, PS_SOLID, Polygon, Polyline, ReleaseDC, SRCCOPY, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};

pub const BAR_W_DP: i32 = 190;
pub const BAR_H_DP: i32 = 26;
pub const PEEK_W_DP: i32 = 16;
pub const DETAIL_W_DP: i32 = 292;
pub const DETAIL_H_DP: i32 = 284;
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
    pub dark: bool,
    pub unit: RateUnit,
    pub history: &'a RateHistory,
    pub history_end: Duration,
    pub today_up_text: &'a str,
    pub today_down_text: &'a str,
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}

struct Palette {
    bg: COLORREF,
    bg_hover: COLORREF,
    bg_drag: COLORREF,
    border: COLORREF,
    border_hover: COLORREF,
    text: COLORREF,
    muted: COLORREF,
    faint: COLORREF,
    up: COLORREF,
    down: COLORREF,
    button_bg: COLORREF,
    button_hover: COLORREF,
    divider: COLORREF,
    chart_bg: COLORREF,
    chart_grid: COLORREF,
}

const DARK: Palette = Palette {
    bg: rgb(23, 27, 34),
    bg_hover: rgb(31, 38, 48),
    bg_drag: rgb(37, 46, 59),
    border: rgb(53, 64, 80),
    border_hover: rgb(80, 98, 122),
    text: rgb(232, 238, 246),
    muted: rgb(143, 157, 176),
    faint: rgb(93, 107, 125),
    up: rgb(255, 181, 84),
    down: rgb(111, 214, 255),
    button_bg: rgb(36, 44, 57),
    button_hover: rgb(55, 69, 88),
    divider: rgb(44, 54, 69),
    chart_bg: rgb(17, 21, 28),
    chart_grid: rgb(42, 52, 67),
};

const LIGHT: Palette = Palette {
    bg: rgb(245, 248, 252),
    bg_hover: rgb(233, 240, 248),
    bg_drag: rgb(220, 231, 243),
    border: rgb(193, 205, 219),
    border_hover: rgb(117, 143, 171),
    text: rgb(26, 36, 49),
    muted: rgb(77, 94, 113),
    faint: rgb(131, 147, 165),
    up: rgb(190, 99, 0),
    down: rgb(0, 108, 153),
    button_bg: rgb(231, 238, 246),
    button_hover: rgb(210, 224, 239),
    divider: rgb(204, 215, 228),
    chart_bg: rgb(235, 241, 247),
    chart_grid: rgb(208, 219, 231),
};

fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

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
    let p = palette(model.dark);
    if model.dragging {
        p.bg_drag
    } else if model.hovered {
        p.bg_hover
    } else {
        p.bg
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
    let p = palette(model.dark);
    let bg = background(model);
    fill_rect(hdc, IRect::new(0, 0, width, height), bg);
    frame_rect(
        hdc,
        IRect::new(0, 0, width, height),
        if model.hovered || model.dragging {
            p.border_hover
        } else {
            p.border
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
            fill_rect(hdc, IRect::new(x, y, x + dot, y + dot), p.faint);
        }
    }

    if model.paused {
        draw_text(
            hdc,
            "已暂停",
            IRect::new(px(12, dpi), 0, width - px(8, dpi), height),
            p.muted,
            fonts.bar_cn,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        return;
    }

    let top = 0;
    let bottom = height;

    // Download first (left): it is the rate people watch most often. Each group
    // is an arrow cell followed by a fixed, right-aligned value cell.
    let down_arrow = IRect::new(px(16, dpi), top, px(28, dpi), bottom);
    let down_value = IRect::new(px(29, dpi), top, px(94, dpi), bottom);
    draw_arrow(hdc, down_arrow, p.down, false, dpi);
    draw_text(
        hdc,
        model.down_text,
        down_value,
        p.text,
        fonts.bar_value,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    // Upload second (right), with the same layout.
    let up_arrow = IRect::new(px(103, dpi), top, px(115, dpi), bottom);
    let up_value = IRect::new(px(116, dpi), top, px(181, dpi), bottom);
    draw_arrow(hdc, up_arrow, p.up, true, dpi);
    draw_text(
        hdc,
        model.up_text,
        up_value,
        p.text,
        fonts.bar_value,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );
}

fn draw_peek_tab(hdc: HDC, width: i32, height: i32, dpi: u32, model: &RenderModel<'_>) {
    let p = palette(model.dark);
    fill_rect(hdc, IRect::new(0, 0, width, height), background(model));
    frame_rect(
        hdc,
        IRect::new(0, 0, width, height),
        if model.hovered {
            p.border_hover
        } else {
            p.border
        },
    );

    let tab_w = px(PEEK_W_DP, dpi);
    let cx = if model.tab_on_left {
        tab_w / 2
    } else {
        width - tab_w / 2
    };
    let radius = px(2, dpi).max(2);
    let spacing = px(5, dpi).max(3);

    for (dy, color) in [(-spacing, p.up), (spacing, p.down)] {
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

fn draw_button(hdc: HDC, rect: IRect, text: &str, font: HFONT, hovered: bool, palette: &Palette) {
    fill_rect(
        hdc,
        rect,
        if hovered {
            palette.button_hover
        } else {
            palette.button_bg
        },
    );
    frame_rect(
        hdc,
        rect,
        if hovered {
            palette.border_hover
        } else {
            palette.divider
        },
    );
    draw_text(
        hdc,
        text,
        rect,
        palette.text,
        font,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
}

fn chart_points(model: &RenderModel<'_>) -> Vec<RatePoint> {
    let end = model.history_end;
    model
        .history
        .points()
        .iter()
        .filter(|point| end >= point.at && end - point.at <= HISTORY_WINDOW)
        .copied()
        .collect()
}

fn chart_peak(model: &RenderModel<'_>) -> f64 {
    chart_points(model)
        .into_iter()
        .map(|point| point.rates.up.max(point.rates.down))
        .fold(0.0, f64::max)
}

const X_AXIS_LABELS: [&str; 5] = ["60", "45", "30", "15", "0"];
/// Numeric-only Y labels are at most four digits ("2000"), so reserve only a
/// compact left column instead of the old unit-bearing label width.
const Y_AXIS_LABEL_AREA_DP: i32 = 34;

fn draw_chart(
    hdc: HDC,
    rect: IRect,
    dpi: u32,
    palette: &Palette,
    fonts: &Fonts,
    model: &RenderModel<'_>,
) {
    fill_rect(hdc, rect, palette.chart_bg);
    frame_rect(hdc, rect, palette.chart_grid);

    // Leave room for two Y labels on the left and five X labels below the plot.
    let plot = IRect::new(
        rect.left + px(Y_AXIS_LABEL_AREA_DP, dpi),
        rect.top + px(9, dpi),
        rect.right - px(6, dpi),
        rect.bottom - px(18, dpi),
    );
    if plot.width() < 16 || plot.height() < 12 {
        return;
    }
    let middle_y = plot.top + plot.height() / 2;
    for y in [plot.top, middle_y, plot.bottom] {
        fill_rect(
            hdc,
            IRect::new(plot.left, y, plot.right, y + 1),
            palette.chart_grid,
        );
    }
    fill_rect(
        hdc,
        IRect::new(plot.left, plot.top, plot.left + 1, plot.bottom + 1),
        palette.chart_grid,
    );

    // Fixed X axis: 60, 45, 30, 15 and 0 seconds ago, in four equal parts.
    for (index, label) in X_AXIS_LABELS.iter().enumerate() {
        let x = plot.left + plot.width() * index as i32 / 4;
        fill_rect(
            hdc,
            IRect::new(x, plot.bottom, x + 1, plot.bottom + px(3, dpi) + 1),
            palette.chart_grid,
        );
        let half = px(18, dpi).max(8);
        draw_text(
            hdc,
            label,
            IRect::new(
                x - half,
                plot.bottom + px(3, dpi),
                x + half,
                rect.bottom - px(1, dpi),
            ),
            palette.muted,
            fonts.hint,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }

    // Y axis: two equal parts; the top is the rounded-up range limit, the
    // lower grid line is half of that limit, and the baseline is zero.
    let peak = chart_peak(model);
    let axis = rate_axis(peak, model.unit);
    let label_left = rect.left + px(2, dpi);
    let label_right = plot.left - px(3, dpi);
    let label_half = px(8, dpi).max(4);
    for (label, y) in [(&axis.top, plot.top), (&axis.middle, middle_y)] {
        draw_text(
            hdc,
            label,
            IRect::new(label_left, y - label_half, label_right, y + label_half),
            palette.muted,
            fonts.hint,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
        );
    }
    draw_text(
        hdc,
        "0",
        IRect::new(
            label_left,
            plot.bottom - label_half,
            label_right,
            plot.bottom + label_half,
        ),
        palette.muted,
        fonts.hint,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
    );

    let points = chart_points(model);
    if points.len() < 2 {
        draw_text(
            hdc,
            "正在收集数据…",
            plot,
            palette.muted,
            fonts.hint,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        return;
    }
    if peak <= 0.0 || axis.max <= 0.0 {
        draw_text(
            hdc,
            "近 60 秒暂无流量",
            plot,
            palette.muted,
            fonts.hint,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        return;
    }

    let span = HISTORY_WINDOW.as_secs_f64().max(0.001);
    let width = (plot.width() - 1).max(1) as f64;
    let height = (plot.height() - 1).max(1) as f64;
    for (is_up, color) in [(true, palette.up), (false, palette.down)] {
        let mut screen_points: Vec<POINT> = Vec::with_capacity(points.len());
        for point in &points {
            let age = model
                .history_end
                .saturating_sub(point.at)
                .as_secs_f64()
                .min(span);
            let fraction_x = ((span - age) / span).clamp(0.0, 1.0);
            let value = if is_up {
                point.rates.up
            } else {
                point.rates.down
            };
            // Plot against the rounded axis maximum, not the raw peak: a
            // 580 MB/s peak with a 600 MB/s top tick belongs at 580/600.
            let fraction_y = axis.fraction(value);
            let x = plot.left + (fraction_x * width).round() as i32;
            let y = plot.bottom - 1 - (fraction_y * height).round() as i32;
            screen_points.push(POINT { x, y });
        }
        let pen = unsafe { CreatePen(PS_SOLID, px(2, dpi).max(1), color) };
        if pen.is_null() {
            continue;
        }
        unsafe {
            let old = SelectObject(hdc, pen as HGDIOBJ);
            Polyline(hdc, screen_points.as_ptr(), screen_points.len() as i32);
            SelectObject(hdc, old);
            DeleteObject(pen as HGDIOBJ);
        }
    }
}

fn draw_detail(
    hdc: HDC,
    width: i32,
    height: i32,
    dpi: u32,
    fonts: &Fonts,
    model: &RenderModel<'_>,
) {
    let p = palette(model.dark);
    fill_rect(hdc, IRect::new(0, 0, width, height), p.bg);
    frame_rect(hdc, IRect::new(0, 0, width, height), p.border);

    let pad = IRect::new(px(14, dpi), px(7, dpi), width - px(14, dpi), px(35, dpi));
    draw_text(
        hdc,
        "网络速度",
        pad,
        p.text,
        fonts.title,
        DT_SINGLELINE | DT_VCENTER,
    );

    let close = button_rect(CardButton::Close, dpi);
    if model.hover_button == Some(CardButton::Close) {
        fill_rect(hdc, close, p.button_hover);
    }
    draw_text(
        hdc,
        "×",
        close,
        if model.hover_button == Some(CardButton::Close) {
            p.text
        } else {
            p.muted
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
        p.up,
        true,
        dpi,
    );
    draw_text(
        hdc,
        "上传",
        IRect::new(px(31, dpi), px(37, dpi), px(72, dpi), px(66, dpi)),
        p.muted,
        fonts.label,
        DT_SINGLELINE | DT_VCENTER,
    );
    draw_text(
        hdc,
        model.up_text,
        IRect::new(px(70, dpi), px(33, dpi), right, px(67, dpi)),
        p.text,
        fonts.big,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    // Download row.
    draw_arrow(
        hdc,
        IRect::new(left, px(67, dpi), px(28, dpi), px(96, dpi)),
        p.down,
        false,
        dpi,
    );
    draw_text(
        hdc,
        "下载",
        IRect::new(px(31, dpi), px(67, dpi), px(72, dpi), px(96, dpi)),
        p.muted,
        fonts.label,
        DT_SINGLELINE | DT_VCENTER,
    );
    draw_text(
        hdc,
        model.down_text,
        IRect::new(px(70, dpi), px(63, dpi), right, px(97, dpi)),
        p.text,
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
        p.divider,
    );

    let peak = chart_peak(model);
    let peak_text = if peak > 0.0 {
        format!("峰值 {}", format_rate(peak, model.unit))
    } else {
        String::new()
    };
    draw_text(
        hdc,
        "近 60 秒速率",
        IRect::new(left, px(108, dpi), right, px(124, dpi)),
        p.muted,
        fonts.hint,
        DT_SINGLELINE | DT_VCENTER,
    );
    draw_text(
        hdc,
        &peak_text,
        IRect::new(left, px(108, dpi), right, px(124, dpi)),
        p.muted,
        fonts.hint,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );
    draw_chart(
        hdc,
        IRect::new(left, px(126, dpi), right, px(204, dpi)),
        dpi,
        p,
        fonts,
        model,
    );

    let adapter = format!("网卡  {}", model.adapter_label);
    draw_text(
        hdc,
        &adapter,
        IRect::new(left, px(210, dpi), right, px(226, dpi)),
        p.muted,
        fonts.text,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    let today = format!(
        "今日流量  上 {}  下 {}",
        model.today_up_text, model.today_down_text
    );
    draw_text(
        hdc,
        &today,
        IRect::new(left, px(227, dpi), right, px(244, dpi)),
        p.muted,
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
        p,
    );

    let menu = button_rect(CardButton::Menu, dpi);
    draw_button(
        hdc,
        menu,
        "菜单",
        fonts.button,
        model.hover_button == Some(CardButton::Menu),
        p,
    );

    draw_text(
        hdc,
        "Esc 或点击外部收起",
        IRect::new(
            px(148, dpi),
            height - px(38, dpi),
            right,
            height - px(12, dpi),
        ),
        p.muted,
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

    #[test]
    fn chart_x_axis_has_five_fixed_ticks() {
        assert_eq!(X_AXIS_LABELS, ["60", "45", "30", "15", "0"]);
    }
}
