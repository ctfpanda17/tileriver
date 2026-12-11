//! The play area: tile entities, table grid, rack, meld highlighting and
//! drag & drop.
//!
//! Geometry is computed in screen space (origin top-left, y down) and converted
//! to world space for rendering, so hit-testing uses the same numbers.

use crate::net::Net;
use crate::state::{RACK_ROWS, Session, Slots, Work};
use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::window::PrimaryWindow;
use bevy_egui::input::EguiWantsInput;
use std::collections::HashMap;
use tileriver_core::tile::{TILE_COUNT, face};
use tileriver_core::{Color as TColor, Face, TileId, analyze};
use tileriver_proto::ClientMsg;

/// Tiles are authored at this size and scaled to fit their cell.
const TILE_W: f32 = 54.0;
const TILE_H: f32 = 72.0;
const ASPECT: f32 = TILE_H / TILE_W;
/// Widths reserved for the egui columns.
pub const LEFT_W: f32 = 132.0;
pub const RIGHT_W: f32 = 140.0;
const PAD: f32 = 12.0;
const RACK_PAD: f32 = 10.0;
const RACK_LIP: f32 = 16.0;

pub struct BoardPlugin;

impl Plugin for BoardPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Drag>()
            .init_resource::<Geo>()
            .add_systems(Startup, spawn_tiles)
            .add_systems(Update, (compute_geo, drag_tiles, place_tiles, draw_regions, send_preview).chain());
    }
}

#[derive(Component)]
struct TileSprite(TileId);

#[derive(Component)]
struct TileShadow(Entity);

#[derive(Component)]
struct RegionBg;

#[derive(Resource)]
struct Art {
    rounded: Handle<Image>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Table(usize, usize),
    Rack(usize, usize),
}

#[derive(Resource, Default)]
struct Drag {
    tile: Option<TileId>,
    grab: Vec2,
    /// Tile centre while dragging.
    pos: Vec2,
}

/// This frame's layout.
#[derive(Resource, Default)]
struct Geo {
    window: Vec2,
    active: bool,
    /// Table grid origin (top-left of cell 0,0) and cell size.
    grid_origin: Vec2,
    cell: Vec2,
    grid_size: (usize, usize),
    rack_rect: Rect,
    rack_origin: Vec2,
    rack_cell: Vec2,
    rack_size: (usize, usize),
    /// What is drawn this frame.
    shown: Option<Slots>,
}

impl Geo {
    fn table_center(&self, c: usize, r: usize) -> Vec2 {
        self.grid_origin + self.cell * Vec2::new(c as f32 + 0.5, r as f32 + 0.5)
    }
    fn rack_center(&self, c: usize, r: usize) -> Vec2 {
        self.rack_origin + self.rack_cell * Vec2::new(c as f32 + 0.5, r as f32 + 0.5)
    }
    fn spot_at(&self, p: Vec2) -> Option<Spot> {
        let cell_of = |origin: Vec2, cell: Vec2, (cols, rows): (usize, usize)| {
            let q = (p - origin) / cell;
            (q.x >= 0.0 && q.y >= 0.0 && (q.x as usize) < cols && (q.y as usize) < rows)
                .then_some((q.x as usize, q.y as usize))
        };
        if let Some((c, r)) = cell_of(self.rack_origin, self.rack_cell, self.rack_size) {
            return Some(Spot::Rack(c, r));
        }
        if self.rack_rect.contains(p) {
            return None;
        }
        cell_of(self.grid_origin, self.cell, self.grid_size).map(|(c, r)| Spot::Table(c, r))
    }
}

pub fn tile_color(c: TColor) -> Color {
    match c {
        TColor::Red => Color::srgb(0.82, 0.14, 0.16),
        TColor::Blue => Color::srgb(0.10, 0.36, 0.84),
        TColor::Black => Color::srgb(0.10, 0.10, 0.12),
        TColor::Orange => Color::srgb(0.93, 0.47, 0.05),
    }
}

const FACE: Color = Color::srgb(0.98, 0.96, 0.91);
const SHADOW: Color = Color::srgba(0.0, 0.0, 0.0, 0.40);
const GLOW: Color = Color::srgba(1.0, 0.82, 0.20, 0.95);

/// White rounded rectangle with a soft vertical shade; tinted per use.
fn rounded_image(w: u32, h: u32, radius: f32) -> Image {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let cx = px.clamp(radius, w as f32 - radius);
            let cy = py.clamp(radius, h as f32 - radius);
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
            let alpha = (radius - d + 0.5).clamp(0.0, 1.0);
            // Slightly darker towards the bottom edge for a bit of depth.
            let shade = 1.0 - 0.10 * (py / h as f32).powi(3);
            let v = (shade * 255.0) as u8;
            data.extend_from_slice(&[v, v, v, (alpha * 255.0) as u8]);
        }
    }
    Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    )
}

