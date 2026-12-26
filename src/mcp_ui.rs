use crate::i18n::Language;
use crate::loader_ui::{self, BtnStyle, IconKind};
use crate::mcp_config::{
    snippet_curl_test, snippet_http_mcp, snippet_stdio_mcp, McpConfig, McpPermissions, McpPreset,
};
use crate::mcp_server::{McpAuditStatus, McpRuntimeState};
use crate::profiles::{ProfileStore, ServerProfile};
use crate::theme;
use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpSubTab {
    Overview,
    Keys,
    Agents,
    Audit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetFormat {
    Http,
    Stdio,
    Curl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryChoice {
    Never,
    Hours24,
    Days7,
    Days30,
}

impl ExpiryChoice {
    fn to_timestamp(self) -> Option<i64> {
        let now = Utc::now().timestamp();
        match self {
            Self::Never => None,
            Self::Hours24 => Some(now + 24 * 3600),
            Self::Days7 => Some(now + 7 * 24 * 3600),
            Self::Days30 => Some(now + 30 * 24 * 3600),
        }
    }
}

pub struct McpKeyForm {
    pub editing_id: Option<Uuid>,
    pub name: String,
    pub perms: McpPermissions,
    pub paths_text: String,
    pub expiry: ExpiryChoice,
    pub error: Option<String>,
}

impl McpKeyForm {
    pub fn new_empty() -> Self {
        Self {
            editing_id: None,
            name: String::new(),
            perms: McpPermissions::from_preset(McpPreset::ReadOnly),
            paths_text: String::new(),
            expiry: ExpiryChoice::Never,
            error: None,
        }
    }

    pub fn from_existing(id: Uuid, name: &str, perms: &McpPermissions) -> Self {
        Self {
            editing_id: Some(id),
            name: name.to_owned(),
            perms: perms.clone(),
            paths_text: perms.allowed_paths.join("\n"),
            expiry: ExpiryChoice::Never,
            error: None,
        }
    }
}

pub struct McpUiState {
    pub active_tab: McpSubTab,
    pub port_text: String,
    pub selected_key_id: Option<Uuid>,
    pub snippet_format: SnippetFormat,
    pub key_form: Option<McpKeyForm>,
    pub notice: Option<(String, Instant)>,
    pub error: Option<String>,
    pub revealed_key: Option<(Uuid, String)>,
}

impl McpUiState {
    pub fn new(port: u16) -> Self {
        Self {
            active_tab: McpSubTab::Overview,
            port_text: port.to_string(),
            selected_key_id: None,
            snippet_format: SnippetFormat::Http,
            key_form: None,
            notice: None,
            error: None,
            revealed_key: None,
        }
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
        self.error = None;
    }

    fn active_notice(&self) -> Option<&str> {
        let (msg, at) = self.notice.as_ref()?;
        if at.elapsed().as_secs() < 5 {
            Some(msg.as_str())
        } else {
            None
        }
    }
}

pub enum McpUiAction {
    None,
    RestartServer(u16),
    StopServer,
    StartServer,
    SaveConfig,
}

fn format_ts(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

fn format_ts_short(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

#[allow(clippy::too_many_arguments)]
pub fn show_mcp_view(
    ui: &mut egui::Ui,
    ui_state: &mut McpUiState,
    config: &mut McpConfig,
    runtime_state: &McpRuntimeState,
    store: &ProfileStore,
    lang: Language,
) -> McpUiAction {
    let mut action = McpUiAction::None;
    let status = runtime_state.status_snapshot();
    let profiles: Vec<ServerProfile> = store.profiles().to_vec();

    if ui_state.selected_key_id.is_none()
        && let Some(first) = config.keys.first()
    {
        ui_state.selected_key_id = Some(first.id);
    }
    if let Some(sel) = ui_state.selected_key_id
        && !config.keys.iter().any(|k| k.id == sel)
    {
        ui_state.selected_key_id = config.keys.first().map(|k| k.id);
    }

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(theme::bg_root())
                .inner_margin(egui::Margin::same(22)),
        )
        .show(ui, |ui| {
            // ── Header ────────────────────────────────────────────────────────
            ui.horizontal(|ui| {
                ui.set_min_height(34.0);
                let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                loader_ui::paint_icon(
                    ui.painter(),
                    ic_rect,
                    IconKind::Plug,
                    if status.running {
                        theme::accent_emerald()
                    } else {
                        theme::accent_blue()
                    },
                );
                ui.heading(
                    egui::RichText::new(lang.t("MCP Коннектор для ИИ", "MCP Connector for AI"))
                        .size(20.0)
                        .strong()
                        .color(theme::text_primary()),
                );
                ui.add_space(6.0);
                let (pill_txt, pill_col) = if status.running {
                    (
                        format!("127.0.0.1:{}", status.bound_port),
                        theme::accent_emerald(),
                    )
                } else {
                    (lang.t("Остановлен", "Stopped").to_owned(), theme::text_muted())
                };
                status_pill(ui, &pill_txt, pill_col);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let toggle_txt = if status.running {
                        lang.t("Остановить сервер", "Stop server")
                    } else {
                        lang.t("Запустить сервер", "Start server")
                    };
                    let btn = if status.running {
                        egui::Button::new(
                            egui::RichText::new(toggle_txt).size(12.5).color(theme::palette().text_strong),
                        )
                        .fill(Color32::from_rgb(138, 42, 49))
                        .stroke(Stroke::new(1.0, Color32::from_rgb(190, 74, 82)))
                        .corner_radius(CornerRadius::same(7))
                        .min_size(Vec2::new(146.0, 32.0))
                    } else {
                        theme::primary_button(toggle_txt)
                    };
                    if ui.add(btn).clicked() {
                        if status.running {
                            config.enabled = false;
                            action = McpUiAction::StopServer;
                        } else {
                            config.enabled = true;
                            action = McpUiAction::StartServer;
                        }
                    }
                });
            });

            ui.label(
                egui::RichText::new(lang.t(
                    "Безопасный локальный шлюз Model Context Protocol — ИИ работает с серверами по зашифрованным ключам с гранулярными правами, без передачи паролей.",
                    "Secure local Model Context Protocol gateway — AI agents access servers through encrypted keys and granular RBAC without ever seeing passwords.",
                ))
                .size(12.5)
                .color(theme::text_muted()),
            );

            ui.add_space(12.0);

            // ── Notices / Errors ──────────────────────────────────────────────
            if let Some(err) = ui_state.error.clone().or(status.last_error.clone()) {
                banner_frame(ui, theme::palette().bg_banner_error, theme::palette().accent_red_border, &err, theme::accent_red());
                ui.add_space(8.0);
            } else if let Some(msg) = ui_state.active_notice() {
                banner_frame(ui, theme::palette().bg_banner_ok, theme::accent_emerald(), msg, theme::accent_emerald());
                ui.add_space(8.0);
            }

            // ── Sub-Tab Bar ───────────────────────────────────────────────────
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                let tabs = [
                    (McpSubTab::Overview, lang.t("Обзор и подключение", "Overview & Connect").to_owned()),
                    (McpSubTab::Keys, format!("{} ({})", lang.t("Ключи и права", "Keys & Permissions"), config.keys.len())),
                    (McpSubTab::Agents, format!("{} ({})", lang.t("Агенты", "Agents"), status.agents_count)),
                    (McpSubTab::Audit, lang.t("Журнал", "Audit Log").to_owned()),
                ];
                for (tab, label) in tabs {
                    let active = ui_state.active_tab == tab;
                    let resp = ui.add(
                        egui::Button::new(
                            egui::RichText::new(label)
                                .size(12.5)
                                .strong()
                                .color(if active { Color32::WHITE } else { theme::text_primary() }),
                        )
                        .fill(if active { theme::accent_blue() } else { theme::bg_surface_alt() })
                        .stroke(Stroke::new(
                            1.0,
                            if active { theme::accent_blue() } else { theme::border_subtle() },
                        ))
                        .corner_radius(CornerRadius::same(7))
                        .min_size(Vec2::new(0.0, 30.0)),
                    );
                    if resp.clicked() {
                        ui_state.active_tab = tab;
                    }
                }
            });

            ui.add_space(12.0);

            egui::ScrollArea::vertical()
                .id_salt("mcp_main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| match ui_state.active_tab {
                    McpSubTab::Overview => {
                        show_overview_tab(ui, ui_state, config, &status, store, lang, &mut action);
                    }
                    McpSubTab::Keys => {
                        show_keys_tab(ui, ui_state, config, runtime_state, store, &profiles, lang, &mut action);
                    }
                    McpSubTab::Agents => {
                        show_agents_tab(ui, runtime_state, lang);
                    }
                    McpSubTab::Audit => {
                        show_audit_tab(ui, runtime_state, lang);
                    }
                });
        });

    action
}

