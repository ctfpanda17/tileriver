//! The room actor: owns all game state; connections talk to it through events.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tileriver_core::game::{MAX_PLAYERS, MIN_PLAYERS};
use tileriver_core::{Game, GameError, Table, TurnEvent};
use tileriver_proto::{
    ClientMsg, GameView, GridPos, PROTOCOL_VERSION, auto_layout, layout_fits, PlayerId, PlayerInfo, RoundSummary, SeatView, ServerMsg, TURN_SECONDS,
};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

pub type ConnId = u64;

/// Grace period before a disconnected player's turn is auto-passed.
const AWAY_TURN: Duration = Duration::from_secs(3);
const MAX_NAME_CHARS: usize = 16;

pub enum Event {
    Join { conn: ConnId, tx: mpsc::UnboundedSender<ServerMsg> },
    Msg { conn: ConnId, msg: ClientMsg },
    Leave { conn: ConnId },
}

#[derive(Clone, Debug, Default)]
pub struct RoomStatus {
    pub players: usize,
    pub in_game: bool,
}

struct Player {
    id: PlayerId,
    name: String,
    conn: Option<ConnId>,
    score: i32,
}

struct Round {
    game: Game,
    /// Player id sitting in each seat.
    seats: Vec<PlayerId>,
    /// Grid position of each meld on the table.
    pos: Vec<GridPos>,
    /// The current player has moved tiles this turn (seen via preview).
    touched: bool,
    deadline: Instant,
}

struct Room {
    name: String,
    conns: HashMap<ConnId, (mpsc::UnboundedSender<ServerMsg>, Option<PlayerId>)>,
    players: Vec<Player>,
    host: Option<PlayerId>,
    round: Option<Round>,
    rounds_played: usize,
    next_player: PlayerId,
    status: watch::Sender<RoomStatus>,
}

pub async fn run(name: String, mut events: mpsc::UnboundedReceiver<Event>, status: watch::Sender<RoomStatus>) {
    let mut room = Room {
        name,
        conns: HashMap::new(),
        players: Vec::new(),
        host: None,
        round: None,
        rounds_played: 0,
        next_player: 1,
        status,
    };
    loop {
        let deadline = room.active_deadline();
        tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => room.handle(ev),
                None => break,
            },
            _ = sleep_until_opt(deadline) => room.on_timeout(),
        }
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

impl Room {
    fn in_game(&self) -> bool {
        self.round.as_ref().is_some_and(|r| r.game.result.is_none())
    }

    fn active_deadline(&self) -> Option<Instant> {
        self.round.as_ref().filter(|r| r.game.result.is_none()).map(|r| r.deadline)
    }

    fn player(&self, id: PlayerId) -> Option<&Player> {
        self.players.iter().find(|p| p.id == id)
    }

    fn name_of(&self, id: PlayerId) -> String {
        self.player(id).map(|p| p.name.clone()).unwrap_or_else(|| "?".into())
    }

    fn send_conn(&self, conn: ConnId, msg: ServerMsg) {
        if let Some((tx, _)) = self.conns.get(&conn) {
            let _ = tx.send(msg);
        }
    }

    fn send_player(&self, id: PlayerId, msg: ServerMsg) {
        if let Some(conn) = self.player(id).and_then(|p| p.conn) {
            self.send_conn(conn, msg);
        }
    }

    fn broadcast(&self, msg: &ServerMsg) {
        for p in &self.players {
            if let Some(c) = p.conn {
                self.send_conn(c, msg.clone());
            }
        }
    }

    fn info(&self, text: impl Into<String>) {
        self.broadcast(&ServerMsg::Info { text: text.into() });
    }

    fn publish_lobby(&self) {
        let msg = ServerMsg::Lobby {
            players: self
                .players
                .iter()
                .map(|p| PlayerInfo { id: p.id, name: p.name.clone(), connected: p.conn.is_some(), score: p.score })
                .collect(),
            host: self.host.unwrap_or(0),
            in_game: self.in_game(),
        };
        self.broadcast(&msg);
        let _ = self.status.send(RoomStatus { players: self.players.len(), in_game: self.in_game() });
    }

    fn view_for(&self, seat: usize) -> Option<GameView> {
        let r = self.round.as_ref()?;
        let g = &r.game;
        Some(GameView {
            table: g.table.clone(),
            table_pos: r.pos.clone(),
            hand: g.seats[seat].hand.clone(),
            seats: g
                .seats
                .iter()
                .zip(&r.seats)
                .map(|(s, &player)| SeatView { player, hand_count: s.hand.len(), opened: s.opened })
                .collect(),
            my_seat: seat,
            current: g.current,
            turn_no: g.turn_no,
            turn_ms_left: r.deadline.saturating_duration_since(Instant::now()).as_millis() as u64,
            pool_count: g.pool.len(),
        })
    }

    fn publish_state(&self) {
        let Some(r) = &self.round else { return };
        for (seat, &pid) in r.seats.iter().enumerate() {
            if let Some(v) = self.view_for(seat) {
                self.send_player(pid, ServerMsg::State(v));
            }
        }
    }

