mod texture;
mod keybinds;
mod map;

use crate::texture::TextureManager;
use crate::keybinds::{ Event, KeyMap, load_keymap };
use common::map::{ Map, Tile, FrontTile, BackTile };
use common::components::ENTITY_SPRITE_SIZE;
use common::components::collider::{ HitBox, HurtBox };
use common::{
    LATENCY,
    Result,
    sleep_until,
};
use common::network::{
    RENET_CHANNELS,
    NUM_COLUMNS,
    ClientMessage,
    ServerMessage,
    create_client,
    serialize,
    deserialize,
};
use common::components::{
    Transform,
    MovementState,
    Direction,
    Inventory,
    Health,
};
use common::{ systems, utils };

use macroquad::prelude::*;
use std::env;
use std::time::Duration;
use std::sync::{ Arc, RwLock };
use std::collections::HashMap;
use renet::{ RenetClient, DefaultChannel };
use renet_netcode::NetcodeClientTransport;

struct Client {
    client: RenetClient,
    transport: NetcodeClientTransport,
    world: Arc<RwLock<hecs::World>>,
    player: hecs::Entity,
    keymap: KeyMap,
    textures: TextureManager,
    position_offsets: Arc<RwLock<HashMap<hecs::Entity, Vec2>>>,
    map: Map,
    last_direction: Option<Direction>,
    tile_size: f32,
}

macro_rules! update_components {
    ($world:expr, $columns:expr, [$($component:ident),*]) => {{
        $(
            for (id, obj) in $columns.$component {
                $world.insert(id, (obj,)).unwrap();
            }
        )*
    }}
}

impl Client {
    async fn connect(addr: String) -> Result<Self> {
        let (client, transport) = create_client(addr)?;
        let world = Arc::new(RwLock::new(hecs::World::new()));
        let player = hecs::Entity::DANGLING;
        let textures = TextureManager::init("assets");
        let keymap = load_keymap();
        let position_offsets = Arc::new(RwLock::new(HashMap::new()));

        let map = {
            let origin_pos = Vec2::ZERO;
            let height = 0;
            let width = 0;
            let tiles = Vec::new();
            Map { origin_pos, height, width, tiles }
        };

        Ok(Self {
            client,
			transport,
			world,
			player,
			textures,
			keymap,
            position_offsets,
            map,
            last_direction: None,
            tile_size: 60.0,
        })
    }

    async fn load_textures(&mut self) {
        self.textures.load_textures(&[
            ("stone_front", "front/stone.png"),
            ("flowers", "front/flowers.png"),
            ("grass", "back/grass.png"),
            ("stone_back", "back/stone.png"),
            // ("tree", "front/tree.png"),
            // ("wall", "front/wall.png"),
        ]).await;
    }

    async fn run(&mut self) {
        prevent_quit();

        self.load_textures().await;

        loop {
            let delta = Duration::from_secs_f32(get_frame_time());

            if is_key_down(KeyCode::Escape) {
                macroquad::miniquad::window::order_quit();
            }
            
            self.update(delta).await;

            if is_quit_requested() {
                break
            }

            self.render().await;

            next_frame().await;
        }
    }
    
    async fn update(&mut self, delta: Duration) {
        let mut messages = self.handle_input().await;

        if is_quit_requested() {
            self.handle_exit(&mut messages);
        }

        {
            let mut world = self.world.write().unwrap();
            systems::update_movement(&mut world, &self.map, delta);
        }

        self.handle_network(delta, messages).await.expect("network error");
        self.handle_position_offsets(delta).await;
    }

    async fn handle_position_offsets(&mut self, delta: Duration) {
        let world = self.world.write().unwrap();
        let mut position_offsets = self.position_offsets.write().unwrap();

        position_offsets.retain(|id, offset| {
            let error_margin = offset.length();
            error_margin > 0.1 || (*id == self.player && error_margin > 0.4)
        });

        for (id, offset) in position_offsets.iter_mut() {
            if let Ok(mut transform) = world.get::<&mut Transform>(*id) {
                let change = offset.normalize() * 2.0 * delta.as_secs_f32();
                transform.pos += change;
                *offset -= change;
            }
        }
    }

