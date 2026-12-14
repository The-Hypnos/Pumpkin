use std::any::Any;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use crate::enchantment::EnchantmentHelper;
use crate::entity::Entity;
use crate::entity::player::Player;
use crate::entity::projectile::fishing_bobber::FishingBobberEntity;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::world::World;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_util::Hand;
use pumpkin_util::random::RandomImpl;

pub struct FishingRodItem;

impl FishingRodItem {
    fn use_sound_pitch(world: &World) -> f32 {
        0.4 / (world
            .random
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_f32()
            * 0.4
            + 0.8)
    }
}

impl ItemMetadata for FishingRodItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::FISHING_ROD.id])
    }
}

impl ItemBehaviour for FishingRodItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, Hand::Right);
    }

    fn normal_use_with_hand(&self, item: &Item, player: &Player, yaw: f32, pitch: f32, hand: Hand) {
        let world = player.world();
        let bobber_id = player.fishing_bobber.load(Ordering::Relaxed);
        let bobber = (bobber_id != -1)
            .then(|| {
                world.get_entity_by_id(bobber_id).or_else(|| {
                    world
                        .server
                        .upgrade()?
                        .worlds
                        .load()
                        .iter()
                        .find_map(|other| other.get_entity_by_id(bobber_id))
                })
            })
            .flatten()
            .filter(|bobber| {
                !bobber.get_entity().is_removed() && bobber.cast_any().is::<FishingBobberEntity>()
            });
        let rod = player.inventory().get_stack_in_hand(hand);

        if bobber.is_none() {
            // Cast
            world.play_sound_fine(
                Sound::EntityFishingBobberThrow,
                SoundCategory::Neutral,
                &player.position(),
                0.5,
                Self::use_sound_pitch(&world),
            );

            let lure_speed =
                (EnchantmentHelper::modify_fishing_time_reduction(&rod, 0.0) * 20.0) as i32;
            let luck = EnchantmentHelper::modify_fishing_luck_bonus(&rod, 0.0) as i32;
            let spawn_pos = player.position();
            let bobber_entity = Entity::new(world.clone(), spawn_pos, &EntityType::FISHING_BOBBER);
            let bobber = FishingBobberEntity::new_with_rod(bobber_entity, player, lure_speed, luck);
            bobber.launch(player, yaw, pitch);

            player
                .fishing_bobber
                .store(bobber.entity.entity_id, Ordering::Relaxed);

            let bobber_arc: Arc<FishingBobberEntity> = Arc::new(bobber);
            world.spawn_entity(bobber_arc);

            player.increment_stat(StatisticCategory::Used, i32::from(item.id), 1);
            player
                .living_entity
                .cause_use_vibration(&rod, GameEvent::ItemInteractStart);
        } else {
            // Reel in
            let mut dmg = 0;
            if let Some(bobber_base) = bobber {
                if let Some(bobber) = bobber_base.cast_any().downcast_ref::<FishingBobberEntity>() {
                    dmg = bobber.reel_in(player, &rod);
                }
                bobber_base.get_entity().remove();
            }
            player.fishing_bobber.store(-1, Ordering::Relaxed);

            if dmg > 0 {
                let slot = if hand == Hand::Left {
                    EquipmentSlot::OFF_HAND
                } else {
                    EquipmentSlot::MAIN_HAND
                };
                player.damage_item_in_slot(&slot, dmg);
            }

            world.play_sound_fine(
                Sound::EntityFishingBobberRetrieve,
                SoundCategory::Neutral,
                &player.position(),
                1.0,
                Self::use_sound_pitch(&world),
            );
            player
                .living_entity
                .cause_use_vibration(&rod, GameEvent::ItemInteractFinish);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
