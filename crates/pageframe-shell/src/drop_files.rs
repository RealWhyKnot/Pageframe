use crate::View;
use pageframe_render::WindowRenderer;
use pageframe_traits::{NodeId, events::UiEvent};
use std::{collections::HashMap, time::Duration};
use web_time::Instant;
use winit::{
    data_transfer::{DataTransferId, TypeHint},
    dpi::PhysicalPosition,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, AsyncRequestSerial, DndAction},
    window::WindowId,
};

#[derive(Clone, Copy)]
struct Target {
    position: PhysicalPosition<f64>,
    window: WindowId,
    document: usize,
    input: NodeId,
}
impl Target {
    fn at<R: WindowRenderer + 'static>(
        view: &View<R>,
        position: PhysicalPosition<f64>,
    ) -> Option<Self> {
        let point = view.pointer_coords(position);
        let doc = view.doc.inner();
        let input = doc.file_drop_target(point.page_x, point.page_y)?;
        Some(Self {
            position,
            window: view.window_id(),
            document: doc.id(),
            input,
        })
    }
    fn current<R: WindowRenderer + 'static>(self, view: &View<R>) -> bool {
        Self::at(view, self.position)
            .is_some_and(|now| now.document == self.document && now.input == self.input)
    }
}

struct Pending {
    target: Target,
    transfer: DataTransferId,
    expires: Instant,
}
#[derive(Default)]
pub(crate) struct FileDrops {
    active: HashMap<WindowId, (DataTransferId, Option<Target>)>,
    pending: HashMap<AsyncRequestSerial, Pending>,
}
impl FileDrops {
    pub(crate) fn expire(&mut self, now: Instant) -> Option<Instant> {
        self.pending.retain(|_, request| request.expires > now);
        self.pending.values().map(|request| request.expires).min()
    }
    pub(crate) fn close(&mut self, window: WindowId) {
        self.active.remove(&window);
        self.pending
            .retain(|_, request| request.target.window != window);
    }
    fn position<R: WindowRenderer + 'static>(
        &mut self,
        el: &dyn ActiveEventLoop,
        view: &View<R>,
        id: DataTransferId,
        position: Option<PhysicalPosition<f64>>,
    ) {
        let Some((active, hit)) = self.active.get_mut(&view.window_id()) else {
            return;
        };
        if *active != id {
            return;
        }
        let target = position.and_then(|point| Target::at(view, point));
        if hit.is_some() != target.is_some() {
            let actions: &[DndAction] = if target.is_some() {
                &[DndAction::Copy]
            } else {
                &[]
            };
            if el.set_valid_dnd_actions(id, actions).is_err() {
                *hit = None;
                return;
            }
        }
        *hit = target;
    }
    pub(crate) fn handle<R: WindowRenderer + 'static>(
        &mut self,
        el: &dyn ActiveEventLoop,
        windows: &mut HashMap<WindowId, View<R>>,
        window: WindowId,
        event: &WindowEvent,
    ) -> Option<WindowId> {
        match event {
            WindowEvent::DragEntered { id, position } => {
                self.active.remove(&window);
                if el
                    .data_transfer(*id)
                    .is_ok_and(|offer| offer.has_type(&TypeHint::UriList))
                {
                    self.active.insert(window, (*id, None));
                    self.position(el, windows.get(&window)?, *id, *position);
                }
            }
            WindowEvent::DragPosition { id, position, .. } => {
                self.position(el, windows.get(&window)?, *id, Some(*position));
            }
            WindowEvent::DragLeft { id } => {
                if self
                    .active
                    .get(&window)
                    .is_some_and(|(active, _)| active == id)
                {
                    self.active.remove(&window);
                }
            }
            WindowEvent::DragDropped { id, .. } => {
                let (active, target) = self.active.remove(&window)?;
                let target = target?;
                if active == *id
                    && target.current(windows.get(&window)?)
                    && let Ok(serial) = el.fetch_data_transfer(*id, &TypeHint::UriList)
                {
                    self.pending.insert(
                        serial,
                        Pending {
                            target,
                            transfer: *id,
                            expires: Instant::now() + Duration::from_secs(30),
                        },
                    );
                }
            }
            WindowEvent::DataTransferReceived { id, serial, value } => {
                let pending = self.pending.get(serial)?;
                if pending.transfer != *id {
                    return None;
                }
                let result = value.try_as_uris();
                if result
                    .as_ref()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
                {
                    return None;
                }
                let Pending {
                    target, expires, ..
                } = self.pending.remove(serial)?;
                let view = windows.get_mut(&target.window)?;
                if Instant::now() < expires
                    && target.current(view)
                    && let Ok(uris) = result
                    && !uris.is_empty()
                {
                    view.doc.handle_ui_event(UiEvent::DropFiles {
                        target: target.input,
                        uris,
                    });
                    view.request_redraw();
                    return Some(target.window);
                }
            }
            _ => {}
        }
        None
    }
}