fn spawn_tiles(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    commands.spawn(Camera2d);
    let rounded = images.add(rounded_image(108, 144, 14.0));
    commands.insert_resource(Art { rounded: rounded.clone() });

    let up = meshes.add(Triangle2d::new(Vec2::new(0.0, 15.0), Vec2::new(-13.0, -7.5), Vec2::new(13.0, -7.5)));
    let down = meshes.add(Triangle2d::new(Vec2::new(0.0, -15.0), Vec2::new(13.0, 7.5), Vec2::new(-13.0, 7.5)));
    let gold = materials.add(ColorMaterial::from_color(Color::srgb(0.95, 0.66, 0.05)));
    let size = Vec2::new(TILE_W, TILE_H);
    let sprite = |color: Color, size: Vec2| Sprite { image: rounded.clone(), color, custom_size: Some(size), ..default() };

    for id in 0..TILE_COUNT {
        let shadow = commands
            .spawn((sprite(SHADOW, size), Transform::default(), Visibility::Hidden))
            .id();
        let mut e = commands.spawn((
            TileSprite(id),
            TileShadow(shadow),
            sprite(FACE, size),
            Transform::default(),
            Visibility::Hidden,
        ));
        e.with_children(|p| match face(id) {
            Face::Num { color, value } => {
                p.spawn((
                    Text2d::new(value.to_string()),
                    TextFont::from_font_size(FontSize::Px(34.0)).with_font_weight(FontWeight::BOLD),
                    TextColor(tile_color(color)),
                    Transform::from_xyz(0.0, 8.0, 0.02),
                ));
                p.spawn((sprite(tile_color(color), Vec2::new(18.0, 7.0)), Transform::from_xyz(0.0, -21.0, 0.02)));
            }
            Face::Star => {
                p.spawn((Mesh2d(up.clone()), MeshMaterial2d(gold.clone()), Transform::from_xyz(0.0, 0.0, 0.02)));
                p.spawn((Mesh2d(down.clone()), MeshMaterial2d(gold.clone()), Transform::from_xyz(0.0, 0.0, 0.02)));
            }
        });
    }
}

fn compute_geo(window: Single<&Window, With<PrimaryWindow>>, session: Res<Session>, work: Res<Work>, mut geo: ResMut<Geo>) {
    let w = Vec2::new(window.width(), window.height());
    let mut g = Geo { window: w, ..default() };
    if session.view.is_some() && session.me.is_some() {
        let x0 = LEFT_W + PAD;
        let x1 = (w.x - RIGHT_W - PAD).max(x0 + 200.0);
        let avail = x1 - x0;

        // Rack: big tiles, shrunk only if the hand gets very long.
        let cols = work.rack.cols;
        let rw = ((avail - 2.0 * RACK_PAD) / cols as f32).min(TILE_W + 4.0);
        g.rack_cell = Vec2::new(rw, rw * ASPECT);
        g.rack_size = (cols, RACK_ROWS);
        let rack_w = rw * cols as f32 + 2.0 * RACK_PAD;
        let rack_h = g.rack_cell.y * RACK_ROWS as f32 + 2.0 * RACK_PAD + RACK_LIP;
        let rack_min = Vec2::new((x0 + x1) / 2.0 - rack_w / 2.0, w.y - 8.0 - rack_h);
        g.rack_rect = Rect::from_corners(rack_min, rack_min + Vec2::new(rack_w, rack_h));
        g.rack_origin = rack_min + Vec2::splat(RACK_PAD);

        // Table grid fills the rest.
        let (gc, gr) = (work.table.cols, work.table.rows);
        let top = PAD;
        let bottom = rack_min.y - PAD;
        let cw = (avail / gc as f32).min((bottom - top) / gr as f32 / ASPECT).max(8.0);
        g.cell = Vec2::new(cw, cw * ASPECT);
        g.grid_size = (gc, gr);
        g.grid_origin = Vec2::new((x0 + x1) / 2.0 - cw * gc as f32 / 2.0, top);
        g.shown = Some(session.shown_table(&work));
        g.active = true;
    }
    *geo = g;
}

fn to_world(p: Vec2, window: Vec2) -> Vec2 {
    Vec2::new(p.x - window.x / 2.0, window.y / 2.0 - p.y)
}

