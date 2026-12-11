//! egui screens: lobby (find/host a room), waiting room, in-game HUD
//! and the end-of-round summary.

use crate::board::{LEFT_W, RIGHT_W};
use crate::net::{Discovered, Net};
use crate::state::{Link, Session, SortBy, Work};
use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use std::sync::Arc;
use std::time::Duration;
use tileriver_core::rules::opening_preview_points;
use tileriver_core::{EndReason, OPEN_MIN, face};
use tileriver_proto::{ClientMsg, DEFAULT_GAME_PORT, GameView, TURN_SECONDS};
use tileriver_server::ServerConfig;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LobbyForm>()
            .add_systems(EguiPrimaryContextPass, (setup_fonts, ui_main).chain());
    }
}

#[derive(Resource)]
struct LobbyForm {
    name: String,
    room: String,
    addr: String,
    hosting: Option<std::net::SocketAddr>,
}

impl Default for LobbyForm {
    fn default() -> Self {
        let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
        let name: String = user.chars().take(12).collect();
        LobbyForm {
            room: if name.is_empty() { "磚河房間".into() } else { format!("{name} 的房間") },
            name: if name.is_empty() { "玩家".into() } else { name },
            addr: format!("192.168.1.10:{DEFAULT_GAME_PORT}"),
            hosting: None,
        }
    }
}

/// egui's bundled fonts have no CJK glyphs; borrow one from the OS.
fn setup_fonts(mut contexts: EguiContexts, mut done: Local<bool>) -> Result {
    if *done {
        return Ok(());
    }
    *done = true;
    const CANDIDATES: &[&str] = &[
        "C:\\Windows\\Fonts\\msjh.ttc",
        "C:\\Windows\\Fonts\\msjh.ttf",
        "C:\\Windows\\Fonts\\mingliu.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ];
    let ctx = contexts.ctx_mut()?;
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("cjk".into(), Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    } else {
        eprintln!("[ui] no CJK font found; Chinese text will not render");
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        s.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.15);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ui_main(
    mut contexts: EguiContexts,
    net: Res<Net>,
    mut session: ResMut<Session>,
    mut work: ResMut<Work>,
    mut form: ResMut<LobbyForm>,
    found: Res<Discovered>,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    // Keep the countdown ticking even without input.
    ctx.request_repaint_after(Duration::from_millis(250));

    match session.link {
        Link::Offline | Link::Connecting if session.me.is_none() => lobby(&ctx, &net, &mut session, &mut form, &found),
        _ if session.view.is_none() => waiting_room(&ctx, &net, &mut session, &mut work, &mut form),
        _ => {
            game_hud(&ctx, &net, &mut session, &mut work, &mut form);
            round_window(&ctx, &net, &mut session);
        }
    }
    notice(&ctx, &mut session);
    Ok(())
}

fn centered_window(title: &str) -> egui::Window<'_> {
    egui::Window::new(title)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .collapsible(false)
        .resizable(false)
        .min_width(420.0)
}

fn connect(net: &Net, session: &mut Session, addr: String, name: &str) {
    session.link = Link::Connecting;
    session.lobby_status = None;
    net.connect(addr, name.to_string());
}

fn lobby(ctx: &egui::Context, net: &Net, session: &mut Session, form: &mut LobbyForm, found: &Discovered) {
    centered_window("磚河 TileRiver").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.label("你的名字");
            ui.add(egui::TextEdit::singleline(&mut form.name).char_limit(16).desired_width(200.0));
        });
        ui.separator();

        ui.heading("區網上的房間");
        let rooms = found.fresh();
        if rooms.is_empty() {
            ui.weak("正在搜尋（同一個 Wi-Fi／網段的房間會自動出現）");
        }
        let busy = session.link == Link::Connecting;
        for (addr, b) in rooms {
            ui.horizontal(|ui| {
                let status = if b.in_game { "遊戲中" } else { "等待中" };
                ui.label(format!("{}　{} 人　{status}", b.room, b.players));
                ui.weak(addr.to_string());
                if ui.add_enabled(!busy && !b.in_game, egui::Button::new("加入")).clicked() {
                    connect(net, session, addr.to_string(), &form.name);
                }
            });
        }
        ui.separator();

        ui.heading("手動輸入位址");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut form.addr).desired_width(220.0));
            if ui.add_enabled(!busy, egui::Button::new("連線")).clicked() {
                let mut addr = form.addr.trim().to_string();
                if !addr.contains(':') {
                    addr = format!("{addr}:{DEFAULT_GAME_PORT}");
                }
                connect(net, session, addr, &form.name);
            }
        });
        ui.separator();

        ui.heading("自己開房間");
        ui.horizontal(|ui| {
            ui.label("房間名稱");
            ui.add(egui::TextEdit::singleline(&mut form.room).char_limit(24).desired_width(200.0));
            if ui.add_enabled(!busy, egui::Button::new("開房間")).clicked() {
                let addr = match form.hosting {
                    Some(a) => Ok(a),
                    None => tileriver_server::spawn_background(ServerConfig {
                        room: form.room.clone(),
                        port: DEFAULT_GAME_PORT,
                        discovery: true,
                    }),
                };
                match addr {
                    Ok(a) => {
                        form.hosting = Some(a);
                        connect(net, session, format!("127.0.0.1:{}", a.port()), &form.name);
                    }
                    Err(e) => session.lobby_status = Some(format!("無法開房（埠 {DEFAULT_GAME_PORT} 可能被占用）：{e}")),
                }
            }
        });
        if form.hosting.is_some() {
            ui.weak("你的電腦正在當房主；第一次開房時 Windows 防火牆會詢問，請選「允許」。");
        }

        if busy {
            ui.separator();
            ui.label("連線中...");
        }
        if let Some(s) = &session.lobby_status {
            ui.separator();
            ui.colored_label(egui::Color32::from_rgb(230, 120, 90), s);
        }
    });
}