fn banner_frame(ui: &mut egui::Ui, fill: Color32, border: Color32, text: &str, text_col: Color32) {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(text).size(12.0).color(text_col));
        });
}

fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 30))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110),
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).monospace().size(11.0).color(color));
        });
}

fn kpi_card(ui: &mut egui::Ui, w: f32, title: &str, value: &str, accent: Color32) {
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width((w - 30.0).max(110.0));
            ui.label(egui::RichText::new(title).size(11.5).color(theme::text_muted()));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(value)
                    .size(19.0)
                    .strong()
                    .color(accent),
            );
        });
}

fn show_overview_tab(
    ui: &mut egui::Ui,
    ui_state: &mut McpUiState,
    config: &mut McpConfig,
    status: &crate::mcp_server::McpStatusSnapshot,
    store: &ProfileStore,
    lang: Language,
    action: &mut McpUiAction,
) {
    let avail_w = ui.available_width().max(320.0);
    let cols = if avail_w >= 720.0 { 4 } else { 2 };
    let gap = 10.0;
    let card_w = (avail_w - gap * (cols - 1) as f32) / cols as f32;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        kpi_card(
            ui,
            card_w,
            lang.t("Статус сервера", "Server status"),
            if status.running {
                lang.t("Активен", "Running")
            } else {
                lang.t("Выкл", "Off")
            },
            if status.running {
                theme::accent_emerald()
            } else {
                theme::text_muted()
            },
        );
        kpi_card(
            ui,
            card_w,
            lang.t("Ключи доступа", "Access keys"),
            &config.keys.len().to_string(),
            theme::accent_blue(),
        );
        kpi_card(
            ui,
            card_w,
            lang.t("Подключено агентов", "Connected agents"),
            &status.agents_count.to_string(),
            if status.agents_count > 0 {
                theme::accent_emerald()
            } else {
                theme::text_primary()
            },
        );
        kpi_card(
            ui,
            card_w,
            lang.t("Всего запросов", "Total requests"),
            &status.total_requests.to_string(),
            theme::text_primary(),
        );
    });

    ui.add_space(14.0);

    // ── Server Binding Settings Card ──────────────────────────────────────────
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width((avail_w - 34.0).max(200.0));
            ui.label(
                egui::RichText::new(lang.t("Параметры локального сервера", "Local Server Settings"))
                    .size(14.0)
                    .strong()
                    .color(theme::text_primary()),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                ui.label(
                    egui::RichText::new(lang.t("Адрес:", "Bind address:"))
                        .size(12.5)
                        .color(theme::text_muted()),
                );
                ui.label(
                    egui::RichText::new("127.0.0.1 :")
                        .monospace()
                        .size(12.5)
                        .color(theme::text_primary()),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut ui_state.port_text)
                        .desired_width(78.0)
                        .font(FontId::monospace(12.5)),
                );
                if ui
                    .add(theme::regular_button(lang.t("Применить порт", "Apply port")))
                    .clicked()
                {
                    match ui_state.port_text.trim().parse::<u16>() {
                        Ok(p) if p >= 1024 => {
                            config.port = p;
                            ui_state.set_notice(format!(
                                "{} 127.0.0.1:{p}",
                                lang.t("Порт обновлён:", "Port updated:")
                            ));
                            *action = if status.running {
                                McpUiAction::RestartServer(p)
                            } else {
                                McpUiAction::SaveConfig
                            };
                        }
                        _ => {
                            ui_state.error = Some(
                                lang.t(
                                    "Укажите корректный порт (1024–65535)",
                                    "Enter a valid port (1024–65535)",
                                )
                                .to_owned(),
                            );
                        }
                    }
                }
                ui.label(
                    egui::RichText::new(lang.t(
                        "• HTTP: /mcp   • SSE: /sse   • Health: /health   • CLI: rct_rust --mcp",
                        "• HTTP: /mcp   • SSE: /sse   • Health: /health   • CLI: rct_rust --mcp",
                    ))
                    .monospace()
                    .size(11.0)
                    .color(theme::text_muted()),
                );
            });
        });

    ui.add_space(14.0);

    // ── AI Client Config Generator ────────────────────────────────────────────
    egui::Frame::new()
        .fill(theme::bg_surface())
        .stroke(Stroke::new(1.0, theme::border_subtle()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width((avail_w - 34.0).max(200.0));
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(lang.t(
                        "Подключение ИИ-клиента (конфиг)",
                        "Connect AI Client (Config Snippet)",
                    ))
                    .size(14.0)
                    .strong()
                    .color(theme::text_primary()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(theme::primary_button(lang.t("+ Новый ключ", "+ New Key")))
                        .clicked()
                    {
                        ui_state.key_form = Some(McpKeyForm::new_empty());
                        ui_state.active_tab = McpSubTab::Keys;
                    }
                });
            });
            ui.add_space(8.0);

            if config.keys.is_empty() {
                ui.label(
                    egui::RichText::new(lang.t(
                        "Сначала создайте хотя бы один зашифрованный ключ доступа — он появится здесь и сгенерирует готовый JSON для Cursor, Claude Desktop, Windsurf и Antigravity.",
                        "Create at least one encrypted access key first — ready-to-paste JSON configs for Cursor, Claude Desktop, Windsurf, and Antigravity will appear here.",
                    ))
                    .size(12.5)
                    .color(theme::text_muted()),
                );
                return;
            }

            // Key selector + format toggle
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                ui.label(
                    egui::RichText::new(lang.t("Ключ:", "Key:"))
                        .size(12.0)
                        .color(theme::text_muted()),
                );
                let sel_label = ui_state
                    .selected_key_id
                    .and_then(|id| config.keys.iter().find(|k| k.id == id))
                    .map(|k| format!("{} ({})", k.name, k.permissions.preset_label()))
                    .unwrap_or_else(|| "—".to_owned());
                egui::ComboBox::from_id_salt("mcp_snippet_key_combo")
                    .selected_text(sel_label)
                    .show_ui(ui, |ui| {
                        for k in &config.keys {
                            let label = format!("{} ({})", k.name, k.permissions.preset_label());
                            if ui
                                .selectable_label(ui_state.selected_key_id == Some(k.id), label)
                                .clicked()
                            {
                                ui_state.selected_key_id = Some(k.id);
                            }
                        }
                    });

                ui.add_space(8.0);
                for (fmt, label) in [
                    (SnippetFormat::Http, "HTTP MCP"),
                    (SnippetFormat::Stdio, "Stdio (--mcp)"),
                    (SnippetFormat::Curl, "cURL"),
                ] {
                    let active = ui_state.snippet_format == fmt;
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(label)
                                    .size(11.5)
                                    .color(if active { Color32::WHITE } else { theme::text_primary() }),
                            )
                            .fill(if active { theme::accent_blue() } else { theme::bg_surface_alt() })
                            .corner_radius(CornerRadius::same(6)),
                        )
                        .clicked()
                    {
                        ui_state.snippet_format = fmt;
                    }
                }
            });

            ui.add_space(10.0);

            let raw_key = ui_state
                .selected_key_id
                .and_then(|id| config.reveal_key(store.vault(), id).ok())
                .unwrap_or_else(|| "<KEY>".to_owned());
            let exe_path = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("rct_rust"));
            let effective_port = if status.running { status.bound_port } else { config.port };
            let snippet = match ui_state.snippet_format {
                SnippetFormat::Http => snippet_http_mcp(effective_port, &raw_key),
                SnippetFormat::Stdio => snippet_stdio_mcp(&exe_path, &raw_key),
                SnippetFormat::Curl => snippet_curl_test(effective_port, &raw_key),
            };

            egui::Frame::new()
                .fill(theme::bg_terminal())
                .stroke(Stroke::new(1.0, theme::border_subtle()))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width((avail_w - 60.0).max(180.0));
                    let mut preview = snippet.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut preview)
                            .font(FontId::monospace(11.5))
                            .desired_width(f32::INFINITY)
                            .desired_rows(7)
                            .interactive(false),
                    );
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add(theme::primary_button(lang.t("Копировать конфиг", "Copy config")))
                    .clicked()
                {
                    ui.ctx().copy_text(snippet);
                    ui_state.set_notice(lang.t("Конфиг скопирован в буфер обмена", "Config copied to clipboard"));
                }
                if ui
                    .add(theme::regular_button(lang.t("Копировать ключ", "Copy key")))
                    .clicked()
                {
                    ui.ctx().copy_text(raw_key);
                    ui_state.set_notice(lang.t("Ключ скопирован в буфер обмена", "Key copied to clipboard"));
                }
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn show_keys_tab(
    ui: &mut egui::Ui,
    ui_state: &mut McpUiState,
    config: &mut McpConfig,
    runtime_state: &McpRuntimeState,
    store: &ProfileStore,
    profiles: &[ServerProfile],
    lang: Language,
    action: &mut McpUiAction,
) {
    let avail_w = ui.available_width().max(320.0);

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(lang.t("Зашифрованные ключи доступа", "Encrypted Access Keys"))
                .size(15.0)
                .strong()
                .color(theme::text_primary()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui_state.key_form.is_none()
                && ui
                    .add(theme::primary_button(lang.t("+ Создать ключ", "+ Create key")))
                    .clicked()
            {
                ui_state.key_form = Some(McpKeyForm::new_empty());
            }
        });
    });

    ui.add_space(10.0);

    // ── Create / Edit Key Form ────────────────────────────────────────────────
    if let Some(mut form) = ui_state.key_form.take() {
        let mut keep_open = true;
        let mut save_clicked = false;
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::accent_blue()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width((avail_w - 34.0).max(200.0));
                let title = if form.editing_id.is_some() {
                    lang.t("Редактирование прав ключа", "Edit Key Permissions")
                } else {
                    lang.t("Новый зашифрованный ключ MCP", "New Encrypted MCP Key")
                };
                ui.label(egui::RichText::new(title).size(14.0).strong().color(theme::palette().text_strong));
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(lang.t("Название:", "Name:")).size(12.0).color(theme::text_muted()));
                    ui.add(
                        egui::TextEdit::singleline(&mut form.name)
                            .hint_text("Cursor / Claude Desktop / Antigravity")
                            .desired_width(260.0),
                    );
                    if form.editing_id.is_none() {
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new(lang.t("Срок:", "Expires:")).size(12.0).color(theme::text_muted()));
                        let exp_lbl = match form.expiry {
                            ExpiryChoice::Never => lang.t("Бессрочно", "Never"),
                            ExpiryChoice::Hours24 => lang.t("24 часа", "24 hours"),
                            ExpiryChoice::Days7 => lang.t("7 дней", "7 days"),
                            ExpiryChoice::Days30 => lang.t("30 дней", "30 days"),
                        };
                        egui::ComboBox::from_id_salt("mcp_key_expiry")
                            .selected_text(exp_lbl)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut form.expiry, ExpiryChoice::Never, lang.t("Бессрочно", "Never"));
                                ui.selectable_value(&mut form.expiry, ExpiryChoice::Hours24, lang.t("24 часа", "24 hours"));
                                ui.selectable_value(&mut form.expiry, ExpiryChoice::Days7, lang.t("7 дней", "7 days"));
                                ui.selectable_value(&mut form.expiry, ExpiryChoice::Days30, lang.t("30 дней", "30 days"));
                            });
                    }
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    ui.label(egui::RichText::new(lang.t("Пресет:", "Preset:")).size(12.0).color(theme::text_muted()));
                    for (preset, lbl) in [
                        (McpPreset::ReadOnly, "Read-Only"),
                        (McpPreset::Developer, "Developer"),
                        (McpPreset::FullAccess, "Full Access"),
                    ] {
                        if ui.add(theme::regular_button(lbl)).clicked() {
                            let keep_all = form.perms.all_profiles;
                            let keep_profs = form.perms.allowed_profiles.clone();
                            let keep_paths = form.perms.allowed_paths.clone();
                            form.perms = McpPermissions::from_preset(preset);
                            form.perms.all_profiles = keep_all;
                            form.perms.allowed_profiles = keep_profs;
                            form.perms.allowed_paths = keep_paths;
                        }
                    }
                });

                ui.add_space(10.0);
                ui.label(egui::RichText::new(lang.t("Разрешённые инструменты:", "Allowed tools:")).size(12.0).strong().color(theme::text_primary()));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
                    ui.checkbox(&mut form.perms.allow_list_profiles, "list_profiles");
                    ui.checkbox(&mut form.perms.allow_sftp_read, lang.t("SFTP чтение (list/read/stat)", "SFTP read (list/read/stat)"));
                    ui.checkbox(&mut form.perms.allow_sftp_write, lang.t("SFTP запись (write/mkdir)", "SFTP write (write/mkdir)"));
                    ui.checkbox(&mut form.perms.allow_sftp_delete, lang.t("SFTP удаление", "SFTP delete"));
                    ui.checkbox(&mut form.perms.allow_ssh_exec, "ssh_exec");
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
                    ui.checkbox(
                        &mut form.perms.block_dangerous_commands,
                        lang.t("Блокировать опасные команды", "Block dangerous commands"),
                    );
                    ui.checkbox(
                        &mut form.perms.require_approval_for_exec,
                        lang.t("Спрашивать подтверждение для ssh_exec", "Require approval for ssh_exec"),
                    );
                    ui.label(egui::RichText::new(lang.t("Таймаут (с):", "Timeout (s):")).size(12.0).color(theme::text_muted()));
                    ui.add(egui::DragValue::new(&mut form.perms.max_exec_timeout_secs).range(5..=300));
                });

                ui.add_space(8.0);
                ui.label(egui::RichText::new(lang.t("Доступ к серверам:", "Server access:")).size(12.0).strong().color(theme::text_primary()));
                ui.checkbox(
                    &mut form.perms.all_profiles,
                    lang.t("Все профили", "All profiles"),
                );
                if !form.perms.all_profiles {
                    if profiles.is_empty() {
                        ui.label(egui::RichText::new(lang.t("Профили ещё не добавлены", "No profiles yet")).size(11.5).color(theme::text_muted()));
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(12.0, 4.0);
                            for p in profiles {
                                let mut checked = form.perms.allowed_profiles.contains(&p.id);
                                if ui.checkbox(&mut checked, format!("{} ({})", p.name, p.host)).changed() {
                                    if checked {
                                        if !form.perms.allowed_profiles.contains(&p.id) {
                                            form.perms.allowed_profiles.push(p.id);
                                        }
                                    } else {
                                        form.perms.allowed_profiles.retain(|id| *id != p.id);
                                    }
                                }
                            }
                        });
                    }
                }

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(lang.t(
                        "Ограничение путей SFTP (по одному на строку, пусто = без ограничений):",
                        "Allowed SFTP path prefixes (one per line, empty = unrestricted):",
                    ))
                    .size(12.0)
                    .color(theme::text_muted()),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut form.paths_text)
                        .hint_text("/var/www\n/home/deploy")
                        .font(FontId::monospace(11.5))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );

                if let Some(ref e) = form.error {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(e).size(12.0).color(theme::accent_red()));
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(theme::primary_button(lang.t("Сохранить ключ", "Save key"))).clicked() {
                        save_clicked = true;
                    }
                    if ui.add(theme::regular_button(lang.t("Отмена", "Cancel"))).clicked() {
                        keep_open = false;
                    }
                });
            });

        if save_clicked {
            let paths: Vec<String> = form
                .paths_text
                .lines()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            form.perms.allowed_paths = paths;
            if form.name.trim().is_empty() {
                form.error = Some(lang.t("Введите название ключа", "Enter a key name").to_owned());
            } else if let Some(edit_id) = form.editing_id {
                if let Some(k) = config.keys.iter_mut().find(|k| k.id == edit_id) {
                    k.name = form.name.trim().to_owned();
                    k.permissions = form.perms.clone();
                }
                ui_state.set_notice(lang.t("Права ключа обновлены", "Key permissions updated"));
                *action = McpUiAction::SaveConfig;
                keep_open = false;
            } else {
                match config.create_key(
                    store.vault(),
                    form.name.clone(),
                    form.perms.clone(),
                    form.expiry.to_timestamp(),
                ) {
                    Ok((created, raw)) => {
                        ui_state.selected_key_id = Some(created.id);
                        ui_state.revealed_key = Some((created.id, raw.clone()));
                        ui.ctx().copy_text(raw);
                        if !config.enabled {
                            config.enabled = true;
                            ui_state.set_notice(lang.t(
                                "Ключ создан, зашифрован и скопирован — MCP-сервер запущен автоматически",
                                "Key created, encrypted, and copied — MCP server started automatically",
                            ));
                            *action = McpUiAction::StartServer;
                        } else {
                            ui_state.set_notice(lang.t(
                                "Ключ создан, зашифрован и скопирован в буфер обмена",
                                "Key created, encrypted, and copied to clipboard",
                            ));
                            *action = McpUiAction::SaveConfig;
                        }
                        keep_open = false;
                    }
                    Err(e) => {
                        form.error = Some(e.to_string());
                    }
                }
            }
        }
        if keep_open {
            ui_state.key_form = Some(form);
        }
        ui.add_space(12.0);
    }

    // ── Keys List ─────────────────────────────────────────────────────────────
    if config.keys.is_empty() {
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(24))
            .show(ui, |ui| {
                ui.set_width((avail_w - 50.0).max(200.0));
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(lang.t(
                            "Пока нет ни одного ключа MCP. Нажмите «+ Создать ключ», чтобы выдать безопасный доступ ИИ-агенту.",
                            "No MCP keys yet. Click “+ Create key” to grant scoped access to an AI agent.",
                        ))
                        .size(13.0)
                        .color(theme::text_muted()),
                    );
                });
            });
        return;
    }

    let now_ts = Utc::now().timestamp();
    let mut delete_id: Option<Uuid> = None;
    let mut rotate_id: Option<Uuid> = None;
    let mut toggle_id: Option<Uuid> = None;
    let mut edit_id: Option<Uuid> = None;

    for key in &config.keys {
        let expired = key.is_expired(now_ts);
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_width((avail_w - 30.0).max(200.0));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    ui.label(
                        egui::RichText::new(&key.name)
                            .size(14.0)
                            .strong()
                            .color(theme::text_primary()),
                    );
                    status_pill(ui, key.permissions.preset_label(), theme::accent_blue());
                    if !key.enabled {
                        status_pill(ui, lang.t("Отключён", "Disabled"), theme::text_muted());
                    } else if expired {
                        status_pill(ui, lang.t("Истёк", "Expired"), theme::accent_red());
                    } else {
                        status_pill(ui, lang.t("Активен", "Active"), theme::accent_emerald());
                    }
                    ui.label(
                        egui::RichText::new(&key.key_prefix)
                            .monospace()
                            .size(11.5)
                            .color(theme::text_muted()),
                    );
                });

                ui.add_space(4.0);
                let scope_txt = if key.permissions.all_profiles {
                    lang.t("Все серверы", "All servers").to_owned()
                } else {
                    format!(
                        "{}: {}",
                        lang.t("Серверов", "Servers"),
                        key.permissions.allowed_profiles.len()
                    )
                };
                let mut caps = Vec::new();
                if key.permissions.allow_list_profiles { caps.push("list"); }
                if key.permissions.allow_sftp_read { caps.push("read"); }
                if key.permissions.allow_sftp_write { caps.push("write"); }
                if key.permissions.allow_sftp_delete { caps.push("delete"); }
                if key.permissions.allow_ssh_exec { caps.push("exec"); }
                let used = key
                    .last_used_at
                    .map(format_ts)
                    .unwrap_or_else(|| lang.t("не использовался", "never used").to_owned());
                ui.label(
                    egui::RichText::new(format!(
                        "{scope_txt}  •  [{}]  •  {}: {used}",
                        caps.join(", "),
                        lang.t("Последний запрос", "Last used")
                    ))
                    .size(11.5)
                    .color(theme::text_muted()),
                );

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                    if ui.add(theme::regular_button(lang.t("Копировать ключ", "Copy key"))).clicked()
                        && let Ok(raw) = config.reveal_key(store.vault(), key.id)
                    {
                        ui.ctx().copy_text(raw);
                        ui_state.set_notice(lang.t("Ключ скопирован", "Key copied"));
                    }
                    if ui.add(theme::regular_button(lang.t("Конфиг", "Config"))).clicked() {
                        ui_state.selected_key_id = Some(key.id);
                        ui_state.active_tab = McpSubTab::Overview;
                    }
                    if ui.add(theme::regular_button(lang.t("Права", "Edit"))).clicked() {
                        edit_id = Some(key.id);
                    }
                    let t_lbl = if key.enabled {
                        lang.t("Выключить", "Disable")
                    } else {
                        lang.t("Включить", "Enable")
                    };
                    if ui.add(theme::regular_button(t_lbl)).clicked() {
                        toggle_id = Some(key.id);
                    }
                    if ui.add(theme::regular_button(lang.t("Перевыпустить", "Rotate"))).clicked() {
                        rotate_id = Some(key.id);
                    }
                    if loader_ui::icon_button(
                        ui,
                        IconKind::Trash,
                        lang.t("Удалить", "Delete"),
                        26.0,
                        true,
                        BtnStyle::Danger,
                    )
                    .clicked()
                    {
                        delete_id = Some(key.id);
                    }
                });
            });
        ui.add_space(8.0);
    }

    if let Some(id) = edit_id
        && let Some(k) = config.keys.iter().find(|k| k.id == id)
    {
        ui_state.key_form = Some(McpKeyForm::from_existing(k.id, &k.name, &k.permissions));
    }
    if let Some(id) = toggle_id
        && let Some(k) = config.keys.iter_mut().find(|k| k.id == id)
    {
        k.enabled = !k.enabled;
        if !k.enabled {
            runtime_state.disconnect_all_for_key(id);
        }
        *action = McpUiAction::SaveConfig;
    }
    if let Some(id) = rotate_id {
        match config.rotate_key(store.vault(), id) {
            Ok(new_raw) => {
                runtime_state.disconnect_all_for_key(id);
                ui.ctx().copy_text(new_raw.clone());
                ui_state.revealed_key = Some((id, new_raw));
                ui_state.set_notice(lang.t(
                    "Ключ перевыпущен, старые сессии отключены, новый ключ скопирован",
                    "Key rotated, old sessions disconnected, new key copied",
                ));
                *action = McpUiAction::SaveConfig;
            }
            Err(e) => ui_state.error = Some(e.to_string()),
        }
    }
    if let Some(id) = delete_id {
        runtime_state.disconnect_all_for_key(id);
        config.delete_key(id);
        ui_state.set_notice(lang.t("Ключ удалён", "Key deleted"));
        *action = McpUiAction::SaveConfig;
    }
}

