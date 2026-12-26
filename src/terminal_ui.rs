use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::ssh::PtyCommand;
use crate::theme;
use eframe::egui::{self, Align2, Color32, CornerRadius, Event, EventFilter, FontId, Key, Rect, Sense, Stroke, Vec2};
use std::num::NonZeroU16;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

const DEFAULT_FG_DARK: Color32 = Color32::from_rgb(220, 227, 236);
const DEFAULT_FG_LIGHT: Color32 = Color32::from_rgb(15, 23, 42);
const INNER_PAD: f32 = 10.0;
const FOOTER_H: f32 = 31.0;

fn default_fg() -> Color32 {
    if theme::is_light() {
        DEFAULT_FG_LIGHT
    } else {
        DEFAULT_FG_DARK
    }
}

fn default_bg() -> Color32 {
    theme::bg_terminal()
}

const ANSI_16: [Color32; 16] = [
    Color32::from_rgb(24, 28, 36),    // 0 black
    Color32::from_rgb(248, 81, 73),   // 1 red
    Color32::from_rgb(63, 185, 80),   // 2 green
    Color32::from_rgb(210, 153, 34),  // 3 yellow
    Color32::from_rgb(88, 166, 255),  // 4 blue
    Color32::from_rgb(188, 140, 255), // 5 magenta
    Color32::from_rgb(57, 197, 207),  // 6 cyan
    Color32::from_rgb(177, 186, 196), // 7 white
    Color32::from_rgb(110, 118, 129), // 8 bright black
    Color32::from_rgb(255, 123, 114), // 9 bright red
    Color32::from_rgb(86, 211, 100),  // 10 bright green
    Color32::from_rgb(227, 179, 65),  // 11 bright yellow
    Color32::from_rgb(121, 192, 255), // 12 bright blue
    Color32::from_rgb(210, 168, 255), // 13 bright magenta
    Color32::from_rgb(86, 212, 221),  // 14 bright cyan
    Color32::from_rgb(240, 246, 252), // 15 bright white
];

const ANSI_16_LIGHT: [Color32; 16] = [
    Color32::from_rgb(30, 41, 59),   // 0 black
    Color32::from_rgb(207, 34, 46),  // 1 red
    Color32::from_rgb(26, 127, 55),  // 2 green
    Color32::from_rgb(154, 103, 0),  // 3 yellow
    Color32::from_rgb(9, 105, 218),  // 4 blue
    Color32::from_rgb(130, 80, 223), // 5 magenta
    Color32::from_rgb(27, 124, 131), // 6 cyan
    Color32::from_rgb(71, 85, 105),  // 7 white
    Color32::from_rgb(100, 116, 139),// 8 bright black
    Color32::from_rgb(220, 38, 38),  // 9 bright red
    Color32::from_rgb(22, 163, 74),  // 10 bright green
    Color32::from_rgb(180, 83, 9),   // 11 bright yellow
    Color32::from_rgb(37, 99, 235),  // 12 bright blue
    Color32::from_rgb(124, 58, 237), // 13 bright magenta
    Color32::from_rgb(14, 116, 144), // 14 bright cyan
    Color32::from_rgb(15, 23, 42),   // 15 bright white
];

fn vt_color_to_egui(color: vt100::Color, fallback: Color32) -> Color32 {
    match color {
        vt100::Color::Default => fallback,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(idx) => {
            if idx < 16 {
                if theme::is_light() {
                    ANSI_16_LIGHT[idx as usize]
                } else {
                    ANSI_16[idx as usize]
                }
            } else if idx < 232 {
                let n = idx - 16;
                let r = n / 36;
                let g = (n % 36) / 6;
                let b = n % 6;
                let map = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(map(r), map(g), map(b))
            } else {
                let shade = 8 + (idx - 232) * 10;
                Color32::from_rgb(shade, shade, shade)
            }
        }
    }
}