fn players_list(ui: &mut egui::Ui, session: &Session) {
    let view = session.view.as_ref();
    for p in &session.players {
        let seat = view.and_then(|v| v.seats.iter().position(|s| s.player == p.id));
        ui.horizontal(|ui| {
            let mut name = egui::RichText::new(&p.name);
            if Some(p.id) == session.me {
                name = name.strong();
            }
            if !p.connected {
                name = name.weak().italics();
            }
            ui.label(name);
            if p.id == session.host {
                ui.weak("房主");
            }
            if let (Some(v), Some(s)) = (view, seat) {
                let sv = &v.seats[s];
                ui.weak(format!("{} 張", sv.hand_count));
                if !sv.opened {
                    ui.weak("未開局");
                }
            }
            if !p.connected {
                ui.weak("斷線");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format!("{} 分", p.score));
            });
        });
    }
}

fn leave(net: &Net, session: &mut Session, work: &mut Work, form: &LobbyForm) {
    net.disconnect();
    let status = if form.hosting.is_some() {
        "已離開房間（你的房間仍在背景開著，重新按「開房間」即可回去）"
    } else {
        "已離開房間"
    };
    *session = Session { lobby_status: Some(status.into()), ..Default::default() };
    *work = Work::default();
}

/// This machine's LAN addresses, for players who must type the IP by hand.
fn lan_ips() -> Vec<std::net::Ipv4Addr> {
    let mut v: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() && !a.ip.is_link_local() => Some(a.ip),
            _ => None,
        })
        .collect();
    // Typical home/office ranges first.
    v.sort_by_key(|ip| (!ip.is_private(), !ip.octets().starts_with(&[192, 168]), *ip));
    v
}

fn waiting_room(ctx: &egui::Context, net: &Net, session: &mut Session, work: &mut Work, form: &mut LobbyForm) {
    let title = format!("房間：{}", session.room);
    centered_window(&title).show(ctx, |ui| {
        if let Some(peer) = session.peer {
            if form.hosting.is_some() {
                ui.label("其他人會在大廳自動看到這個房間；找不到時請手動輸入：");
                for ip in lan_ips().into_iter().take(4) {
                    ui.monospace(format!("{ip}:{}", peer.port()));
                }
            } else {
                ui.weak(format!("已連線到 {peer}"));
            }
        }
        ui.separator();
        players_list(ui, session);
        ui.separator();
        ui.horizontal(|ui| {
            if session.is_host() {
                let enough = session.players.len() >= 2;
                if ui.add_enabled(enough, egui::Button::new("開始遊戲")).clicked() {
                    net.send(ClientMsg::StartGame);
                }
                if !enough {
                    ui.weak("至少要 2 位玩家");
                }
            } else {
                ui.label("等待房主開始...");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("離開").clicked() {
                    leave(net, session, work, form);
                }
            });
        });
    });
}