    #[must_use]
    async fn handle_input(&mut self) -> Vec<ClientMessage> {
        let mut messages = Vec::new();

        let events: Vec<_> = get_keys_down()
            .iter()
            .filter_map(|key| self.keymap.get(key).cloned())
            .collect();

        let dir = {
            let up    = events.contains(&&Event::GoUp);
            let right = events.contains(&&Event::GoRight);
            let down  = events.contains(&&Event::GoDown);
            let left  = events.contains(&&Event::GoLeft);

            if      up && left    { Direction::NorthWest }
            else if up && right   { Direction::NorthEast }
            else if down && left  { Direction::SouthWest }
            else if down && right { Direction::SouthEast }
            else if up            { Direction::North }
            else if right         { Direction::East }
            else if down          { Direction::South }
            else if left          { Direction::West }
            else { Direction::None }
        };

        for event in events {
            match event {
                Event::Attack => {
                    self.use_item();
                }
                // already handled
                Event::GoUp | Event::GoLeft | Event::GoDown | Event::GoRight => {}
            }
        }

        let movement = MovementState {
            dir: dir.clone(),
        };
        let now = utils::epoch_time_millis();

        if self.last_direction.as_ref().is_none_or(|last_dir| *last_dir != dir) {
            self.last_direction = Some(dir);
            messages.push(ClientMessage::Movement {
                movement: movement.clone(),
                timestamp: now,
            });
        }

        messages
    }

    fn use_item(&mut self) {
        let world = self.world.write().unwrap();
        if let Ok(mut inventory) = world.get::<&mut Inventory>(self.player) {
            if let Some(item_obj) = inventory.selected() {
                let now = utils::epoch_time_millis();
                let time_since_used = now - item_obj.last_used;
                if item_obj.ty.firing_cooldown_time() <= time_since_used {
                    println!("use!");
                    item_obj.last_used = now;
                }
            }
        }
    }

    async fn handle_movement_update(
        &mut self,
        entity: hecs::Entity,
        movement: MovementState,
        timestamp: u128,
        position: Vec2,
    ) {
        let world = self.world.clone();
        let position_offsets = self.position_offsets.clone();
        std::thread::spawn(move || {
            sleep_until!(thread, timestamp + LATENCY);
            let world = world.write().unwrap();
            let mut position_offsets = position_offsets.write().unwrap();
            if let Ok(mut entity_movement) = world.get::<&mut MovementState>(entity) {
                *entity_movement = movement;
            }
            if let Ok(transform) = world.get::<&Transform>(entity) {
                let current_pos = transform.pos;
                position_offsets.insert(entity, position - current_pos);
            }
        });
    }