fn show_agents_tab(ui: &mut egui::Ui, runtime_state: &McpRuntimeState, lang: Language) {
    let avail_w = ui.available_width().max(320.0);
    let approvals = runtime_state.pending_approvals_snapshot();
    if !approvals.is_empty() {
        ui.label(
            egui::RichText::new(lang.t("Ожидают подтверждения", "Pending Approvals"))
                .size(14.5)
                .strong()
                .color(theme::accent_amber()),
        );
        ui.add_space(6.0);
        for ap in approvals {
            egui::Frame::new()
                .fill(theme::palette().bg_banner_warn)
                .stroke(Stroke::new(1.0, theme::accent_amber()))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width((avail_w - 30.0).max(200.0));
                    ui.label(
                        egui::RichText::new(format!(
                            "{} ({}) → {}  •  {}",
                            ap.agent_name, ap.key_name, ap.profile_name, ap.reason
                        ))
                        .size(12.5)
                        .strong()
                        .color(theme::palette().text_strong),
                    );
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(theme::bg_terminal())
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&ap.command).monospace().size(12.0).color(theme::accent_amber()));
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(lang.t("Разрешить", "Approve"))).clicked() {
                            runtime_state.resolve_approval(ap.id, true);
                        }
                        if ui.add(theme::regular_button(lang.t("Отклонить", "Deny"))).clicked() {
                            runtime_state.resolve_approval(ap.id, false);
                        }
                    });
                });
            ui.add_space(8.0);
        }
        ui.add_space(6.0);
    }

    let agents = runtime_state.connected_agents_snapshot();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "{} ({})",
                lang.t("Подключённые ИИ-агенты", "Connected AI Agents"),
                agents.len()
            ))
            .size(15.0)
            .strong()
            .color(theme::text_primary()),
        );
        if !agents.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(theme::regular_button(lang.t("Отключить всех", "Disconnect all")))
                    .clicked()
                {
                    runtime_state.disconnect_all_agents();
                }
            });
        }
    });
    ui.add_space(8.0);

    if agents.is_empty() {
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(24))
            .show(ui, |ui| {
                ui.set_width((avail_w - 50.0).max(200.0));
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(lang.t(
                            "Сейчас нет активных MCP-подключений. Подключите Cursor, Claude Desktop или Antigravity по конфигу из вкладки «Обзор и подключение».",
                            "No active MCP agents right now. Connect Cursor, Claude Desktop, or Antigravity using a snippet from Overview & Connect.",
                        ))
                        .size(13.0)
                        .color(theme::text_muted()),
                    );
                });
            });
        return;
    }

    let mut disconnect_sid: Option<String> = None;
    for a in agents {
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_width((avail_w - 30.0).max(200.0));
                ui.horizontal(|ui| {
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    ui.painter().circle_filled(
                        dot_r.center(),
                        4.0,
                        if a.sse_active || a.requests_count > 0 {
                            theme::accent_emerald()
                        } else {
                            theme::accent_amber()
                        },
                    );
                    let title = if a.client_version.is_empty() {
                        a.client_name.clone()
                    } else {
                        format!("{} v{}", a.client_name, a.client_version)
                    };
                    ui.label(egui::RichText::new(title).size(14.0).strong().color(theme::text_primary()));
                    status_pill(ui, a.transport.label(), theme::accent_blue());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(lang.t("Отключить", "Disconnect"))
                                        .size(11.5)
                                        .color(theme::accent_red()),
                                )
                                .fill(theme::palette().bg_banner_error)
                                .stroke(Stroke::new(1.0, theme::palette().accent_red_border))
                                .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            disconnect_sid = Some(a.session_id.clone());
                        }
                    });
                });
                ui.add_space(4.0);
                let tool = a.last_tool.as_deref().unwrap_or("—");
                ui.label(
                    egui::RichText::new(format!(
                        "{}: {}  •  {}: {}  •  {}: {}  •  {}: {}",
                        lang.t("Ключ", "Key"),
                        a.key_name,
                        lang.t("Запросов", "Requests"),
                        a.requests_count,
                        lang.t("Последний tool", "Last tool"),
                        tool,
                        lang.t("Активность", "Last seen"),
                        format_ts_short(a.last_activity_at)
                    ))
                    .size(11.5)
                    .color(theme::text_muted()),
                );
            });
        ui.add_space(8.0);
    }

    if let Some(sid) = disconnect_sid {
        runtime_state.disconnect_agent(&sid);
    }
}

