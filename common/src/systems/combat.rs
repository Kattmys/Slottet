use crate::components::Health;
use crate::components::collider::{ HitBox, HurtBox };

pub fn update_combat(
    world: &mut hecs::World,
) {
    let hurtboxes: Vec<(hecs::Entity, HurtBox)> = world
        .query::<(hecs::Entity, &HurtBox)>()
        .iter()
        .map(|(entity, hurtbox)| (entity, hurtbox.clone()))
        .collect();

    for (entity, hitbox, health) in world.query_mut::<(hecs::Entity, &HitBox, &mut Health)>() {
        for (source, hurtbox) in &hurtboxes {
            if *source != entity && hurtbox.body.intersect(&hitbox.body) {
                health.hurt(hurtbox.damage);
            }
        }
    }
}