const SEAT_COLORS: [egui::Color32; 6] = [
    egui::Color32::from_rgb(214, 92, 70),
    egui::Color32::from_rgb(64, 132, 214),
    egui::Color32::from_rgb(70, 168, 104),
    egui::Color32::from_rgb(208, 156, 40),
    egui::Color32::from_rgb(150, 92, 200),
    egui::Color32::from_rgb(60, 170, 170),
];

fn root_ui(ctx: &egui::Context) -> egui::Ui {
    egui::Ui::new(
        ctx.clone(),
        "root".into(),
        egui::UiBuilder::new().layer_id(egui::LayerId::background()).max_rect(ctx.viewport_rect()),
    )
}

fn game_hud(ctx: &egui::Context, net: &Net, session: &mut Session, work: &mut Work, form: &mut LobbyForm) {
    let Some(view) = session.view.clone() else { return };
    let mut root = root_ui(ctx);
    let frame = egui::Frame::NONE.fill(egui::Color32::from_black_alpha(60)).inner_margin(8.0);
    egui::Panel::left("players").exact_size(LEFT_W).resizable(false).frame(frame).show(&mut root, |ui| {
        ui.add_space(6.0);
        for seat in 0..view.seats.len() {
            player_card(ui, session, &view, seat);
        }
    });
    egui::Panel::right("controls")
        .exact_size(RIGHT_W)
        .resizable(false)
        .frame(frame)
        .show(&mut root, |ui| controls(ui, net, session, work, &view));
    turn_banner(ctx, session, &view);
    menu_window(ctx, net, session, work, form);
}

fn player_card(ui: &mut egui::Ui, session: &Session, view: &GameView, seat: usize) {
    let sv = &view.seats[seat];
    let info = session.players.iter().find(|p| p.id == sv.player);
    let name = info.map(|p| p.name.as_str()).unwrap_or("?");
    let connected = info.is_some_and(|p| p.connected);
    let score = info.map_or(0, |p| p.score);
    let current = session.in_game && view.current == seat;

    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 112.0), egui::Sense::hover());
    let p = ui.painter();
    let center = egui::pos2(rect.center().x, rect.top() + 40.0);
    let radius = 31.0;
    let base = SEAT_COLORS[seat % SEAT_COLORS.len()];
    let fill = if connected { base } else { base.gamma_multiply(0.35) };

    if current {
        // Countdown ring, draining clockwise from 12 o'clock.
        let ms = session.turn_ms_left() as f32;
        let frac = (ms / (TURN_SECONDS as f32 * 1000.0)).clamp(0.0, 1.0);
        p.circle_stroke(center, radius + 6.0, egui::Stroke::new(5.0, egui::Color32::from_white_alpha(35)));
        let ring = if frac > 0.5 {
            egui::Color32::from_rgb(110, 220, 120)
        } else if frac > 0.2 {
            egui::Color32::from_rgb(240, 200, 70)
        } else {
            egui::Color32::from_rgb(240, 90, 70)
        };
        let steps = (64.0 * frac).ceil() as usize;
        let pts: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / steps.max(1) as f32;
                center + egui::vec2(a.cos(), a.sin()) * (radius + 6.0)
            })
            .collect();
        p.add(egui::Shape::line(pts, egui::Stroke::new(5.0, ring)));
    }
    p.circle_filled(center, radius, fill);
    if seat == view.my_seat {
        p.circle_stroke(center, radius, egui::Stroke::new(2.0, egui::Color32::WHITE));
    }
    let label = if current {
        session.turn_ms_left().div_ceil(1000).to_string()
    } else {
        name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    };
    p.text(center, egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(26.0), egui::Color32::WHITE);
    if !sv.opened && session.in_game {
        // Small hollow marker: not opened yet.
        p.circle_stroke(
            center + egui::vec2(radius * 0.75, -radius * 0.75),
            6.0,
            egui::Stroke::new(2.0, egui::Color32::WHITE),
        );
    }
    let name_color = if connected { egui::Color32::WHITE } else { egui::Color32::GRAY };
    p.text(
        egui::pos2(center.x, rect.top() + 84.0),
        egui::Align2::CENTER_CENTER,
        if connected { name.to_string() } else { format!("{name}（斷線）") },
        egui::FontId::proportional(15.0),
        name_color,
    );
    p.text(
        egui::pos2(center.x, rect.top() + 102.0),
        egui::Align2::CENTER_CENTER,
        format!("{} 張  {} 分", sv.hand_count, score),
        egui::FontId::proportional(13.0),
        egui::Color32::from_gray(200),
    );
}