pub fn encode_key(key: Key, modifiers: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if modifiers.ctrl && !modifiers.alt {
        let ctrl_byte = match key {
            Key::A => Some(0x01),
            Key::B => Some(0x02),
            Key::C => Some(0x03),
            Key::D => Some(0x04),
            Key::E => Some(0x05),
            Key::F => Some(0x06),
            Key::G => Some(0x07),
            Key::H => Some(0x08),
            Key::I => Some(0x09),
            Key::J => Some(0x0A),
            Key::K => Some(0x0B),
            Key::L => Some(0x0C),
            Key::M => Some(0x0D),
            Key::N => Some(0x0E),
            Key::O => Some(0x0F),
            Key::P => Some(0x10),
            Key::Q => Some(0x11),
            Key::R => Some(0x12),
            Key::S => Some(0x13),
            Key::T => Some(0x14),
            Key::U => Some(0x15),
            Key::V => Some(0x16),
            Key::W => Some(0x17),
            Key::X => Some(0x18),
            Key::Y => Some(0x19),
            Key::Z => Some(0x1A),
            Key::OpenBracket => Some(0x1B),
            Key::Backslash => Some(0x1C),
            Key::CloseBracket => Some(0x1D),
            _ => None,
        };
        if let Some(b) = ctrl_byte {
            return Some(vec![b]);
        }
    }

    let bytes: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Tab => {
            if modifiers.shift {
                b"\x1b[Z"
            } else {
                b"\t"
            }
        }
        Key::Backspace => {
            if modifiers.alt {
                b"\x1b\x7f"
            } else {
                b"\x7f"
            }
        }
        Key::Escape => b"\x1b",
        Key::ArrowUp => {
            if app_cursor {
                b"\x1bOA"
            } else {
                b"\x1b[A"
            }
        }
        Key::ArrowDown => {
            if app_cursor {
                b"\x1bOB"
            } else {
                b"\x1b[B"
            }
        }
        Key::ArrowRight => {
            if app_cursor {
                b"\x1bOC"
            } else {
                b"\x1b[C"
            }
        }
        Key::ArrowLeft => {
            if app_cursor {
                b"\x1bOD"
            } else {
                b"\x1b[D"
            }
        }
        Key::Home => {
            if app_cursor {
                b"\x1bOH"
            } else {
                b"\x1b[H"
            }
        }
        Key::End => {
            if app_cursor {
                b"\x1bOF"
            } else {
                b"\x1b[F"
            }
        }
        Key::Insert => b"\x1b[2~",
        Key::Delete => b"\x1b[3~",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::F1 => b"\x1bOP",
        Key::F2 => b"\x1bOQ",
        Key::F3 => b"\x1bOR",
        Key::F4 => b"\x1bOS",
        Key::F5 => b"\x1b[15~",
        Key::F6 => b"\x1b[17~",
        Key::F7 => b"\x1b[18~",
        Key::F8 => b"\x1b[19~",
        Key::F9 => b"\x1b[20~",
        Key::F10 => b"\x1b[21~",
        Key::F11 => b"\x1b[23~",
        Key::F12 => b"\x1b[24~",
        _ => return None,
    };
    Some(bytes.to_vec())
}

pub struct TerminalWidgetState {
    pub last_cols: u16,
    pub last_rows: u16,
    pub request_focus: bool,
    pub pending_paste_until: Option<std::time::Instant>,
}

