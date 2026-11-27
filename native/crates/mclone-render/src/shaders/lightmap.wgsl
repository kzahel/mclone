fn lightmap_strength(level: f32) -> f32 {
    let normalized = clamp(level, 0.0, 15.0) / 15.0;
    return normalized * normalized;
}

fn lightmap_color(block_light: f32, sky_light: f32, sky_darken: f32) -> vec3<f32> {
    let daylight = clamp(sky_darken, 0.0, 1.0);
    let white = vec3<f32>(1.0);
    let sky = mix(LIGHTMAP_NIGHT_SKY, white, daylight * daylight) * lightmap_strength(sky_light);
    let block = lightmap_strength(block_light);
    let emitter = mix(LIGHTMAP_WARM_EMITTER, white, block * block) * block;
    return white - (white - LIGHTMAP_AMBIENT) * (white - sky) * (white - emitter);
}
