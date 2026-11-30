use serde::{ Serialize, Deserialize };
use macroquad::math::{ self, Vec2 };

#[derive(Serialize, Deserialize)]
#[serde(remote = "math::Rect")]
struct RectDef {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Collider {
    Rect(#[serde(with = "RectDef")] math::Rect),
}

impl Collider {
    pub fn center(&self) -> Vec2 {
        match self {
            Collider::Rect(body) => body.center(),
        }
    }
    
    pub fn intersect(&self, other: &Collider) -> bool {
        match (self, other) {
            (Collider::Rect(body), Collider::Rect(other_body)) => {
                body.intersect(*other_body).is_some()
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HurtBox {
    pub body: Collider,
    pub damage: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HitBox {
    pub body: Collider,
}