    async fn handle_msg(&mut self, msg: ServerMessage) {
        match msg {
            ServerMessage::InitialData { entity } => {
                self.player = entity;
            }

            ServerMessage::ClientDisconnect { entity } => {
                println!("disconnected: {entity:?}");
                let mut world = self.world.write().unwrap();
                let _ = world.despawn(entity);
            }

            ServerMessage::World(columns) => {
                for id in columns.ids {
                    let mut world = self.world.write().unwrap();
                    if !world.contains(id) {
                        world.spawn_at(id, ());
                    }
                }

                debug_assert_eq!(NUM_COLUMNS, 5);
                update_components!(self.world.write().unwrap(), columns, [
                    Player,
                    MovementState,
                    Health,
                    HitBox,
                    HurtBox
                ]);
                // handled separately:
                //     Transform
                //     Inventory

                for (id, real_transform) in columns.Transform {
                    let mut world = self.world.write().unwrap();
                    let mut position_offsets = self.position_offsets.write().unwrap();
                    if let Ok(transform) = world.get::<&Transform>(id) {
                        let pos = transform.pos;
                        let real_pos = real_transform.pos;
                        position_offsets.insert(id, real_pos - pos);
                    } else {
                        world.insert(id, (real_transform,)).unwrap();
                    }
                }

                // insert Inventory component if not present
                // if present, ignore completely
                // TODO do not ignore completely
                for (id, server_inventory) in columns.Inventory {
                    let mut world = self.world.write().unwrap();
                    if world.get::<&Inventory>(id).is_err() {
                        world.insert(id, (server_inventory,)).unwrap();
                    }
                }
            }

            ServerMessage::MapData { origin_pos, world_width, world_height } => {
                self.map.origin_pos = origin_pos;
                self.map.width = world_width;
                self.map.height = world_height;
                self.map.tiles = vec![Tile::empty(); world_width * world_height];
            }

            ServerMessage::MapPart { index, tiles } => {
                let end = index + tiles.len();
                if end > self.map.tiles.len() {
                    eprintln!(
                        "Map part {index}..{end} is outside the map ({} tiles)",
                        self.map.tiles.len()
                    );
                    return;
                }
                self.map.tiles[index..end].copy_from_slice(&tiles);
            }


            ServerMessage::Movement { entity, movement, timestamp, position } => {
                self.handle_movement_update(entity, movement, timestamp, position).await;
            }
        }
    }

    async fn handle_network(
        &mut self,
        delta: Duration,
        messages: Vec<ClientMessage>
    ) -> Result<()> {
        self.client.update(delta);
        self.transport.update(delta, &mut self.client)?;

        if self.client.is_connected() {
            if !messages.is_empty() {
                self.client.send_message(
                    DefaultChannel::ReliableOrdered,
                    serialize(messages)?,
                );
            }

            for channel in RENET_CHANNELS {
                while let Some(ref data) = self.client.receive_message(*channel) {
                    match deserialize::<Vec<ServerMessage>>(data) {
                        Ok(messages) => {
                            for msg in messages {
                                self.handle_msg(msg).await;
                            }
                        }
                        Err(err) => eprintln!("{}", err)
                    }
                }
            }
        }

        self.transport.send_packets(&mut self.client)?;

        Ok(())
    }

    fn handle_exit(&self, messages: &mut Vec<ClientMessage>) {
        messages.push(ClientMessage::Disconnect);
    }

    async fn render_map(&self, viewport_offset: Vec2) {
        let tile_vec = vec2(self.tile_size, self.tile_size);

        if self.map.width == 0 {
            return;
        }

        for (idx, tile) in self.map.tiles.iter().enumerate() {
            let x = idx % self.map.width;
            let y = idx / self.map.width;
            let pos = self.map.origin_pos
            + vec2(x as f32, y as f32) * tile_vec
            - viewport_offset;

            'render_back: {
                let back_path = match tile.back {
                    BackTile::Grass => "grass",
                    BackTile::Stone => "stone_back",
                    BackTile::None => { break 'render_back }
                };

                let back = self.textures.get(back_path).await;
                draw_texture_ex(
                    back,
                    pos.x,
                    pos.y,
                    WHITE,
                    DrawTextureParams {
                        dest_size: Some(tile_vec),
                        ..Default::default()
                    },
                );
            }

            'render_front: {
                let path = match tile.front {
                    FrontTile::Tree => "tree",
                    FrontTile::Wall => "wall",
                    FrontTile::Stone => "stone_front",
                    FrontTile::Flowers => "flowers",
                    FrontTile::None => { break 'render_front }
                };

                let front = self.textures.get(path).await;
                draw_texture_ex(
                    front,
                    pos.x,
                    pos.y,
                    WHITE,
                    DrawTextureParams {
                        dest_size: Some(tile_vec),
                        ..Default::default()
                    },
                );
            }

        }
    }
    async fn render(&self) {
        clear_background(LIGHTGRAY);

        if !self.client.is_connected() {
            let text = "Connecting...";
            const FONT_WIDTH: f32 = 17.5;
            const FONT_HEIGHT: f32 = 20.0;
            draw_text(
                text,
                (screen_width() - text.len() as f32 * FONT_WIDTH) / 2.,
                (screen_height() + FONT_HEIGHT) / 2.,
                40.0,
                BLACK,
            );
        }

        let viewport_offset = {
            let world = self.world.read().unwrap();
            match world.get::<&Transform>(self.player) {
                Ok(player_transform) => {
                    player_transform.pos * self.tile_size
                        - vec2(screen_width(), screen_height()) / 2.0
                }
                Err(_) => Vec2::ZERO,
            }
        };

        self.render_map(viewport_offset).await;
        self.render_entities(viewport_offset);
    }