fn tile_spots(geo: &Geo, work: &Work) -> Vec<(TileId, Vec2, Vec2, Spot)> {
    let mut out = Vec::new();
    if let Some(shown) = &geo.shown {
        for (c, r, t) in shown.tiles() {
            out.push((t, geo.table_center(c, r), geo.cell, Spot::Table(c, r)));
        }
    }
    for (c, r, t) in work.rack.tiles() {
        if !out.iter().any(|o| o.0 == t) {
            out.push((t, geo.rack_center(c, r), geo.rack_cell, Spot::Rack(c, r)));
        }
    }
    out
}

fn drag_tiles(
    window: Single<&Window, With<PrimaryWindow>>,
    mouse: Res<ButtonInput<MouseButton>>,
    egui_input: Res<EguiWantsInput>,
    session: Res<Session>,
    mut work: ResMut<Work>,
    mut drag: ResMut<Drag>,
    geo: Res<Geo>,
) {
    let (Some(view), true) = (&session.view, geo.active) else {
        drag.tile = None;
        return;
    };
    let Some(cursor) = window.cursor_position() else { return };
    let my_turn = session.my_turn();

    if mouse.just_pressed(MouseButton::Left) && drag.tile.is_none() && !egui_input.wants_pointer_input() {
        let hit = tile_spots(&geo, &work)
            .into_iter()
            .find(|(_, c, size, _)| (cursor - *c).abs().cmplt(*size / 2.0).all());
        if let Some((t, center, _, spot)) = hit {
            let movable = matches!(spot, Spot::Rack(..)) || my_turn && work.table.contains(t);
            if movable {
                drag.tile = Some(t);
                drag.grab = cursor - center;
                drag.pos = center;
            }
        }
    }
    if let Some(t) = drag.tile {
        drag.pos = cursor - drag.grab;
        if !mouse.pressed(MouseButton::Left) {
            drag.tile = None;
            drop_tile(t, geo.spot_at(drag.pos), my_turn, view.hand.contains(&t), &mut work);
        }
    }
}

fn drop_tile(t: TileId, target: Option<Spot>, my_turn: bool, mine: bool, work: &mut Work) {
    let origin = match (work.table.find(t), work.rack.find(t)) {
        (Some((c, r)), _) => Spot::Table(c, r),
        (_, Some((c, r))) => Spot::Rack(c, r),
        _ => return,
    };
    let allowed = match target {
        Some(Spot::Rack(..)) => mine,
        Some(Spot::Table(..)) => my_turn,
        None => false,
    };
    if !allowed || target == Some(origin) {
        return;
    }
    let before = work.table.clone();
    match origin {
        Spot::Table(..) => work.table.remove(t),
        Spot::Rack(..) => work.rack.remove(t),
    };
    let ok = match target {
        Some(Spot::Table(c, r)) => work.table.insert_at(c, r, t),
        Some(Spot::Rack(c, r)) => work.rack.insert_at(c, r, t),
        None => false,
    };
    if !ok {
        // Row was full: put it back where it came from.
        match origin {
            Spot::Table(c, r) => work.table.insert_at(c, r, t),
            Spot::Rack(c, r) => work.rack.insert_at(c, r, t),
        };
    }
    // Legal melds snap into their natural order (e.g. a run placed as 1 3 2 shows as 1 2 3).
    work.table.tidy();
    if work.table != before {
        work.preview_dirty = true;
    }
}

fn place_tiles(
    geo: Res<Geo>,
    drag: Res<Drag>,
    session: Res<Session>,
    work: Res<Work>,
    mut tiles: Query<(&TileSprite, &TileShadow, &mut Transform, &mut Visibility)>,
    mut shadows: Query<(&mut Sprite, &mut Transform, &mut Visibility), Without<TileSprite>>,
) {
    // Tiles added to the table this turn get a gold glow, for everyone.
    let fresh: Vec<TileId> = match (&session.view, &geo.shown) {
        (Some(v), Some(shown)) => {
            let base = Slots::from_table(&v.table, &v.table_pos);
            shown.tiles().map(|(_, _, t)| t).filter(|&t| !base.contains(t)).collect()
        }
        _ => Vec::new(),
    };
    let spots: HashMap<TileId, (Vec2, Vec2)> =
        tile_spots(&geo, &work).into_iter().map(|(t, c, s, _)| (t, (c, s))).collect();

    for (TileSprite(id), TileShadow(shadow), mut tf, mut vis) in &mut tiles {
        let placed = if !geo.active {
            None
        } else if drag.tile == Some(*id) {
            Some((drag.pos, geo.rack_cell.max(geo.cell) * 1.08, 60.0))
        } else {
            spots.get(id).map(|&(c, s)| (c, s, 2.0))
        };
        let Ok((mut ssprite, mut stf, mut svis)) = shadows.get_mut(*shadow) else { continue };
        match placed {
            Some((center, cell, z)) => {
                let scale = (cell.x * 0.94) / TILE_W;
                let w = to_world(center, geo.window);
                tf.translation = Vec3::new(w.x, w.y, z);
                tf.scale = Vec3::splat(scale);
                *vis = Visibility::Visible;
                let glow = fresh.contains(id);
                let (offset, grow) = if glow { (Vec2::ZERO, 1.14) } else { (Vec2::new(1.5, -2.5) * scale, 1.0) };
                stf.translation = Vec3::new(w.x + offset.x, w.y + offset.y, z - 0.5);
                stf.scale = Vec3::splat(scale * grow);
                ssprite.color = if glow { GLOW } else { SHADOW };
                *svis = Visibility::Visible;
            }
            None => {
                *vis = Visibility::Hidden;
                *svis = Visibility::Hidden;
            }
        }
    }
}