    fn seat_of_conn(&self, conn: ConnId) -> Option<(PlayerId, usize)> {
        let pid = self.conns.get(&conn)?.1?;
        let seat = self.round.as_ref()?.seats.iter().position(|&p| p == pid)?;
        Some((pid, seat))
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Join { conn, tx } => {
                self.conns.insert(conn, (tx, None));
            }
            Event::Leave { conn } => self.on_leave(conn),
            Event::Msg { conn, msg } => match msg {
                ClientMsg::Hello { name, version } => self.on_hello(conn, name, version),
                ClientMsg::StartGame => self.on_start(conn),
                ClientMsg::Preview { table, pos } => self.on_preview(conn, table, pos),
                ClientMsg::Play { table, pos } => self.on_play(conn, table, pos),
                ClientMsg::Draw => self.on_draw(conn),
            },
        }
    }

    fn kick(&mut self, conn: ConnId, reason: &str) {
        self.send_conn(conn, ServerMsg::Kicked { reason: reason.into() });
    }

    fn on_hello(&mut self, conn: ConnId, name: String, version: u32) {
        if version != PROTOCOL_VERSION {
            return self.kick(conn, "版本不相容，請更新遊戲");
        }
        if self.conns.get(&conn).is_none_or(|c| c.1.is_some()) {
            return;
        }
        let mut name: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect();
        if name.is_empty() {
            name = format!("玩家{}", self.next_player);
        }

        let pid = if self.in_game() {
            // Only a disconnected seated player may come back mid-round.
            let seated = &self.round.as_ref().unwrap().seats;
            match self.players.iter_mut().find(|p| p.conn.is_none() && p.name == name && seated.contains(&p.id)) {
                Some(p) => {
                    p.conn = Some(conn);
                    p.id
                }
                None => return self.kick(conn, "遊戲進行中，請等這局結束"),
            }
        } else {
            if self.players.len() >= MAX_PLAYERS {
                return self.kick(conn, "房間已滿");
            }
            let base = name.clone();
            let mut n = 2;
            while self.players.iter().any(|p| p.name == name) {
                name = format!("{base}{n}");
                n += 1;
            }
            let id = self.next_player;
            self.next_player += 1;
            self.players.push(Player { id, name: name.clone(), conn: Some(conn), score: 0 });
            if self.host.is_none() {
                self.host = Some(id);
            }
            id
        };
        self.conns.get_mut(&conn).unwrap().1 = Some(pid);
        self.send_conn(conn, ServerMsg::Welcome { you: pid, room: self.name.clone() });
        self.publish_lobby();
        self.info(format!("{} 加入了房間", self.name_of(pid)));
        if self.in_game() {
            self.publish_state();
        }
    }

    fn on_leave(&mut self, conn: ConnId) {
        let Some((_, Some(pid))) = self.conns.remove(&conn) else { return };
        let name = self.name_of(pid);
        if self.in_game() {
            if let Some(p) = self.players.iter_mut().find(|p| p.id == pid) {
                p.conn = None;
            }
            if self.players.iter().all(|p| p.conn.is_none()) {
                // Everyone left: abandon the round.
                self.round = None;
                self.players.clear();
                self.host = None;
            } else if let Some(r) = &mut self.round
                && r.seats[r.game.current] == pid
            {
                r.deadline = r.deadline.min(Instant::now() + AWAY_TURN);
            }
            self.info(format!("{name} 斷線了（同名重新連線可回到座位）"));
        } else {
            self.players.retain(|p| p.id != pid);
            self.info(format!("{name} 離開了房間"));
        }
        if self.host == Some(pid) || self.host.is_some_and(|h| self.player(h).is_none_or(|p| p.conn.is_none())) {
            self.host = self.players.iter().find(|p| p.conn.is_some()).map(|p| p.id);
        }
        self.publish_lobby();
        self.publish_state();
    }

    fn on_start(&mut self, conn: ConnId) {
        let Some(pid) = self.conns.get(&conn).and_then(|c| c.1) else { return };
        if self.host != Some(pid) {
            return self.send_conn(conn, ServerMsg::Rejected { reason: "只有房主可以開始遊戲".into() });
        }
        if self.in_game() {
            return;
        }
        // Players who dropped during the previous round leave the room now.
        self.players.retain(|p| p.conn.is_some());
        let n = self.players.len();
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&n) {
            return self.send_conn(
                conn,
                ServerMsg::Rejected { reason: format!("需要 {MIN_PLAYERS} 到 {MAX_PLAYERS} 位玩家") },
            );
        }
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let game = Game::new(n, seed);
        self.rounds_played += 1;
        let seats: Vec<PlayerId> = self.players.iter().map(|p| p.id).collect();
        let draw_lines: Vec<String> = game
            .start_draws
            .iter()
            .map(|round| {
                let parts: Vec<String> = round
                    .iter()
                    .map(|&(s, t)| format!("{} {}", self.name_of(seats[s]), tileriver_core::face(t).label_zh()))
                    .collect();
                parts.join("、")
            })
            .collect();
        let first = self.name_of(seats[game.current]);
        self.round = Some(Round { game, seats, pos: Vec::new(), touched: false, deadline: Instant::now() });
        self.reset_deadline();
        self.publish_lobby();
        self.info(format!("第 {} 局開始！", self.rounds_played));
        for (i, line) in draw_lines.iter().enumerate() {
            let label = if i == 0 { "抽牌決定先手" } else { "同點重抽" };
            self.info(format!("{label}：{line}"));
        }
        self.info(format!("{first} 數字最大，先出牌"));
        self.publish_state();
    }

    fn reset_deadline(&mut self) {
        let Some(r) = &mut self.round else { return };
        let current = r.seats[r.game.current];
        let away = self.players.iter().any(|p| p.id == current && p.conn.is_none());
        r.deadline = Instant::now() + if away { AWAY_TURN } else { Duration::from_secs(TURN_SECONDS) };
    }

    fn on_preview(&mut self, conn: ConnId, table: Table, pos: Vec<GridPos>) {
        let Some((pid, seat)) = self.seat_of_conn(conn) else { return };
        let Some(r) = &self.round else { return };
        if r.game.result.is_some() || r.game.current != seat || table.iter().map(Vec::len).sum::<usize>() > 200 {
            return;
        }
        let pos = if layout_fits(&table, &pos) { pos } else { auto_layout(&table) };
        let touched = tileriver_core::rules::normalize(&table) != r.game.table;
        let msg = ServerMsg::Preview { turn_no: r.game.turn_no, table, pos };
        for &other in &r.seats {
            if other != pid {
                self.send_player(other, msg.clone());
            }
        }
        if let Some(r) = &mut self.round {
            r.touched = touched;
        }
    }

    fn on_play(&mut self, conn: ConnId, table: Table, pos: Vec<GridPos>) {
        let Some((pid, seat)) = self.seat_of_conn(conn) else { return };
        let r = self.round.as_mut().unwrap();
        let res = r.game.play(seat, &table);
        if res.is_ok() {
            r.pos = if layout_fits(&r.game.table, &pos) { pos } else { auto_layout(&r.game.table) };
        }
        self.after_turn(pid, res, false);
    }

    fn on_draw(&mut self, conn: ConnId) {
        let Some((pid, seat)) = self.seat_of_conn(conn) else { return };
        let res = self.round.as_mut().unwrap().game.pass(seat);
        self.after_turn(pid, res, false);
    }

    fn on_timeout(&mut self) {
        let Some(r) = &mut self.round else { return };
        let seat = r.game.current;
        let pid = r.seats[seat];
        // Official rule: an unfinished table at the time limit is undone and costs 3 tiles.
        let res = if r.touched { r.game.penalize(seat) } else { r.game.pass(seat) };
        self.after_turn(pid, res, true);
    }

    fn after_turn(&mut self, pid: PlayerId, res: Result<TurnEvent, GameError>, timed_out: bool) {
        let name = self.name_of(pid);
        match res {
            Err(e) => {
                self.send_player(pid, ServerMsg::Rejected { reason: e.describe_zh() });
                return;
            }
            Ok(TurnEvent::Played { tiles, opened_now }) => {
                let extra = if opened_now { "（開局！）" } else { "" };
                self.info(format!("{name} 出了 {tiles} 張牌{extra}"));
            }
            Ok(TurnEvent::Drew { count }) => {
                let why = if timed_out { "時間到，" } else { "" };
                self.info(format!("{name} {why}抽了 {count} 張牌"));
            }
            Ok(TurnEvent::Penalized { count }) => {
                self.info(format!("{name} 時間到但桌面沒完成，桌面已恢復，罰抽 {count} 張牌"));
            }
        }
        if let Some(r) = &mut self.round {
            r.touched = false;
        }
        if let Some(result) = self.round.as_ref().and_then(|r| r.game.result.clone()) {
            self.finish_round(result);
        } else {
            self.reset_deadline();
        }
        self.publish_state();
    }

    fn finish_round(&mut self, result: tileriver_core::RoundResult) {
        let r = self.round.as_ref().unwrap();
        let seats = r.seats.clone();
        let lines: Vec<_> = seats
            .iter()
            .enumerate()
            .map(|(i, &pid)| (pid, result.deltas[i], r.game.seats[i].hand.clone()))
            .collect();
        for &(pid, delta, _) in &lines {
            if let Some(p) = self.players.iter_mut().find(|p| p.id == pid) {
                p.score += delta;
            }
        }
        let winners: Vec<PlayerId> = result.winners.iter().map(|&s| seats[s]).collect();
        let names: Vec<String> = winners.iter().map(|&w| self.name_of(w)).collect();
        let text = if names.len() > 1 {
            format!("{} 同分並列獲勝！", names.join("、"))
        } else {
            format!("{} 贏了這局！", names.join(""))
        };
        self.info(text);
        self.broadcast(&ServerMsg::RoundOver(RoundSummary {
            winners,
            reason: result.reason,
            lines,
        }));
        self.publish_lobby();
    }
}