fn show_audit_tab(ui: &mut egui::Ui, runtime_state: &McpRuntimeState, lang: Language) {
    let avail_w = ui.available_width().max(320.0);
    let entries = runtime_state.audit_log_snapshot();

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "{} ({})",
                lang.t("Журнал MCP-запросов", "MCP Audit Log"),
                entries.len()
            ))
            .size(15.0)
            .strong()
            .color(theme::text_primary()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !entries.is_empty()
                && ui
                    .add(theme::regular_button(lang.t("Очистить", "Clear")))
                    .clicked()
            {
                runtime_state.clear_audit_log();
            }
        });
    });
    ui.add_space(8.0);

    if entries.is_empty() {
        egui::Frame::new()
            .fill(theme::bg_surface())
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(24))
            .show(ui, |ui| {
                ui.set_width((avail_w - 50.0).max(200.0));
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(lang.t("Журнал пока пуст", "Audit log is empty"))
                            .size(13.0)
                            .color(theme::text_muted()),
                    );
                });
            });
        return;
    }

    for (idx, e) in entries.iter().enumerate() {
        let row_bg = if idx % 2 == 0 {
            theme::bg_surface()
        } else {
            theme::bg_surface_alt()
        };
        let (st_lbl, st_col) = match e.status {
            McpAuditStatus::Allowed => ("OK", theme::accent_emerald()),
            McpAuditStatus::Denied => ("DENY", theme::accent_red()),
            McpAuditStatus::Error => ("ERR", theme::accent_amber()),
        };
        egui::Frame::new()
            .fill(row_bg)
            .stroke(Stroke::new(1.0, theme::border_subtle()))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(egui::Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.set_width((avail_w - 26.0).max(200.0));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
                    ui.label(
                        egui::RichText::new(format_ts_short(e.timestamp))
                            .monospace()
                            .size(11.0)
                            .color(theme::text_muted()),
                    );
                    status_pill(ui, st_lbl, st_col);
                    ui.label(
                        egui::RichText::new(&e.tool)
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(theme::accent_blue()),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} ({})", e.agent_name, e.key_name))
                            .size(11.5)
                            .color(theme::text_primary()),
                    );
                    ui.label(
                        egui::RichText::new(&e.target)
                            .monospace()
                            .size(11.0)
                            .color(theme::text_muted()),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} ms  •  {}", e.duration_ms, e.detail))
                            .size(11.0)
                            .color(theme::text_muted()),
                    );
                });
            });
        ui.add_space(4.0);
    }
}

