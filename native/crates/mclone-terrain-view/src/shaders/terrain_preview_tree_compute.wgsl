struct TreeInstance {
    base_height: vec4<f32>,
    crown_family: vec4<f32>,
    panel_rank: vec4<f32>,
};

struct TreeComputeParams {
    view_projection: mat4x4<f32>,
    view_projection_right: mat4x4<f32>,
    origin_max_distance_views: vec4<f32>,
    camera_position: vec4<f32>,
    camera_position_right: vec4<f32>,
    inner_bounds: vec4<f32>,
    source_count_output_indirect: vec4<u32>,
};

struct DrawIndirectArgs {
    vertex_count: u32,
    instance_count: atomic<u32>,
    first_vertex: u32,
    first_instance: u32,
};

@group(0) @binding(0)
var<uniform> params: TreeComputeParams;

@group(0) @binding(1)
var<storage, read> source_instances: array<TreeInstance>;

@group(0) @binding(2)
var<storage, read_write> output_instances: array<TreeInstance>;

@group(0) @binding(3)
var<storage, read_write> indirect_args: array<DrawIndirectArgs>;

fn tree_bounds(instance: TreeInstance) -> array<vec3<f32>, 2> {
    let family = u32(round(instance.crown_family.z));
    let crown_offset = select(0.0, 1.8, family == 3u);
    let horizontal_radius = max(instance.crown_family.x + crown_offset, 0.75);
    let minimum = vec3<f32>(
        instance.base_height.x - horizontal_radius,
        instance.base_height.y,
        instance.base_height.z - horizontal_radius,
    );
    let maximum = vec3<f32>(
        instance.base_height.x + horizontal_radius,
        instance.base_height.y
            + instance.base_height.w
            + max(instance.crown_family.y, 1.25),
        instance.base_height.z + horizontal_radius,
    );
    return array<vec3<f32>, 2>(minimum, maximum);
}

fn bounds_inside_inner_hole(bounds: array<vec3<f32>, 2>) -> bool {
    return params.inner_bounds.z > params.inner_bounds.x
        && params.inner_bounds.w > params.inner_bounds.y
        && bounds[0].x >= params.inner_bounds.x
        && bounds[1].x < params.inner_bounds.z
        && bounds[0].z >= params.inner_bounds.y
        && bounds[1].z < params.inner_bounds.w;
}

fn bounds_within_distance(
    bounds: array<vec3<f32>, 2>,
    camera: vec3<f32>,
) -> bool {
    let maximum_distance = params.origin_max_distance_views.z;
    if maximum_distance <= 0.0 {
        return true;
    }
    let nearest = clamp(camera.xz, bounds[0].xz, bounds[1].xz);
    return distance(camera.xz, nearest) <= maximum_distance;
}

fn bounds_intersect_view(
    bounds: array<vec3<f32>, 2>,
    view_projection: mat4x4<f32>,
) -> bool {
    var all_left = true;
    var all_right = true;
    var all_bottom = true;
    var all_top = true;
    var all_near = true;
    var all_far = true;
    for (var corner_index = 0u; corner_index < 8u; corner_index += 1u) {
        let world = vec3<f32>(
            select(bounds[0].x, bounds[1].x, (corner_index & 1u) != 0u),
            select(bounds[0].y, bounds[1].y, (corner_index & 2u) != 0u),
            select(bounds[0].z, bounds[1].z, (corner_index & 4u) != 0u),
        );
        let relative = vec3<f32>(
            world.x - params.origin_max_distance_views.x,
            world.y,
            world.z - params.origin_max_distance_views.y,
        );
        let clip = view_projection * vec4<f32>(relative, 1.0);
        all_left = all_left && clip.x < -clip.w;
        all_right = all_right && clip.x > clip.w;
        all_bottom = all_bottom && clip.y < -clip.w;
        all_top = all_top && clip.y > clip.w;
        all_near = all_near && clip.z < 0.0;
        all_far = all_far && clip.z > clip.w;
    }
    return !(all_left || all_right || all_bottom || all_top || all_near || all_far);
}

@compute @workgroup_size(64)
fn compute_main(@builtin(global_invocation_id) invocation: vec3<u32>) {
    let local_index = invocation.x;
    let instance_count = params.source_count_output_indirect.y;
    if local_index >= instance_count {
        return;
    }
    let source_index = params.source_count_output_indirect.x + local_index;
    var instance = source_instances[source_index];
    let bounds = tree_bounds(instance);
    if bounds_inside_inner_hole(bounds) {
        return;
    }

    var view_mask = 0u;
    if bounds_within_distance(bounds, params.camera_position.xyz)
        && bounds_intersect_view(bounds, params.view_projection) {
        view_mask |= 1u;
    }
    if params.origin_max_distance_views.w > 1.5
        && bounds_within_distance(bounds, params.camera_position_right.xyz)
        && bounds_intersect_view(bounds, params.view_projection_right) {
        view_mask |= 2u;
    }
    if view_mask == 0u {
        return;
    }

    let indirect_index = params.source_count_output_indirect.w;
    let compact_index = atomicAdd(&indirect_args[indirect_index].instance_count, 1u);
    if compact_index >= instance_count {
        return;
    }
    instance.panel_rank.z = f32(view_mask);
    output_instances[params.source_count_output_indirect.z + compact_index] = instance;
}
