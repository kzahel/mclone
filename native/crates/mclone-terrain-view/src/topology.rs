use mclone_worldgen::terrain_preview::TERRAIN_PREVIEW_DEFAULT_CELLS_PER_AXIS;

pub const TERRAIN_HORIZON_MAX_TOPOLOGY_LEVELS: usize = 11;
pub const TERRAIN_HORIZON_RENDER_CELL_STRIDES: [u32; 3] = [1, 2, 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerrainHorizonTopology {
    level_count: u32,
    render_cell_strides: [u8; TERRAIN_HORIZON_MAX_TOPOLOGY_LEVELS],
}

impl TerrainHorizonTopology {
    pub fn from_level_strides(level_count: u32, strides: &[u32]) -> Result<Self, String> {
        if level_count == 0
            || usize::try_from(level_count)
                .ok()
                .is_none_or(|count| count > TERRAIN_HORIZON_MAX_TOPOLOGY_LEVELS)
        {
            return Err(format!(
                "terrain horizon topology level count must be between 1 and {}, got \
                 {level_count}",
                TERRAIN_HORIZON_MAX_TOPOLOGY_LEVELS,
            ));
        }
        if strides.len() != level_count as usize {
            return Err(format!(
                "terrain horizon topology for {level_count} levels requires {level_count} \
                 strides, got {}",
                strides.len(),
            ));
        }
        let mut render_cell_strides = [1_u8; TERRAIN_HORIZON_MAX_TOPOLOGY_LEVELS];
        let mut previous = 1_u32;
        for (level, stride) in strides.iter().copied().enumerate() {
            if !TERRAIN_HORIZON_RENDER_CELL_STRIDES.contains(&stride)
                || TERRAIN_PREVIEW_DEFAULT_CELLS_PER_AXIS % stride != 0
            {
                return Err(format!(
                    "terrain horizon topology level {level} stride {stride} must be one of \
                     1, 2, or 4 and divide {TERRAIN_PREVIEW_DEFAULT_CELLS_PER_AXIS}",
                ));
            }
            if stride < previous {
                return Err(format!(
                    "terrain horizon topology must be nondecreasing toward outer levels; \
                     level {level} stride {stride} follows {previous}",
                ));
            }
            render_cell_strides[level] = stride as u8;
            previous = stride;
        }
        Ok(Self {
            level_count,
            render_cell_strides,
        })
    }

    pub fn uniform(level_count: u32, render_cell_stride: u32) -> Result<Self, String> {
        let count = usize::try_from(level_count)
            .map_err(|_| "terrain horizon topology level count exceeds host size".to_owned())?;
        Self::from_level_strides(level_count, &vec![render_cell_stride; count])
    }

    pub const fn level_count(self) -> u32 {
        self.level_count
    }

    pub fn render_cell_stride(self, level: u32) -> u32 {
        self.render_cell_strides
            .get(level as usize)
            .copied()
            .map(u32::from)
            .unwrap_or(1)
    }

    pub fn parent_render_cell_stride(self, level: u32) -> u32 {
        if level.saturating_add(1) < self.level_count {
            self.render_cell_stride(level + 1)
        } else {
            self.render_cell_stride(level)
        }
    }

    pub fn level_strides(self) -> impl ExactSizeIterator<Item = u32> {
        self.render_cell_strides
            .into_iter()
            .take(self.level_count as usize)
            .map(u32::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_requires_a_bounded_nondecreasing_ladder() {
        let topology = TerrainHorizonTopology::from_level_strides(6, &[1, 1, 2, 2, 4, 4]).unwrap();
        assert_eq!(
            topology.level_strides().collect::<Vec<_>>(),
            [1, 1, 2, 2, 4, 4]
        );
        assert_eq!(topology.parent_render_cell_stride(1), 2);
        assert_eq!(topology.parent_render_cell_stride(5), 4);

        for strides in [&[1, 4, 2][..], &[1, 1, 8][..], &[1, 2][..]] {
            assert!(TerrainHorizonTopology::from_level_strides(3, strides).is_err());
        }
        assert!(TerrainHorizonTopology::uniform(0, 1).is_err());
        assert!(TerrainHorizonTopology::uniform(12, 1).is_err());
    }
}
