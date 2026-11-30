use crate::components::{ Transform, MovementState, Inventory, Health };
use crate::components::collider::HitBox;
use serde::{ Deserialize, Serialize };

pub const ENTITY_SPRITE_SIZE: f32 = 0.6;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Player;

#[derive(hecs::Bundle)]
pub struct PlayerBundle {
    pub player: Player,
    pub transform: Transform,
    pub movement_state: MovementState,
    pub inventory: Inventory,
    pub health: Health,
    pub hitbox: HitBox,
}
