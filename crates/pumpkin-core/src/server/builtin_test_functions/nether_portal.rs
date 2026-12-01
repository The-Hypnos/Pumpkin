use pumpkin_data::Block;
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_util::math::position::BlockPos;

const PORTAL_INTERIOR: [BlockPos; 6] = [
    BlockPos::new(2, 2, 1),
    BlockPos::new(3, 2, 1),
    BlockPos::new(2, 3, 1),
    BlockPos::new(3, 3, 1),
    BlockPos::new(2, 4, 1),
    BlockPos::new(3, 4, 1),
];

pub(super) async fn test_nether_portal_lights_and_breaks(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(6, 7, 3).await?;
    test.build_floor(6, 3, &Block::STONE).await?;

    for x in 1..=4 {
        for y in 1..=5 {
            if x == 1 || x == 4 || y == 1 || y == 5 {
                test.set_block_default(&BlockPos::new(x, y, 1), &Block::OBSIDIAN)
                    .await?;
            }
        }
    }

    test.start_sequence()
        .then_execute(|test| async move {
            test.set_block_default(&BlockPos::new(2, 2, 1), &Block::FIRE)
                .await
        })
        .then_wait_until(|test| async move {
            for position in &PORTAL_INTERIOR {
                test.assert_block_present(position, &Block::NETHER_PORTAL)
                    .await?;
            }
            Ok(())
        })
        .then_execute(|test| async move {
            test.set_block_default(&BlockPos::new(1, 3, 1), &Block::AIR)
                .await
        })
        .then_wait_until(|test| async move {
            for position in &PORTAL_INTERIOR {
                test.assert_block_present(position, &Block::AIR).await?;
            }
            Ok(())
        })
        .then_succeed();
    Ok(())
}