fn controls(ui: &mut egui::Ui, net: &Net, session: &mut Session, work: &mut Work, view: &GameView) {
    let w = ui.available_width();
    let my_turn = session.my_turn();
    let placed = !work.placed(view).is_empty();
    let changed = work.committed().0 != view.table;
    let big = |s: &str, size: f32| egui::RichText::new(s).size(size).strong();

    ui.vertical_centered(|ui| {
        ui.add_space(6.0);
        if ui.add_sized([w, 34.0], egui::Button::new(big("選單", 17.0))).clicked() {
            session.show_menu = !session.show_menu;
        }
        ui.add_space(16.0);
        if ui
            .add_sized([w, 58.0], egui::Button::new(big("1 2 3", 24.0)))
            .on_hover_text("依顏色排序，方便組順子")
            .clicked()
        {
            work.sort_rack(SortBy::Run);
        }
        ui.add_space(6.0);
        if ui
            .add_sized([w, 58.0], egui::Button::new(big("5 5 5", 24.0)))
            .on_hover_text("依數字排序，方便組同數組")
            .clicked()
        {
            work.sort_rack(SortBy::Set);
        }
    });

    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(format!("牌堆 {} 張", view.pool_count)).size(15.0));
        let (text, fill) = if placed {
            ("出牌", egui::Color32::from_rgb(46, 140, 80))
        } else {
            ("抽牌", egui::Color32::from_rgb(60, 80, 110))
        };
        let action = egui::Button::new(big(text, 30.0)).fill(fill).corner_radius(16.0);
        let hover = if placed { "送出桌面，結束回合" } else { "不出牌，抽 1 張" };
        let resp = ui.add_enabled_ui(my_turn, |ui| ui.add_sized([w, 150.0], action)).inner;
        if resp.on_hover_text(hover).clicked() {
            if placed {
                let (table, pos) = work.committed();
                net.send(ClientMsg::Play { table, pos });
            } else {
                work.reset(view);
                net.send(ClientMsg::Draw);
            }
        }
        ui.add_space(6.0);
        if my_turn && changed && ui.add_sized([w, 40.0], egui::Button::new(big("復原", 17.0))).clicked() {
            work.reset(view);
        }
        if my_turn && !view.seats[view.my_seat].opened {
            let pts = opening_preview_points(&work.committed().0, &view.hand);
            let color = if pts >= OPEN_MIN { egui::Color32::LIGHT_GREEN } else { egui::Color32::LIGHT_GRAY };
            ui.colored_label(color, format!("開局 {pts}/{OPEN_MIN} 分"));
        }
    });
}

fn turn_banner(ctx: &egui::Context, session: &Session, view: &GameView) {
    if !session.in_game {
        return;
    }
    let (text, color) = if session.my_turn() {
        ("輪到你了！".to_string(), egui::Color32::from_rgb(250, 215, 90))
    } else {
        let who = session.name_of(view.seats[view.current].player);
        (format!("{who} 出牌中"), egui::Color32::from_gray(220))
    };
    let offset = egui::vec2((LEFT_W - RIGHT_W) / 2.0, 6.0);
    egui::Area::new("turn".into()).anchor(egui::Align2::CENTER_TOP, offset).interactable(false).show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(text).size(20.0).strong().color(color));
            if let Some(last) = session.log.last() {
                ui.label(egui::RichText::new(last).size(13.0).color(egui::Color32::from_gray(190)));
            }
        });
    });
}

