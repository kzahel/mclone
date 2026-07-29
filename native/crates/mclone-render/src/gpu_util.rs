pub(crate) fn optional_gpu_features(
    adapter_features: wgpu::Features,
    gpu_timestamps_enabled: bool,
) -> wgpu::Features {
    let mut features = wgpu::Features::empty();
    if gpu_timestamps_enabled && adapter_features.contains(wgpu::Features::TIMESTAMP_QUERY) {
        features |= wgpu::Features::TIMESTAMP_QUERY;
    }
    if adapter_features.contains(wgpu::Features::MULTIVIEW) {
        features |= wgpu::Features::MULTIVIEW;
    }
    if adapter_features.contains(wgpu::Features::MULTI_DRAW_INDIRECT) {
        features |= wgpu::Features::MULTI_DRAW_INDIRECT;
    }
    features
}

pub(crate) fn native_backends() -> wgpu::Backends {
    if let Some(backends) = wgpu::Backends::from_env() {
        return backends;
    }

    #[cfg(target_os = "windows")]
    {
        wgpu::Backends::DX12
    }

    #[cfg(target_vendor = "apple")]
    {
        wgpu::Backends::METAL
    }

    #[cfg(all(not(target_os = "windows"), not(target_vendor = "apple")))]
    {
        wgpu::Backends::PRIMARY
    }
}

#[cfg(test)]
mod tests {
    use super::optional_gpu_features;

    #[test]
    fn timestamp_query_feature_is_strictly_opt_in() {
        let adapter = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::MULTIVIEW;
        assert!(!optional_gpu_features(adapter, false).contains(wgpu::Features::TIMESTAMP_QUERY));
        assert!(optional_gpu_features(adapter, true).contains(wgpu::Features::TIMESTAMP_QUERY));
    }
}
