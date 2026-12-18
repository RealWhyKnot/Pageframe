#[cfg(not(feature = "gpu"))]
use pageframe_render::VelloCpuWindowRenderer as WindowRenderer;
#[cfg(feature = "gpu")]
use pageframe_render::VelloWindowRenderer as WindowRenderer;
use pageframe_shell::{
    PageframeApplication, PageframeShellProxy, WindowConfig, create_default_event_loop,
};
use winit::dpi::LogicalSize;
use winit::window::WindowAttributes;

use super::App;
use crate::error::Error;

fn prewarm_gpu() {
    #[cfg(feature = "gpu")]
    WindowRenderer::prewarm_default();
}

fn clear_gpu_prewarm() {
    #[cfg(feature = "gpu")]
    WindowRenderer::clear_prewarm();
}

struct ClearPrewarmOnDrop;

impl Drop for ClearPrewarmOnDrop {
    fn drop(&mut self) {
        clear_gpu_prewarm();
    }
}

impl<State: 'static> App<State> {
    pub fn run(self) -> Result<(), Error> {
        prewarm_gpu();
        let _clear_prewarm = ClearPrewarmOnDrop;
        let attributes = WindowAttributes::default()
            .with_title(self.title.clone())
            .with_surface_size(LogicalSize::new(self.width, self.height));
        let page = self.build(None)?;
        let event_loop = create_default_event_loop();
        let (proxy, receiver) = PageframeShellProxy::new(event_loop.create_proxy());
        let mut application = PageframeApplication::new(proxy, receiver);
        application.add_window(WindowConfig::with_attributes(
            Box::new(page),
            WindowRenderer::new(),
            attributes,
        ));
        event_loop.run_app(Box::new(application))?;
        Ok(())
    }
}
