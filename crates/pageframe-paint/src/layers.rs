use kurbo::{Affine, Shape};
use pageframe_render::{Filter, PaintScene};
use peniko::{BlendMode, Fill};
use std::{cell::Cell, sync::Arc};

const PROJECTION_LAYER_BUDGET: u32 = 1024;

#[derive(Default)]
pub(crate) struct LayerManager {
    layers_used: Cell<u32>,
}

impl LayerManager {
    #[expect(
        clippy::too_many_arguments,
        reason = "matches pageframe_render PaintScene::push_layer parameters across crate callers"
    )]
    pub(crate) fn maybe_with_layer<S: PaintScene, F: FnOnce(&mut S)>(
        &self,
        scene: &mut S,
        condition: bool,
        blend_mode: BlendMode,
        opacity: f32,
        transform: Affine,
        shape: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
        paint_layer: F,
    ) {
        let layer_used = self.maybe_push_layer(
            scene,
            condition,
            blend_mode,
            opacity,
            transform,
            shape,
            filter,
            backdrop_filter,
        );
        paint_layer(scene);
        Self::maybe_pop_layer(scene, layer_used);
    }

    pub(crate) fn maybe_with_clip_layer<S: PaintScene, F: FnOnce(&mut S)>(
        &self,
        scene: &mut S,
        condition: bool,
        fill: Fill,
        transform: Affine,
        shape: &impl Shape,
        paint: F,
    ) {
        if condition {
            scene.push_clip_layer(fill, transform, shape);
            self.take(1);
        }
        paint(scene);
        Self::maybe_pop_layer(scene, condition);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "matches pageframe_render PaintScene::push_layer parameters across crate callers"
    )]
    pub(crate) fn maybe_push_layer(
        &self,
        scene: &mut impl PaintScene,
        condition: bool,
        blend_mode: BlendMode,
        opacity: f32,
        transform: Affine,
        shape: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) -> bool {
        if !condition {
            return false;
        }

        if blend_mode == BlendMode::default()
            && opacity.to_bits() == 1.0_f32.to_bits()
            && filter.is_none()
            && backdrop_filter.is_none()
        {
            scene.push_clip_layer(Fill::NonZero, transform, shape);
        } else {
            scene.push_layer(
                Fill::NonZero,
                blend_mode,
                opacity,
                transform,
                shape,
                filter,
                backdrop_filter,
            );
        }

        self.take(1);

        true
    }

    pub(crate) fn layers_left(&self) -> u32 {
        PROJECTION_LAYER_BUDGET.saturating_sub(self.layers_used.get())
    }

    pub(crate) fn layers_used(&self) -> u32 {
        self.layers_used.get()
    }

    pub(crate) fn restore(&self, used: u32) {
        self.layers_used.set(used);
    }

    pub(crate) fn count_layers(&self, paint: impl FnOnce()) -> u32 {
        let used = self.layers_used.get();
        paint();
        self.layers_used.replace(used) - used
    }

    pub(crate) fn take(&self, count: u32) {
        self.layers_used.update(|used| used + count);
    }

    pub(crate) fn maybe_pop_layer(scene: &mut impl PaintScene, condition: bool) {
        if condition {
            scene.pop_layer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Rect;
    use pageframe_render::{Scene, recording::RenderCommand};
    use peniko::{Compose, Mix};

    #[test]
    fn blend_layers_are_not_replaced_by_clips() {
        for blend in [
            Mix::Multiply.into(),
            BlendMode::new(Mix::Normal, Compose::PlusLighter),
        ] {
            let manager = LayerManager::default();
            let mut scene = Scene::new();
            manager.maybe_with_layer(
                &mut scene,
                true,
                blend,
                1.0,
                Affine::IDENTITY,
                &Rect::ZERO,
                None,
                None,
                |_| {},
            );
            assert!(
                matches!(&scene.commands[0], RenderCommand::PushLayer(layer) if layer.blend == blend)
            );
            assert!(matches!(scene.commands[1], RenderCommand::PopLayer));
        }
    }

    #[test]
    fn normal_layers_clip_unless_isolation_is_forced() {
        for (opacity, isolated) in [(1.0, false), (1.0 - f32::EPSILON, true)] {
            let manager = LayerManager::default();
            let mut scene = Scene::new();
            manager.maybe_with_layer(
                &mut scene,
                true,
                BlendMode::default(),
                opacity,
                Affine::IDENTITY,
                &Rect::ZERO,
                None,
                None,
                |_| {},
            );
            assert_eq!(
                matches!(scene.commands[0], RenderCommand::PushLayer(_)),
                isolated
            );
            assert!(matches!(scene.commands[1], RenderCommand::PopLayer));
        }
    }

    #[test]
    fn only_disabled_layers_are_skipped() {
        let manager = LayerManager::default();
        manager.take(PROJECTION_LAYER_BUDGET * 2);
        for (condition, commands) in [(false, 0), (true, 2)] {
            let mut scene = Scene::new();
            manager.maybe_with_layer(
                &mut scene,
                condition,
                Mix::Multiply.into(),
                1.0,
                Affine::IDENTITY,
                &Rect::ZERO,
                None,
                None,
                |_| {},
            );
            manager.maybe_with_clip_layer(
                &mut scene,
                condition,
                Fill::NonZero,
                Affine::IDENTITY,
                &Rect::ZERO,
                |_| {},
            );
            assert_eq!(scene.commands.len(), commands * 2);
        }
        assert_eq!(manager.layers_left(), 0);
    }
}