/// Global overlay shown on ANY screen whenever an AI agent waits for confirmation of `ssh_exec`.
pub fn show_mcp_approval_modal(ui: &mut egui::Ui, runtime_state: &McpRuntimeState, lang: Language) {
    let pending = runtime_state.pending_approvals_snapshot();
    let Some(ap) = pending.first().cloned() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let bg_painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::unique("mcp_approval_scrim"),
    ));
    bg_painter.rect_filled(screen, CornerRadius::ZERO, theme::palette().modal_backdrop);

    egui::Area::new(egui::Id::unique("mcp_approval_modal"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(theme::bg_surface())
                .stroke(Stroke::new(1.5, theme::accent_amber()))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.set_width(500.0);
                    let (ic_r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                    ui.horizontal(|ui| {
                        loader_ui::paint_icon(ui.painter(), ic_r, IconKind::Plug, theme::accent_amber());
                        ui.label(
                            egui::RichText::new(lang.t(
                                "Подтверждение команды от ИИ-агента",
                                "Confirm AI Agent Command",
                            ))
                            .size(16.0)
                            .strong()
                            .color(theme::palette().text_strong),
                        );
                    });
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "{}: {} ({})  •  {}: {}",
                            lang.t("Агент", "Agent"),
                            ap.agent_name,
                            ap.key_name,
                            lang.t("Сервер", "Server"),
                            ap.profile_name
                        ))
                        .size(12.5)
                        .color(theme::text_muted()),
                    );
                    ui.label(
                        egui::RichText::new(&ap.reason)
                            .size(12.0)
                            .color(theme::accent_amber()),
                    );
                    ui.add_space(10.0);
                    egui::Frame::new()
                        .fill(theme::bg_terminal())
                        .stroke(Stroke::new(1.0, theme::border_strong()))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(474.0);
                            ui.label(
                                egui::RichText::new(&ap.command)
                                    .monospace()
                                    .size(12.5)
                                    .color(theme::palette().text_strong),
                            );
                        });
                    if pending.len() > 1 {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                lang.t("Ещё в очереди:", "More in queue:"),
                                pending.len() - 1
                            ))
                            .size(11.0)
                            .color(theme::text_muted()),
                        );
                    }
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::primary_button(lang.t("Разрешить выполнение", "Approve"))).clicked() {
                            runtime_state.resolve_approval(ap.id, true);
                        }
                        if ui.add(theme::regular_button(lang.t("Отклонить", "Deny"))).clicked() {
                            runtime_state.resolve_approval(ap.id, false);
                        }
                    });
                });
        });
}

#[allow(dead_code)]
fn _paint_badge(p: &egui::Painter, center: Pos2, count: usize) {
    let rect = Rect::from_center_size(center, Vec2::new(16.0, 14.0));
    p.rect_filled(rect, CornerRadius::same(7), theme::accent_emerald());
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        count.to_string(),
        FontId::monospace(9.5),
        Color32::from_rgb(8, 22, 16),
    );
}