fn menu_window(ctx: &egui::Context, net: &Net, session: &mut Session, work: &mut Work, form: &mut LobbyForm) {
    if !session.show_menu {
        return;
    }
    let mut open = true;
    let mut leaving = false;
    let mut want_round = false;
    egui::Window::new(format!("房間：{}", session.room))
        .open(&mut open)
        .collapsible(false)
        .default_width(380.0)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-RIGHT_W - 8.0, 8.0))
        .show(ctx, |ui| {
            ui.collapsing("規則速查", |ui| {
                ui.label("順子：同色連續至少 3 張（13 不接 1）");
                ui.label("同數組：同數字不同色 3 到 4 張");
                ui.label("星牌：可代替任何數字牌");
                ui.label(format!("開局：只用自己的牌，至少 {OPEN_MIN} 分"));
                ui.label("開局後可自由重組桌面，但桌上的牌不能拿回手牌");
                ui.label("從桌上拿回的星牌，這回合要用來組成新的牌組");
                ui.label("每局開始時每人抽一張牌，數字最大的人先出");
                ui.label("不出牌就抽 1 張；時間到時若桌面沒完成，恢復桌面並罰抽 3 張");
                ui.label("同一列相連的牌算一組，組與組之間要空一格");
            });
            ui.separator();
            egui::ScrollArea::vertical().stick_to_bottom(true).max_height(260.0).show(ui, |ui| {
                for line in &session.log {
                    ui.label(egui::RichText::new(line).size(13.0));
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                if !session.in_game && session.round.is_some() && ui.button("查看結算").clicked() {
                    want_round = true;
                }
                if ui.button("離開房間").clicked() {
                    leaving = true;
                }
            });
        });
    session.show_menu = open;
    if want_round {
        session.show_round = true;
    }
    if leaving {
        leave(net, session, work, form);
    }
}

fn round_window(ctx: &egui::Context, net: &Net, session: &mut Session) {
    if !session.show_round {
        return;
    }
    let Some(r) = session.round.clone() else { return };
    let mut open = true;
    centered_window("本局結束").open(&mut open).show(ctx, |ui| {
        let reason = match r.reason {
            EndReason::HandEmptied => "出完手牌",
            EndReason::PoolExhausted => "牌堆抽完，手牌點數最低",
        };
        let names: Vec<&str> = r.winners.iter().map(|&w| session.name_of(w)).collect();
        let title = if names.len() > 1 { "同分並列獲勝" } else { "獲勝" };
        ui.heading(format!("{} {title}（{reason}）", names.join("、")));
        ui.separator();
        egui::Grid::new("round").striped(true).num_columns(4).show(ui, |ui| {
            ui.strong("玩家");
            ui.strong("本局");
            ui.strong("總分");
            ui.strong("剩餘手牌");
            ui.end_row();
            for (pid, delta, hand) in &r.lines {
                ui.label(session.name_of(*pid));
                ui.label(format!("{delta:+}"));
                let total = session.players.iter().find(|p| p.id == *pid).map(|p| p.score).unwrap_or(0);
                ui.label(total.to_string());
                let tiles: Vec<String> = hand.iter().map(|&t| face(t).label_zh()).collect();
                ui.label(if tiles.is_empty() { "無".into() } else { tiles.join(" ") });
                ui.end_row();
            }
        });
        ui.separator();
        if session.is_host() {
            if ui.button("再來一局").clicked() {
                net.send(ClientMsg::StartGame);
            }
        } else {
            ui.label("等待房主開始下一局...");
        }
    });
    if !open {
        session.show_round = false;
    }
}

fn notice(ctx: &egui::Context, session: &mut Session) {
    let Some((text, at)) = &session.notice else { return };
    if at.elapsed() > Duration::from_secs(4) {
        session.notice = None;
        return;
    }
    egui::Area::new("notice".into()).anchor(egui::Align2::CENTER_TOP, egui::vec2((LEFT_W - RIGHT_W) / 2.0, 64.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(egui::Color32::from_rgb(120, 30, 30)).show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(18.0).color(egui::Color32::WHITE));
        });
    });
}
