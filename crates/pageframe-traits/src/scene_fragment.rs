use kurbo::Affine;
use pageframe_render::PaintScene;

pub use pageframe_render::{RetainedFragment, replay_scene_ref};

#[must_use]
pub fn scene_supports_retained_fragments<SceneType: PaintScene>(scene: &SceneType) -> bool {
    scene.supports_retained_fragments()
}

pub fn submit_retained_fragment(
    scene: &mut impl PaintScene,
    fragment: &RetainedFragment,
    transform: Affine,
) {
    scene.draw_retained_fragment(fragment, transform);
}