fn sanitize_paste_text(text: &str, bracketed_paste: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed_paste {
        // Strip ESC and bracketed-paste terminator sequences so pasted text
        // cannot break out of paste mode and execute commands automatically.
        let safe = normalized
            .replace("\x1b[201~", "")
            .replace("\x1b[200~", "")
            .replace('\x1b', "");
        let mut out = Vec::with_capacity(safe.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(safe.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

impl Default for TerminalWidgetState {
    fn default() -> Self {
        Self {
            last_cols: crate::ssh::DEFAULT_TERM_COLS,
            last_rows: crate::ssh::DEFAULT_TERM_ROWS,
            request_focus: true,
            pending_paste_until: None,
        }
    }
}

/// Renders the SSH terminal pane (header + VT100 canvas + status footer).
/// Returns `true` when the user clicked the "Настройки" button.
#[allow(clippy::too_many_arguments)]
pub fn show_terminal(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    parser: &Arc<Mutex<vt100::Parser>>,
    pty_tx: &UnboundedSender<PtyCommand>,
    state: &mut TerminalWidgetState,
    subtitle: &str,
    latency_ms: Option<u32>,
    font_size: f32,
    connected: bool,
    modal_open: bool,
    status_hint: Option<&str>,
    lang: crate::i18n::Language,
) -> bool {
    let font_id = FontId::monospace(font_size.clamp(10.0, 22.0));
    let mut settings_clicked = false;

    let prev_spacing_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;

    // Header toolbar matching the modern two-line SSH Console card header (responsive wrap on narrow panes)
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius {
            nw: 10,
            ne: 10,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let hdr_w = ui.available_width();
            let draw_title = |ui: &mut egui::Ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            egui::RichText::new(">_")
                                .monospace()
                                .strong()
                                .size(13.0)
                                .color(theme::text_muted()),
                        );
                        ui.label(
                            egui::RichText::new(lang.t("SSH Консоль", "SSH Console"))
                                .strong()
                                .size(13.5)
                                .color(theme::text_primary()),
                        );
                        let size_text = format!("{}×{}", state.last_cols, state.last_rows);
                        egui::Frame::new()
                            .fill(theme::bg_input())
                            .stroke(Stroke::new(1.0, theme::border_subtle()))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(size_text)
                                        .monospace()
                                        .size(11.0)
                                        .color(theme::text_muted()),
                                );
                            });

                        if let Some(hint) = status_hint {
                            ui.label(
                                egui::RichText::new(format!("• {hint}"))
                                    .size(11.5)
                                    .color(theme::accent_amber()),
                            );
                        }
                    });
                    ui.label(
                        egui::RichText::new(subtitle)
                            .monospace()
                            .size(11.5)
                            .color(theme::text_muted()),
                    );
                });
            };

            let mut act_paste = false;
            let mut act_copy = false;
            let mut act_clear = false;
            let mut act_settings = false;

            if hdr_w >= 540.0 {
                ui.horizontal(|ui| {
                    ui.set_min_height(38.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    draw_title(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        act_settings = loader_ui::icon_button(
                            ui,
                            IconKind::Settings,
                            lang.t("Настройки", "Settings"),
                            28.0,
                            true,
                            BtnStyle::Default,
                        )
                        .on_hover_text(lang.t("Настройки приложения, язык, шрифт и обновления", "App settings, language, font & updates"))
                        .clicked();
                        act_clear = loader_ui::icon_button(
                            ui,
                            IconKind::Clear,
                            lang.t("Очистить", "Clear"),
                            28.0,
                            true,
                            BtnStyle::Default,
                        )
                        .on_hover_text(lang.t("Очистить экран терминала", "Clear terminal screen"))
                        .clicked();
                        act_copy = loader_ui::icon_button(
                            ui,
                            IconKind::Copy,
                            lang.t("Копировать", "Copy"),
                            28.0,
                            true,
                            BtnStyle::Default,
                        )
                        .on_hover_text(lang.t("Скопировать текст видимого экрана (Ctrl+Shift+C)", "Copy visible screen (Ctrl+Shift+C)"))
                        .clicked();
                        act_paste = loader_ui::icon_button(
                            ui,
                            IconKind::Paste,
                            lang.t("Вставить", "Paste"),
                            28.0,
                            true,
                            BtnStyle::Default,
                        )
                        .on_hover_text(lang.t("Вставить текст из буфера обмена (Ctrl+V)", "Paste from clipboard (Ctrl+V)"))
                        .clicked();
                    });
                });
            } else {
                draw_title(ui);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    act_paste = loader_ui::icon_button(
                        ui,
                        IconKind::Paste,
                        lang.t("Вставить", "Paste"),
                        26.0,
                        true,
                        BtnStyle::Default,
                    )
                    .clicked();
                    act_copy = loader_ui::icon_button(
                        ui,
                        IconKind::Copy,
                        lang.t("Копировать", "Copy"),
                        26.0,
                        true,
                        BtnStyle::Default,
                    )
                    .clicked();
                    act_clear = loader_ui::icon_button(
                        ui,
                        IconKind::Clear,
                        lang.t("Очистить", "Clear"),
                        26.0,
                        true,
                        BtnStyle::Default,
                    )
                    .clicked();
                    act_settings = loader_ui::icon_button(
                        ui,
                        IconKind::Settings,
                        lang.t("Настройки", "Settings"),
                        26.0,
                        true,
                        BtnStyle::Default,
                    )
                    .clicked();
                });
            }

            if act_settings {
                settings_clicked = true;
            }
            if act_clear {
                if let Ok(mut p) = parser.lock() {
                    p.process(b"\x1b[2J\x1b[H");
                    p.screen_mut().clear_scrollback();
                }
                state.request_focus = true;
            }
            if act_copy {
                let text = parser
                    .lock()
                    .map(|p| p.screen().contents())
                    .unwrap_or_default();
                ui.ctx().copy_text(text);
                state.request_focus = true;
            }
            if act_paste {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                state.request_focus = true;
                state.pending_paste_until = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
            }
        });

    // Terminal viewport area: reserve bottom FOOTER_H for the SSH status footer.
    // Register `term_id` directly in used_ids so egui never drops keyboard focus on frame 2.
    let available = ui.available_size();
    let desired = Vec2::new(available.x.max(200.0), (available.y - FOOTER_H).max(120.0));
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let term_id = id_salt.with("terminal_canvas");
    let response = ui.interact(
        rect,
        term_id,
        Sense::click_and_drag() | Sense::focusable_noninteractive(),
    );

    if !modal_open && (state.request_focus || response.clicked() || response.drag_started()) {
        response.request_focus();
        state.request_focus = false;
    }
    let has_focus = response.has_focus();
    if has_focus && !modal_open {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                term_id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }

    // Measure monospace cell metrics
    let (char_w, row_h) = ui.fonts_mut(|f| {
        let galley = f.layout_no_wrap("MMMMMMMMMM".to_owned(), font_id.clone(), default_fg());
        let w = (galley.size().x / 10.0).max(6.0);
        let h = f.row_height(&font_id).max(12.0);
        (w, h)
    });

    let inner_w = (rect.width() - INNER_PAD * 2.0).max(char_w * 20.0);
    let inner_h = (rect.height() - INNER_PAD * 2.0).max(row_h * 5.0);
    let cols = (inner_w / char_w).floor().clamp(20.0, 400.0) as u16;
    let rows = (inner_h / row_h).floor().clamp(5.0, 160.0) as u16;

    if cols != state.last_cols || rows != state.last_rows {
        state.last_cols = cols;
        state.last_rows = rows;
        if let (Some(nz_rows), Some(nz_cols)) = (NonZeroU16::new(rows), NonZeroU16::new(cols))
            && let Ok(mut p) = parser.lock()
        {
            p.set_size(nz_rows, nz_cols);
        }
        let _ = pty_tx.send(PtyCommand::Resize { cols, rows });
    }

    // Handle mouse wheel scrollback when hovering terminal
    if response.hovered() {
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_delta.abs() > 0.1
            && let Ok(mut p) = parser.lock()
        {
            let current = p.screen().scrollback();
            let step = ((scroll_delta.abs() / 16.0).ceil() as usize).max(1);
            let next = if scroll_delta > 0.0 {
                current.saturating_add(step)
            } else {
                current.saturating_sub(step)
            };
            p.screen_mut().set_scrollback(next);
        }
    }

    // Handle keyboard & clipboard input when focused and connected (and no modal dialog is open)
    if !modal_open && (has_focus || state.pending_paste_until.is_some_and(|t| std::time::Instant::now() < t)) && connected {
        if state.pending_paste_until.is_some_and(|t| std::time::Instant::now() >= t) {
            state.pending_paste_until = None;
        }
        let (app_cursor, bracketed_paste) = parser
            .lock()
            .map(|p| (p.screen().application_cursor(), p.screen().bracketed_paste()))
            .unwrap_or((false, false));

        let events = ui.input(|i| i.events.clone());
        let mut to_send: Vec<u8> = Vec::new();
        let mut copy_screen = false;

        for ev in events {
            match ev {
                Event::Copy => {
                    #[cfg(not(target_os = "macos"))]
                    {
                        // On Windows/Linux, Ctrl+C emits Event::Copy in egui; forward SIGINT (\x03) to PTY.
                        to_send.push(0x03);
                    }
                    #[cfg(target_os = "macos")]
                    {
                        // On macOS, Cmd+C should copy screen text rather than interrupting the process.
                        copy_screen = true;
                    }
                }
                Event::Cut => {
                    // Forward Ctrl+X (0x18) so editors like nano can exit cleanly.
                    to_send.push(0x18);
                }
                Event::Paste(text) => {
                    state.pending_paste_until = None;
                    if !text.is_empty() {
                        to_send.extend_from_slice(&sanitize_paste_text(&text, bracketed_paste));
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if key == Key::C && modifiers.ctrl && modifiers.shift {
                        copy_screen = true;
                        continue;
                    }
                    if let Some(bytes) = encode_key(key, modifiers, app_cursor) {
                        to_send.extend_from_slice(&bytes);
                    }
                }
                Event::Text(text) => {
                    let mods = ui.input(|i| i.modifiers);
                    if mods.ctrl && !mods.alt {
                        continue;
                    }
                    if mods.alt && !mods.ctrl && text.is_ascii() {
                        to_send.push(0x1b);
                    }
                    to_send.extend_from_slice(text.as_bytes());
                }
                _ => {}
            }
        }

        if copy_screen {
            let text = parser
                .lock()
                .map(|p| p.screen().contents())
                .unwrap_or_default();
            ui.ctx().copy_text(text);
        }

        if !to_send.is_empty() {
            if let Ok(mut p) = parser.lock() {
                p.screen_mut().set_scrollback(0);
            }
            let _ = pty_tx.send(PtyCommand::Write(to_send));
        }
    }

    // Paint terminal surface
    let painter = ui.painter_at(rect);
    let border_color = if has_focus {
        Color32::from_rgba_unmultiplied(59, 130, 246, 150)
    } else {
        theme::border_subtle()
    };
    painter.rect_filled(rect, CornerRadius::ZERO, default_bg());
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, border_color),
        egui::StrokeKind::Inside,
    );

    let origin = egui::pos2(rect.min.x + INNER_PAD, rect.min.y + INNER_PAD);

    if let Ok(guard) = parser.lock() {
        let screen = guard.screen();
        let (screen_rows, screen_cols) = screen.size();
        let scrollback_offset = screen.scrollback();
        let cursor_pos = screen.cursor_position();
        let hide_cursor = screen.hide_cursor() || scrollback_offset > 0;

        for r in 0..screen_rows.get() {
            let y = origin.y + r as f32 * row_h;
            if y > rect.max.y {
                break;
            }

            // Pass 1: batch background rectangles per row
            let mut run_bg: Option<Color32> = None;
            let mut run_start: u16 = 0;
            for c in 0..screen_cols.get() {
                let bg = if let Some(cell) = screen.cell(r, c) {
                    let mut fg = vt_color_to_egui(cell.fgcolor(), default_fg());
                    let mut bg = vt_color_to_egui(cell.bgcolor(), default_bg());
                    if cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                    if bg != default_bg() {
                        Some(bg)
                    } else {
                        None
                    }
                } else {
                    None
                };

                if bg != run_bg {
                    if let Some(color) = run_bg {
                        let bg_rect = Rect::from_min_max(
                            egui::pos2(origin.x + run_start as f32 * char_w, y),
                            egui::pos2(origin.x + c as f32 * char_w, y + row_h),
                        );
                        painter.rect_filled(bg_rect, 0.0, color);
                    }
                    run_bg = bg;
                    run_start = c;
                }
            }
            if let Some(color) = run_bg {
                let bg_rect = Rect::from_min_max(
                    egui::pos2(origin.x + run_start as f32 * char_w, y),
                    egui::pos2(origin.x + screen_cols.get() as f32 * char_w, y + row_h),
                );
                painter.rect_filled(bg_rect, 0.0, color);
            }

            // Pass 2: render glyphs
            for c in 0..screen_cols.get() {
                let Some(cell) = screen.cell(r, c) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let text = cell.contents();
                if text.is_empty() && !cell.underline() {
                    continue;
                }
                let mut fg = vt_color_to_egui(cell.fgcolor(), default_fg());
                let mut bg = vt_color_to_egui(cell.bgcolor(), default_bg());
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 155);
                }
                let x = origin.x + c as f32 * char_w;
                if !text.is_empty() {
                    painter.text(
                        egui::pos2(x, y),
                        Align2::LEFT_TOP,
                        text,
                        font_id.clone(),
                        fg,
                    );
                }
                if cell.underline() {
                    let ly = y + row_h - 1.5;
                    painter.line_segment(
                        [egui::pos2(x, ly), egui::pos2(x + char_w, ly)],
                        Stroke::new(1.0, fg),
                    );
                }
            }
        }

        // Cursor rendering
        if !hide_cursor && connected {
            let (cr, cc) = cursor_pos;
            let cursor_rect = Rect::from_min_size(
                egui::pos2(origin.x + cc as f32 * char_w, origin.y + cr as f32 * row_h),
                Vec2::new(char_w, row_h),
            );
            if has_focus {
                painter.rect_filled(
                    cursor_rect,
                    0.0,
                    Color32::from_rgba_unmultiplied(96, 165, 250, 145),
                );
            } else {
                painter.rect_stroke(
                    cursor_rect,
                    0.0,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(139, 148, 158, 180)),
                    egui::StrokeKind::Inside,
                );
            }
        }

        // Scrollback badge
        if scrollback_offset > 0 {
            let badge = format!("Прокрутка ↑ {scrollback_offset} стр. (колёсико вниз / ввод для возврата)");
            let bpos = egui::pos2(rect.max.x - 12.0, rect.min.y + 10.0);
            painter.text(
                bpos,
                Align2::RIGHT_TOP,
                badge,
                FontId::proportional(11.5),
                theme::accent_amber(),
            );
        }
    }

    // SSH Console Footer bar matching design mockup
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .inner_margin(egui::Margin::symmetric(12, 5))
        .show(ui, |ui| {
            ui.set_width((rect.width() - 24.0).max(160.0));
            ui.horizontal(|ui| {
                ui.set_min_height(18.0);
                let footer_text = if connected {
                    match (lang, latency_ms) {
                        (crate::i18n::Language::Ru, Some(ms)) => {
                            format!("Подключено  •  Задержка: {ms} мс")
                        }
                        (crate::i18n::Language::En, Some(ms)) => {
                            format!("Connected  •  Latency: {ms} ms")
                        }
                        (crate::i18n::Language::Ru, None) => "Подключено".to_owned(),
                        (crate::i18n::Language::En, None) => "Connected".to_owned(),
                    }
                } else if let Some(hint) = status_hint {
                    hint.to_owned()
                } else {
                    lang.t("Отключено", "Disconnected").to_owned()
                };
                ui.label(
                    egui::RichText::new(footer_text)
                        .size(11.0)
                        .color(theme::text_muted()),
                );
            });
        });

    ui.spacing_mut().item_spacing.y = prev_spacing_y;
    settings_clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_paste_strips_escape_and_terminator() {
        let evil = "echo hi\x1b[201~\nrm -rf /\x1b[200~";
        let out = sanitize_paste_text(evil, true);
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("\x1b[200~"));
        assert!(s.ends_with("\x1b[201~"));
        let inner = &s[6..s.len() - 6];
        assert!(!inner.contains('\x1b'));
    }

    #[test]
    fn encode_special_and_ctrl_keys() {
        assert_eq!(
            encode_key(Key::Enter, egui::Modifiers::NONE, false),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            encode_key(Key::C, egui::Modifiers::CTRL, false),
            Some(vec![0x03])
        );
        assert_eq!(
            encode_key(Key::ArrowUp, egui::Modifiers::NONE, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key(Key::ArrowUp, egui::Modifiers::NONE, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            encode_key(Key::Tab, egui::Modifiers::SHIFT, false),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn vt100_ansi_parse_and_resize() {
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(24).unwrap(),
            NonZeroU16::new(80).unwrap(),
            100,
        );
        parser.process(b"\x1b[32mhello\x1b[0m");
        assert_eq!(parser.screen().cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(2));
        assert!(parser.screen().contents().contains("hello"));
        parser.set_size(NonZeroU16::new(40).unwrap(), NonZeroU16::new(120).unwrap());
        assert_eq!(parser.screen().size().0.get(), 40);
        assert_eq!(parser.screen().size().1.get(), 120);
    }

    #[test]
    fn terminal_keeps_focus_across_frames_and_sends_typed_commands() {
        let ctx = egui::Context::default();
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            NonZeroU16::new(30).unwrap(),
            NonZeroU16::new(100).unwrap(),
            100,
        )));
        let (pty_tx, mut pty_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = TerminalWidgetState::default();
        let id = egui::Id::unique("test_term_pane");
        let term_id = id.with("terminal_canvas");

        // Frames 1..=3: focus requested on Frame 1 must survive end_pass on Frame 2 and Frame 3.
        for frame in 1..=3 {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            };
            let out = ctx.run_ui(raw, |ui| {
                let _ = show_terminal(
                    ui,
                    id,
                    &parser,
                    &pty_tx,
                    &mut state,
                    "root@test-42",
                    Some(24),
                    14.0,
                    true,
                    false,
                    None,
                    crate::i18n::Language::Ru,
                );
            });
            out.drop_without_applying_deltas();
            assert!(
                ctx.memory(|m| m.has_focus(term_id)),
                "terminal lost focus on frame {frame}"
            );
        }

        // Drain any initial resize command before checking typed input.
        while pty_rx.try_recv().is_ok() {}

        // Frame 4: type "ls -la" + Enter and verify bytes reach the PTY channel.
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events: vec![
                Event::Text("ls -la".to_owned()),
                Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let out = ctx.run_ui(raw, |ui| {
            let _ = show_terminal(
                ui,
                id,
                &parser,
                &pty_tx,
                &mut state,
                "root@test-42",
                Some(24),
                14.0,
                true,
                false,
                None,
                crate::i18n::Language::Ru,
            );
        });
        out.drop_without_applying_deltas();

        match pty_rx.try_recv() {
            Ok(PtyCommand::Write(bytes)) => assert_eq!(bytes, b"ls -la\r"),
            other => panic!("expected PtyCommand::Write(\"ls -la\\r\"), got {other:?}"),
        }
    }
}
