// Copyright (c) DioxusLabs and the anyrender contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use ::vello_cpu::{PixmapMut, RenderContext};
use debug_timer::debug_timer;

use super::{ImageCacheConfig, VelloCpuScenePainter};
use crate::{ImageRenderer, RenderContext as RenderTraitContext};

pub struct VelloCpuImageRenderer {
    scene: VelloCpuScenePainter,
}

impl VelloCpuImageRenderer {
    #[must_use]
    pub fn with_image_cache_config(width: u32, height: u32, config: ImageCacheConfig) -> Self {
        Self {
            scene: VelloCpuScenePainter::with_image_cache_config(
                u16::try_from(width).unwrap_or(u16::MAX),
                u16::try_from(height).unwrap_or(u16::MAX),
                config,
            ),
        }
    }

    pub fn set_glyph_caching(&mut self, enabled: bool) {
        self.scene.set_glyph_caching(enabled);
    }

    pub fn clear_image_cache(&mut self) {
        self.scene.clear_image_cache();
    }
}

impl RenderTraitContext for VelloCpuImageRenderer {}
impl ImageRenderer for VelloCpuImageRenderer {
    type ScenePainter<'scene> = VelloCpuScenePainter;

    fn new(width: u32, height: u32) -> Self {
        Self {
            scene: VelloCpuScenePainter::new(
                u16::try_from(width).unwrap_or(u16::MAX),
                u16::try_from(height).unwrap_or(u16::MAX),
            ),
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.scene.render_ctx = RenderContext::new(
            u16::try_from(width).unwrap_or(u16::MAX),
            u16::try_from(height).unwrap_or(u16::MAX),
        );
    }

    fn reset(&mut self) {
        self.scene.render_ctx.reset();
    }

    fn render<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        buffer: &mut [u8],
    ) {
        debug_timer!(timer, feature = "log_frame_times");

        draw_fn(&mut self.scene);
        timer.record_time("cmds");

        self.scene.render_ctx.flush();
        timer.record_time("flush");

        self.scene.render_ctx.render(
            PixmapMut::new(
                self.scene.render_ctx.width(),
                self.scene.render_ctx.height(),
                buffer,
            )
            .expect("output buffer length matches renderer dimensions"),
            &mut self.scene.resources,
        );
        timer.record_time("render");

        self.scene.maintain();
        timer.record_time("maintain");

        timer.print_times("vello_cpu: ");
    }

    fn render_to_vec<DrawFn: FnOnce(&mut Self::ScenePainter<'_>)>(
        &mut self,
        draw_fn: DrawFn,
        buffer: &mut Vec<u8>,
    ) {
        let width = self.scene.render_ctx.width();
        let height = self.scene.render_ctx.height();
        buffer.resize(usize::from(width) * usize::from(height) * 4, 0);
        self.render(draw_fn, buffer);
    }
}
