use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::block::BlockBehaviour;
use crate::block::GetInsideCollisionShapeArgs;
use crate::block::OnEntityCollisionArgs;
use crate::block::PlacedArgs;
use crate::block::entities::end_portal::EndPortalBlockEntity;
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use pumpkin_data::dimension::Dimension;
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;

#[pumpkin_block("minecraft:end_portal")]
pub struct EndPortalBlock;

impl BlockBehaviour for EndPortalBlock {
    fn get_inside_collision_shape(&self, _args: GetInsideCollisionShapeArgs<'_>) -> BoundingBox {
        BoundingBox::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.75, 1.0))
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        let in_end = args.world.dimension.minecraft_name == Dimension::THE_END.minecraft_name;
        let target_world = if in_end {
            args.server.get_world_from_dimension(&Dimension::OVERWORLD)
        } else {
            args.server.get_world_from_dimension(&Dimension::THE_END)
        };
        if Arc::ptr_eq(&target_world, args.world) {
            return;
        }
        if in_end
            && let Some(player) = args.entity.get_player()
            && !matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_))
        {
            if player.end_credits_state.load(Ordering::Relaxed) != Player::END_CREDITS_NONE {
                return;
            }
            if !player.seen_credits.load(Ordering::Relaxed)
                && !player.living_entity.entity.has_vehicle()
                && player.living_entity.health.load() > 0.0
            {
                player.show_end_credits();
                return;
            }
        }
        args.entity
            .get_entity()
            .try_use_portal(target_world, *args.position);
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        let nbt = EndPortalBlockEntity::create_nbt(*args.position);
        args.world.add_block_entity_nbt(*args.position, &nbt);

        args.world
            .add_block_entity(Arc::new(EndPortalBlockEntity::new(*args.position)));
    }
}
