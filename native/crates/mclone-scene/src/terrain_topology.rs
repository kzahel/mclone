use mclone_app_runtime::frame_pipeline_accounting::FramePipelineBudgetSignal;
use mclone_app_runtime::startup_args::{
    TerrainLodSettings, TerrainLodTopologyAdaptation, TerrainLodTopologyCurve,
};

const TOPOLOGY_EWMA_ALPHA: f64 = 0.125;
const TOPOLOGY_DEGRADE_HEADROOM_MS: f64 = 0.5;
const TOPOLOGY_RECOVER_HEADROOM_MS: f64 = 2.0;
const TOPOLOGY_DEGRADE_FRAMES: u32 = 8;
const TOPOLOGY_RECOVER_FRAMES: u32 = 360;
const TOPOLOGY_COOLDOWN_FRAMES: u32 = 180;
const TARGET_PERIOD_CHANGE_EPSILON_MS: f64 = 0.01;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SceneTerrainTopologyTier {
    #[default]
    Quality,
    Balanced,
    Performance,
    Explicit,
}

impl SceneTerrainTopologyTier {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Explicit => "explicit",
        }
    }

    const fn from_curve(curve: TerrainLodTopologyCurve) -> Self {
        match curve {
            TerrainLodTopologyCurve::Quality => Self::Quality,
            TerrainLodTopologyCurve::Balanced => Self::Balanced,
            TerrainLodTopologyCurve::Performance => Self::Performance,
            TerrainLodTopologyCurve::Explicit { .. } => Self::Explicit,
        }
    }

    const fn curve(self) -> Option<TerrainLodTopologyCurve> {
        match self {
            Self::Quality => Some(TerrainLodTopologyCurve::Quality),
            Self::Balanced => Some(TerrainLodTopologyCurve::Balanced),
            Self::Performance => Some(TerrainLodTopologyCurve::Performance),
            Self::Explicit => None,
        }
    }

    const fn preset_index(self) -> Option<u8> {
        match self {
            Self::Quality => Some(0),
            Self::Balanced => Some(1),
            Self::Performance => Some(2),
            Self::Explicit => None,
        }
    }

    const fn from_preset_index(index: u8) -> Self {
        match index {
            0 => Self::Quality,
            1 => Self::Balanced,
            _ => Self::Performance,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SceneTerrainTopologyAdaptationDiagnostics {
    pub enabled: bool,
    pub requested_upper_tier: SceneTerrainTopologyTier,
    pub active_tier: SceneTerrainTopologyTier,
    pub transition_count: u64,
    pub cooldown_frames: u32,
    pub overload_streak: u32,
    pub recovery_streak: u32,
    pub smoothed_app_work_micros: u32,
    pub target_period_micros: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct TerrainTopologyController {
    enabled: bool,
    upper_tier: SceneTerrainTopologyTier,
    active_tier: SceneTerrainTopologyTier,
    transition_count: u64,
    cooldown_frames: u32,
    overload_streak: u32,
    recovery_streak: u32,
    smoothed_app_work_ms: Option<f64>,
    target_period_ms: Option<f64>,
    last_frame_index: Option<u64>,
}

impl TerrainTopologyController {
    pub(crate) fn new(lod: TerrainLodSettings) -> Self {
        let upper_tier = SceneTerrainTopologyTier::from_curve(lod.topology);
        Self {
            enabled: lod.topology_adaptation == TerrainLodTopologyAdaptation::Auto,
            upper_tier,
            active_tier: upper_tier,
            transition_count: 0,
            cooldown_frames: 0,
            overload_streak: 0,
            recovery_streak: 0,
            smoothed_app_work_ms: None,
            target_period_ms: None,
            last_frame_index: None,
        }
    }

    pub(crate) fn observe(
        &mut self,
        signal: FramePipelineBudgetSignal,
        target_period_ms: Option<f64>,
    ) -> Option<TerrainLodTopologyCurve> {
        if !self.enabled {
            return None;
        }
        let Some(target_period_ms) = finite_positive(target_period_ms) else {
            self.reset_timing();
            return None;
        };
        if self
            .last_frame_index
            .is_some_and(|last| signal.frame_index <= last)
        {
            return None;
        }
        self.last_frame_index = Some(signal.frame_index);
        if self.target_period_ms.is_some_and(|previous| {
            (previous - target_period_ms).abs() > TARGET_PERIOD_CHANGE_EPSILON_MS
        }) {
            self.reset_timing();
            self.last_frame_index = Some(signal.frame_index);
        }
        self.target_period_ms = Some(target_period_ms);

        let Some(app_work_ms) = finite_nonnegative(signal.app_work_ms) else {
            self.reset_streaks();
            return None;
        };
        let smoothed = self.smoothed_app_work_ms.map_or(app_work_ms, |previous| {
            previous + TOPOLOGY_EWMA_ALPHA * (app_work_ms - previous)
        });
        self.smoothed_app_work_ms = Some(smoothed);

        if self.cooldown_frames > 0 {
            self.cooldown_frames -= 1;
            self.reset_streaks();
            return None;
        }

        let degrade_threshold = (target_period_ms - TOPOLOGY_DEGRADE_HEADROOM_MS).max(0.0);
        let recover_threshold = (target_period_ms - TOPOLOGY_RECOVER_HEADROOM_MS).max(0.0);
        if smoothed > degrade_threshold {
            self.overload_streak = self.overload_streak.saturating_add(1);
            self.recovery_streak = 0;
            if self.overload_streak >= TOPOLOGY_DEGRADE_FRAMES {
                return self.transition_toward_performance();
            }
        } else if smoothed < recover_threshold {
            self.recovery_streak = self.recovery_streak.saturating_add(1);
            self.overload_streak = 0;
            if self.recovery_streak >= TOPOLOGY_RECOVER_FRAMES {
                return self.transition_toward_quality();
            }
        } else {
            self.reset_streaks();
        }
        None
    }

    pub(crate) fn pause_for_preparation(&mut self) {
        self.reset_streaks();
    }

    pub(crate) fn reset_timing(&mut self) {
        self.cooldown_frames = 0;
        self.reset_streaks();
        self.smoothed_app_work_ms = None;
        self.target_period_ms = None;
        self.last_frame_index = None;
    }

    pub(crate) fn reject_transition(&mut self, previous_tier: SceneTerrainTopologyTier) {
        self.active_tier = previous_tier;
        self.transition_count = self.transition_count.saturating_sub(1);
        self.reset_timing();
    }

    pub(crate) fn diagnostics(&self) -> SceneTerrainTopologyAdaptationDiagnostics {
        SceneTerrainTopologyAdaptationDiagnostics {
            enabled: self.enabled,
            requested_upper_tier: self.upper_tier,
            active_tier: self.active_tier,
            transition_count: self.transition_count,
            cooldown_frames: self.cooldown_frames,
            overload_streak: self.overload_streak,
            recovery_streak: self.recovery_streak,
            smoothed_app_work_micros: millis_to_micros(self.smoothed_app_work_ms),
            target_period_micros: millis_to_micros(self.target_period_ms),
        }
    }

    fn transition_toward_performance(&mut self) -> Option<TerrainLodTopologyCurve> {
        let active = self.active_tier.preset_index()?;
        if active >= 2 {
            self.reset_streaks();
            return None;
        }
        self.apply_transition(SceneTerrainTopologyTier::from_preset_index(active + 1))
    }

    fn transition_toward_quality(&mut self) -> Option<TerrainLodTopologyCurve> {
        let active = self.active_tier.preset_index()?;
        let upper = self.upper_tier.preset_index()?;
        if active <= upper {
            self.reset_streaks();
            return None;
        }
        self.apply_transition(SceneTerrainTopologyTier::from_preset_index(active - 1))
    }

    fn apply_transition(
        &mut self,
        tier: SceneTerrainTopologyTier,
    ) -> Option<TerrainLodTopologyCurve> {
        self.active_tier = tier;
        self.transition_count = self.transition_count.saturating_add(1);
        self.cooldown_frames = TOPOLOGY_COOLDOWN_FRAMES;
        self.reset_streaks();
        self.smoothed_app_work_ms = None;
        tier.curve()
    }

    fn reset_streaks(&mut self) {
        self.overload_streak = 0;
        self.recovery_streak = 0;
    }
}

fn finite_positive(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

fn finite_nonnegative(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn millis_to_micros(value: Option<f64>) -> u32 {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| (value * 1_000.0).round().clamp(0.0, f64::from(u32::MAX)) as u32)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERIOD_MS: f64 = 1_000.0 / 72.0;

    fn auto_lod(curve: TerrainLodTopologyCurve) -> TerrainLodSettings {
        TerrainLodSettings {
            topology: curve,
            topology_adaptation: TerrainLodTopologyAdaptation::Auto,
            ..TerrainLodSettings::default()
        }
    }

    fn signal(frame_index: u64, app_work_ms: f64) -> FramePipelineBudgetSignal {
        FramePipelineBudgetSignal {
            frame_index,
            frame_wall_ms: PERIOD_MS,
            app_work_ms,
            headroom_ms: Some(PERIOD_MS - app_work_ms),
            ..FramePipelineBudgetSignal::default()
        }
    }

    fn observe_frames(
        controller: &mut TerrainTopologyController,
        next_frame: &mut u64,
        count: u32,
        app_work_ms: f64,
    ) -> Vec<TerrainLodTopologyCurve> {
        let mut transitions = Vec::new();
        for _ in 0..count {
            *next_frame += 1;
            if let Some(curve) =
                controller.observe(signal(*next_frame, app_work_ms), Some(PERIOD_MS))
            {
                transitions.push(curve);
            }
        }
        transitions
    }

    #[test]
    fn fixed_mode_never_changes_topology() {
        let mut controller = TerrainTopologyController::new(TerrainLodSettings::default());
        let mut frame = 0;
        assert!(observe_frames(&mut controller, &mut frame, 2_000, PERIOD_MS).is_empty());
        assert_eq!(
            controller.diagnostics().active_tier,
            SceneTerrainTopologyTier::Quality
        );
    }

    #[test]
    fn sustained_pressure_degrades_one_tier_then_obeys_cooldown() {
        let mut controller =
            TerrainTopologyController::new(auto_lod(TerrainLodTopologyCurve::Quality));
        let mut frame = 0;
        assert_eq!(
            observe_frames(
                &mut controller,
                &mut frame,
                TOPOLOGY_DEGRADE_FRAMES,
                PERIOD_MS,
            ),
            [TerrainLodTopologyCurve::Balanced]
        );
        assert!(
            observe_frames(
                &mut controller,
                &mut frame,
                TOPOLOGY_COOLDOWN_FRAMES,
                PERIOD_MS,
            )
            .is_empty()
        );
        assert_eq!(
            observe_frames(
                &mut controller,
                &mut frame,
                TOPOLOGY_DEGRADE_FRAMES,
                PERIOD_MS,
            ),
            [TerrainLodTopologyCurve::Performance]
        );
    }

    #[test]
    fn recovery_is_slow_and_stops_at_the_requested_upper_tier() {
        let mut controller =
            TerrainTopologyController::new(auto_lod(TerrainLodTopologyCurve::Balanced));
        let mut frame = 0;
        observe_frames(
            &mut controller,
            &mut frame,
            TOPOLOGY_DEGRADE_FRAMES,
            PERIOD_MS,
        );
        assert_eq!(
            controller.diagnostics().active_tier,
            SceneTerrainTopologyTier::Performance
        );
        observe_frames(
            &mut controller,
            &mut frame,
            TOPOLOGY_COOLDOWN_FRAMES,
            PERIOD_MS - 3.0,
        );
        assert!(
            observe_frames(
                &mut controller,
                &mut frame,
                TOPOLOGY_RECOVER_FRAMES - 1,
                PERIOD_MS - 3.0,
            )
            .is_empty()
        );
        assert_eq!(
            observe_frames(&mut controller, &mut frame, 1, PERIOD_MS - 3.0,),
            [TerrainLodTopologyCurve::Balanced]
        );
        observe_frames(
            &mut controller,
            &mut frame,
            TOPOLOGY_COOLDOWN_FRAMES + TOPOLOGY_RECOVER_FRAMES,
            PERIOD_MS - 3.0,
        );
        assert_eq!(
            controller.diagnostics().active_tier,
            SceneTerrainTopologyTier::Balanced
        );
    }

    #[test]
    fn alternating_margin_noise_cannot_accumulate_a_transition() {
        let mut controller =
            TerrainTopologyController::new(auto_lod(TerrainLodTopologyCurve::Quality));
        for frame in 1..=1_000 {
            let app_work_ms = if frame % 2 == 0 {
                PERIOD_MS
            } else {
                PERIOD_MS - 1.0
            };
            assert_eq!(
                controller.observe(signal(frame, app_work_ms), Some(PERIOD_MS)),
                None
            );
        }
        assert_eq!(controller.diagnostics().transition_count, 0);
    }

    #[test]
    fn display_period_change_resets_history_without_changing_active_tier() {
        let mut controller =
            TerrainTopologyController::new(auto_lod(TerrainLodTopologyCurve::Quality));
        for frame in 1..TOPOLOGY_DEGRADE_FRAMES {
            controller.observe(signal(u64::from(frame), PERIOD_MS), Some(PERIOD_MS));
        }
        assert!(controller.diagnostics().overload_streak > 0);
        controller.observe(
            signal(u64::from(TOPOLOGY_DEGRADE_FRAMES), PERIOD_MS),
            Some(1_000.0 / 90.0),
        );
        let diagnostics = controller.diagnostics();
        assert_eq!(diagnostics.active_tier, SceneTerrainTopologyTier::Quality);
        assert_eq!(diagnostics.overload_streak, 1);
        assert_eq!(diagnostics.transition_count, 0);
    }
}
