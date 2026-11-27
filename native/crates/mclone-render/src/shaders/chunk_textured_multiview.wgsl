struct ViewUniforms {
    view_projection: mat4x4<f32>,
    render_options: vec4<f32>,
    camera_position: vec4<f32>,
    fog_color: vec4<f32>,
    fog_distances: vec4<f32>,
    season_local: vec4<f32>,
    snow_pulse: vec4<f32>,
};

struct StereoUniforms {
    views: array<ViewUniforms, 2>,
};

@group(0) @binding(0)
var<uniform> stereo_uniforms: StereoUniforms;

@group(1) @binding(0)
var atlas_texture: texture_2d<f32>;

@group(1) @binding(1)
var atlas_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) packed_light: u32,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) light: vec3<f32>,
    @location(3) world_position: vec3<f32>,
    @location(4) @interpolate(flat) seasonal_response: u32,
    @location(5) @interpolate(flat) view_index: i32,
};

// __MCLONE_TARGET_COLOR_TRANSFER_WGSL__

fn apply_color_profile(color: vec4<f32>, uniforms: ViewUniforms) -> vec4<f32> {
    return mclone_apply_target_color_transform_rgba(
        color,
        uniforms.render_options.w,
    );
}

// MCLONE_LIGHTMAP_FUNCTION

fn nearest_periodic_lift(value: f32, observer: f32, period: f32) -> f32 {
    if (period <= 0.0) {
        return value;
    }
    return observer + (value - observer) - round((value - observer) / period) * period;
}

fn observer_local_position(position: vec3<f32>, uniforms: ViewUniforms) -> vec3<f32> {
    return vec3<f32>(
        nearest_periodic_lift(position.x, uniforms.camera_position.x, uniforms.fog_distances.z),
        position.y,
        nearest_periodic_lift(position.z, uniforms.camera_position.z, uniforms.fog_distances.w),
    );
}

// __MCLONE_SEASONAL_APPEARANCE_WGSL__

@vertex
fn vs_main(
    input: VertexInput,
    @builtin(view_index) view_index: i32,
) -> VertexOutput {
    let uniforms = stereo_uniforms.views[u32(view_index)];
    var output: VertexOutput;
    let world_position = observer_local_position(input.position, uniforms);
    output.position = uniforms.view_projection * vec4<f32>(world_position, 1.0);
    output.uv = input.uv;
    output.color = input.color;
    output.world_position = world_position;
    output.seasonal_response = input.packed_light >> 24u;
    output.view_index = view_index;
    let block_light = f32((input.packed_light >> 4u) & 15u);
    let sky_light = f32((input.packed_light >> 20u) & 15u);
    let light = lightmap_color(block_light, sky_light, uniforms.render_options.y);
    output.light = select(light, vec3<f32>(1.0), uniforms.render_options.x > 0.5);
    return output;
}

// MCLONE_FOG_FUNCTION

fn apply_fog(color: vec4<f32>, world_position: vec3<f32>, uniforms: ViewUniforms) -> vec4<f32> {
    let fog_factor = mclone_fog_factor(
        world_position,
        uniforms.camera_position,
        uniforms.render_options,
        uniforms.fog_color,
        uniforms.fog_distances,
    );
    return vec4<f32>(mix(color.rgb, uniforms.fog_color.rgb, fog_factor), color.a);
}

fn shade_texel(input: VertexOutput, texel: vec4<f32>, uniforms: ViewUniforms) -> vec4<f32> {
    let seasonal = mclone_seasonal_surface(
        texel.rgb,
        input.seasonal_response,
        input.world_position,
        uniforms.season_local,
        uniforms.snow_pulse,
        uniforms.fog_distances.zw,
    );
    let color = vec4<f32>(seasonal.rgb * input.color.rgb * input.light, texel.a * input.color.a);
    return apply_color_profile(apply_fog(color, input.world_position, uniforms), uniforms);
}

@fragment
fn fs_main_solid(input: VertexOutput) -> @location(0) vec4<f32> {
    let uniforms = stereo_uniforms.views[u32(input.view_index)];
    let texel = textureSample(atlas_texture, atlas_sampler, input.uv);
    return shade_texel(input, texel, uniforms);
}

@fragment
fn fs_main_cutout(input: VertexOutput) -> @location(0) vec4<f32> {
    let uniforms = stereo_uniforms.views[u32(input.view_index)];
    let texel = textureSample(atlas_texture, atlas_sampler, input.uv);
    if (texel.a < 0.1) {
        discard;
    }
    return shade_texel(input, texel, uniforms);
}