    fn render_entities(&self, viewport_offset: Vec2) {
        let world = self.world.read().unwrap();

        let mut query = world.query::<(hecs::Entity, &Transform, &MovementState, &Health)>();
        for (entity, transform, movement, health) in query.iter() {
            self.render_player(entity, transform, movement, health, viewport_offset);
        }
    }

    fn render_player(
        &self,
        entity: hecs::Entity,
        transform: &Transform,
        movement: &MovementState,
        health: &Health,
        viewport_offset: Vec2,
    ) {
        let is_local_player = entity == self.player;
        let color = if is_local_player { GREEN } else { RED };

        let sprite_px = ENTITY_SPRITE_SIZE * self.tile_size;
        let screen_pos = transform.pos * self.tile_size - viewport_offset;

        let dir = Vec2::from(&movement.dir).normalize_or_zero();
        if dir != Vec2::ZERO {
            let start = screen_pos + Vec2::splat(sprite_px / 2.0);
            let end = start + dir * 2. * (sprite_px * 0.75);
            self.render_arrow(start, end);
        }

        draw_rectangle(
            screen_pos.x,
            screen_pos.y,
            sprite_px,
            sprite_px,
            color,
        );

        self.render_health_bar(is_local_player, screen_pos, sprite_px, health);
    }

    fn render_health_bar(
        &self,
        is_local_player: bool,
        screen_pos: Vec2,
        sprite_px: f32,
        health: &Health,
    ) {
        if is_local_player {
            draw_rectangle(20., 20., 145., 20., BLACK);
            draw_rectangle(23., 23., 140. * health.ratio(), 15., RED);
        } else {
            let max_width = 1.6 * sprite_px;
            let bar_width = health.ratio() * max_width;

            let start_x = screen_pos.x - (max_width - sprite_px) / 2.;
            let start_y = screen_pos.y - sprite_px / 2.;
            draw_rectangle(start_x, start_y, max_width, 10., BLACK);
            draw_rectangle(start_x + 1., start_y + 1., bar_width, 8., RED);
        }
    }

    fn render_arrow(&self, start: Vec2, end: Vec2) {
        let diff = end - start;
        let dir = diff.normalize_or_zero();
        if dir == Vec2::ZERO {
            return;
        }

        const ARROW_HEAD_SIZE: f32 = 12.0;
        const ARROW_COLOR: Color = GRAY;

        let line_end = end - dir * ARROW_HEAD_SIZE;

        draw_line(
            start.x,
            start.y,
            line_end.x,
            line_end.y,
            3.5,
            ARROW_COLOR,
        );

        draw_triangle(
            end,
            line_end - dir.perp() * (ARROW_HEAD_SIZE / 2.0),
            line_end + dir.perp() * (ARROW_HEAD_SIZE / 2.0),
            ARROW_COLOR,
        );
    }
}

fn conf() -> Conf {
    Conf {
        window_title: "Slottet".to_string(),
        window_width: 800,
        window_height: 600,
        fullscreen: false,
        ..Default::default()
    }
}

#[macroquad::main(conf)]
async fn main() -> Result<()> {
    let args: &[String] = &env::args().collect::<Vec<_>>().into_boxed_slice();
    let [_, addr] = args else {
        eprintln!("help: {bin} [ip:port]", bin=args[0]);
        return Ok(());
    };

    let mut client = Client::connect(addr.clone()).await?;
    client.run().await;

    Ok(())
}
