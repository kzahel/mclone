struct ViewUniforms {
    view_projection: mat4x4<f32>,
    render_options: vec4<f32>,
    camera_position: vec4<f32>,
    fog_color: vec4<f32>,
    fog_distances: vec4<f32>,
    source_anchor_scale: vec4<f32>,
    composition_anchor: vec4<f32>,
    clip_plane: vec4<f32>,
};

struct StereoUniforms {
    views: array<ViewUniforms, 2>,
};

@group(0) @binding(0)
var<uniform> stereo_uniforms: StereoUniforms;

@group(1) @binding(0)
var actor_texture: texture_2d<f32>;

@group(1) @binding(1)
var actor_sampler: sampler;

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
    @location(3) composition_position: vec3<f32>,
    @location(4) @interpolate(flat) view_index: i32,
};

// MCLONE_LIGHTMAP_FUNCTION

@vertex
fn vs_main(input: VertexInput, @builtin(view_index) view_index: i32) -> VertexOutput {
    let uniforms = stereo_uniforms.views[u32(view_index)];
    let composition_position = uniforms.composition_anchor.xyz
        + (input.position - uniforms.source_anchor_scale.xyz) * uniforms.source_anchor_scale.w;
    var output: VertexOutput;
    output.position = uniforms.view_projection * vec4<f32>(composition_position, 1.0);
    output.uv = input.uv;
    output.color = input.color;
    output.composition_position = composition_position;
    output.view_index = view_index;
    let block_light = f32((input.packed_light >> 4u) & 15u);
    let sky_light = f32((input.packed_light >> 20u) & 15u);
    let light = lightmap_color(block_light, sky_light, uniforms.render_options.y);
    output.light = select(light, vec3<f32>(1.0), uniforms.render_options.x > 0.5);
    return output;
}

// MCLONE_FOG_FUNCTION

fn apply_fog(color: vec4<f32>, composition_position: vec3<f32>, view_index: i32) -> vec4<f32> {
    let uniforms = stereo_uniforms.views[u32(view_index)];
    let fog_factor = mclone_fog_factor(
        composition_position,
        uniforms.camera_position,
        uniforms.render_options,
        uniforms.fog_color,
        uniforms.fog_distances,
    );
    return vec4<f32>(mix(color.rgb, uniforms.fog_color.rgb, fog_factor), color.a);
}

fn coverage_hash(uv: vec2<f32>) -> f32 {
    let cell = floor(uv * 128.0);
    var value = fract(vec3<f32>(cell.x, cell.y, cell.x + cell.y) * 0.1031);
    value = value + dot(value, value.yzx + 33.33);
    return fract((value.x + value.y) * value.z);
}

fn shaded_actor(input: VertexOutput) -> vec4<f32> {
    let texel = textureSample(actor_texture, actor_sampler, input.uv);
    if (texel.a < 0.1 || input.color.a <= coverage_hash(input.uv)) {
        discard;
    }
    let color = vec4<f32>(texel.rgb * input.color.rgb * input.light, 1.0);
    return apply_fog(color, input.composition_position, input.view_index);
}

@fragment
fn fs_unbounded(input: VertexOutput) -> @location(0) vec4<f32> {
    return shaded_actor(input);
}

@fragment
fn fs_half_space(input: VertexOutput) -> @location(0) vec4<f32> {
    let uniforms = stereo_uniforms.views[u32(input.view_index)];
    if (dot(uniforms.clip_plane.xyz, input.composition_position) + uniforms.clip_plane.w < 0.0) {
        discard;
    }
    return shaded_actor(input);
}