/// Rack, meld tints and the drop indicator. Rebuilt every frame (a few dozen sprites).
fn draw_regions(
    mut commands: Commands,
    old: Query<Entity, With<RegionBg>>,
    geo: Res<Geo>,
    drag: Res<Drag>,
    art: Res<Art>,
) {
    for e in &old {
        commands.entity(e).despawn();
    }
    if !geo.active {
        return;
    }
    let mut rect = |min: Vec2, size: Vec2, color: Color, z: f32| {
        let c = to_world(min + size / 2.0, geo.window);
        commands.spawn((
            RegionBg,
            Sprite { image: art.rounded.clone(), color, custom_size: Some(size), ..default() },
            Transform::from_xyz(c.x, c.y, z),
        ));
    };

    // Faint grid area so players can see where tiles snap.
    let grid_px = geo.cell * Vec2::new(geo.grid_size.0 as f32, geo.grid_size.1 as f32);
    rect(geo.grid_origin - Vec2::splat(6.0), grid_px + Vec2::splat(12.0), Color::srgba(1.0, 1.0, 1.0, 0.035), -20.0);

    // Wooden rack: back board plus a darker front lip.
    let r = geo.rack_rect;
    rect(r.min + Vec2::new(0.0, 4.0), r.size(), Color::srgba(0.0, 0.0, 0.0, 0.35), -12.0);
    rect(r.min, r.size(), Color::srgb(0.66, 0.47, 0.29), -11.0);
    rect(
        Vec2::new(r.min.x, r.max.y - RACK_LIP - 4.0),
        Vec2::new(r.width(), RACK_LIP + 4.0),
        Color::srgb(0.50, 0.33, 0.19),
        -10.5,
    );
    // Shelf line between the two rows.
    let mid_y = geo.rack_origin.y + geo.rack_cell.y - 2.0;
    rect(Vec2::new(r.min.x + 6.0, mid_y), Vec2::new(r.width() - 12.0, 4.0), Color::srgb(0.55, 0.37, 0.21), -10.6);

    // Melds: green = legal, red = not.
    if let Some(shown) = &geo.shown {
        let (table, pos) = shown.melds();
        for (m, &(c, row)) in table.iter().zip(&pos) {
            let ok = analyze(m).is_ok();
            let color = if ok { Color::srgba(0.45, 0.95, 0.55, 0.22) } else { Color::srgba(1.0, 0.25, 0.2, 0.55) };
            let min = geo.grid_origin + geo.cell * Vec2::new(c as f32, row as f32) - Vec2::splat(3.0);
            let size = geo.cell * Vec2::new(m.len() as f32, 1.0) + Vec2::splat(6.0);
            rect(min, size, color, -5.0);
        }
    }

    // Where the dragged tile will land.
    if drag.tile.is_some() {
        let target = geo.spot_at(drag.pos);
        let cell = match target {
            Some(Spot::Table(c, r)) => Some((geo.table_center(c, r), geo.cell)),
            Some(Spot::Rack(c, r)) => Some((geo.rack_center(c, r), geo.rack_cell)),
            None => None,
        };
        if let Some((center, size)) = cell {
            rect(center - size * 0.48, size * 0.96, Color::srgba(1.0, 1.0, 1.0, 0.28), -1.0);
        }
    }
}

fn send_preview(net: Res<Net>, session: Res<Session>, mut work: ResMut<Work>) {
    if work.preview_dirty && session.my_turn() {
        let (table, pos) = work.committed();
        net.send(ClientMsg::Preview { table, pos });
    }
    work.preview_dirty = false;
}
