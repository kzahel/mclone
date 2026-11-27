//! Presentation palette for the engine's packed block and sky light levels.

use std::f32::consts::TAU;
use std::fmt::Write as _;

use glam::Vec3;

const AMBIENT: Vec3 = Vec3::new(0.045, 0.05, 0.06);
const NIGHT_SKY: Vec3 = Vec3::new(0.08, 0.115, 0.18);
const WARM_EMITTER: Vec3 = Vec3::new(1.0, 0.77, 0.48);

pub const FULL_BLOCK: u32 = 240;
pub const FULL_SKY: u32 = 15_728_640;
pub const FULL_BRIGHT: u32 = 15_728_880;

/// Daylight for fixed sky profiles. Phase 0 is noon and 0.5 is midnight.
pub fn sky_darken(time_of_day: f32) -> f32 {
    let sun_height = (time_of_day * TAU).cos();
    let daylight = ((sun_height + 0.12) / 0.72).clamp(0.0, 1.0);
    0.2 + 0.8 * daylight * daylight * (3.0 - 2.0 * daylight)
}

/// RGB multiplier for lit surfaces. The distant terrain supplies full sky light.
/// Keep the response in sync with the shared WGSL.
pub fn lightmap_color(block_light: u8, sky_light: u8, sky_darken: f32) -> [f32; 3] {
    let daylight = sky_darken.clamp(0.0, 1.0);
    let sky = NIGHT_SKY.lerp(Vec3::ONE, daylight * daylight) * light_strength(sky_light);
    let block = light_strength(block_light);
    let emitter = WARM_EMITTER.lerp(Vec3::ONE, block * block) * block;

    // Each source fills a fraction of the brightness left by the others.
    (Vec3::ONE - (Vec3::ONE - AMBIENT) * (Vec3::ONE - sky) * (Vec3::ONE - emitter)).to_array()
}

fn light_strength(level: u8) -> f32 {
    let level = f32::from(level.min(15)) / 15.0;
    level * level
}

pub(crate) fn lit_shader_source(template: &str) -> String {
    const MARKER: &str = "// MCLONE_LIGHTMAP_FUNCTION";
    assert_eq!(
        template.matches(MARKER).count(),
        1,
        "lightmap-aware WGSL must contain exactly one lightmap marker"
    );
    let mut lightmap = String::new();
    for (name, color) in [
        ("LIGHTMAP_AMBIENT", AMBIENT),
        ("LIGHTMAP_NIGHT_SKY", NIGHT_SKY),
        ("LIGHTMAP_WARM_EMITTER", WARM_EMITTER),
    ] {
        let [r, g, b] = color.to_array();
        writeln!(lightmap, "const {name} = vec3<f32>({r:?}, {g:?}, {b:?});")
            .expect("writing WGSL into a String");
    }
    lightmap.push_str(include_str!("shaders/lightmap.wgsl"));
    crate::fog::inject_fog_wgsl(template).replace(MARKER, &lightmap)
}

pub fn packed_lightmap_color(packed_light: u32, sky_darken: f32) -> [f32; 3] {
    lightmap_color(
        packed_block_light(packed_light),
        packed_sky_light(packed_light),
        sky_darken,
    )
}

pub const fn packed_block_light(packed_light: u32) -> u8 {
    ((packed_light >> 4) & 15) as u8
}

pub const fn packed_sky_light(packed_light: u32) -> u8 {
    ((packed_light >> 20) & 15) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.00001,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn packed_light_helpers_use_the_mesh_layout() {
        assert_eq!(FULL_BLOCK, 15 << 4);
        assert_eq!(FULL_SKY, 15 << 20);
        assert_eq!(FULL_BRIGHT, FULL_BLOCK | FULL_SKY);
        assert_eq!(packed_block_light(FULL_BRIGHT), 15);
        assert_eq!(packed_sky_light(FULL_BRIGHT), 15);
    }

    #[test]
    fn daylight_runs_from_noon_to_night_through_twilight() {
        assert_close(sky_darken(0.0), 1.0);
        assert_close(sky_darken(0.5), 0.2);
        assert!((0.2..1.0).contains(&sky_darken(0.25)));
        assert_close(sky_darken(0.25), sky_darken(0.75));
    }

    #[test]
    fn full_bright_and_full_daylight_are_neutral_white() {
        assert_eq!(packed_lightmap_color(FULL_BRIGHT, 1.0), [1.0; 3]);
        assert_eq!(packed_lightmap_color(FULL_BRIGHT, 0.2), [1.0; 3]);
        assert_eq!(lightmap_color(0, 15, 1.0), [1.0; 3]);
    }

    #[test]
    fn moderate_block_light_is_warm() {
        let color = lightmap_color(8, 0, 1.0);
        assert!(color[0] > color[1] && color[1] > color[2]);
    }

    #[test]
    fn unlit_surfaces_keep_a_small_ambient_floor() {
        let color = lightmap_color(0, 0, 1.0);

        for (component, ambient) in color.into_iter().zip(AMBIENT.to_array()) {
            assert_close(component, ambient);
        }
    }

    #[test]
    fn night_sky_is_cool_and_combined_light_is_bounded() {
        let sky = lightmap_color(0, 15, 0.2);
        let emitter = lightmap_color(8, 0, 0.2);
        let mixed = lightmap_color(8, 15, 0.2);
        assert!(sky[0] < sky[1] && sky[1] < sky[2]);
        for channel in 0..3 {
            assert!(mixed[channel] > sky[channel].max(emitter[channel]));
            assert!(mixed[channel] < 1.0);
        }
    }
}
