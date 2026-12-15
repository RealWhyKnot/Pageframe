use crate::View;
use pageframe_render::WindowRenderer;
use pageframe_traits::events::{PageframeDragEvent, UiEvent};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use web_time::Instant;
use winit::{
    data_transfer::{DataTransferId, TypeHint},
    dpi::PhysicalPosition,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, AsyncRequestSerial, DndAction},
    window::WindowId,
};

const MAX_DROPPED_FILES: usize = 4096;

struct Active {
    transfer: DataTransferId,
    position: Option<PhysicalPosition<f64>>,
    accepted: bool,
}

struct Pending {
    window: WindowId,
    transfer: DataTransferId,
    position: PhysicalPosition<f64>,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct FileDrops {
    active: HashMap<WindowId, Active>,
    pending: HashMap<AsyncRequestSerial, Pending>,
}

fn drag_event<R: WindowRenderer + 'static>(
    view: &View<R>,
    position: PhysicalPosition<f64>,
    files: Arc<[PathBuf]>,
) -> PageframeDragEvent {
    let mods =
        crate::convert_events::winit_modifiers_to_kbt_modifiers(view.keyboard_modifiers.state());
    PageframeDragEvent::new(view.pointer_coords(position), mods, files)
}

fn local_path(uri: &str) -> Option<PathBuf> {
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.host_str().is_some_and(|host| !host.is_empty()) {
        return None;
    }
    let path = url.to_file_path().ok()?;
    (path.is_absolute() && path.file_name().is_some()).then_some(path)
}

impl FileDrops {
    pub(crate) fn expire(&mut self, now: Instant) -> Option<Instant> {
        self.pending.retain(|_, request| request.expires > now);
        self.pending.values().map(|request| request.expires).min()
    }

    pub(crate) fn close(&mut self, window: WindowId) {
        self.active.remove(&window);
        self.pending.retain(|_, request| request.window != window);
    }

    fn hover<R: WindowRenderer + 'static>(
        &mut self,
        el: &dyn ActiveEventLoop,
        view: &mut View<R>,
        id: DataTransferId,
        position: PhysicalPosition<f64>,
    ) {
        let Some(active) = self.active.get_mut(&view.window_id()) else {
            return;
        };
        if active.transfer != id {
            return;
        }
        active.position = Some(position);
        let drag = drag_event(view, position, Arc::from([]));
        let (page_x, page_y) = (drag.page_x(), drag.page_y());
        view.doc.handle_ui_event(UiEvent::DragOver(drag));
        view.request_redraw();
        let accepted = view.doc.inner().drag_accepted(page_x, page_y);
        if accepted != active.accepted {
            let actions: &[DndAction] = if accepted { &[DndAction::Copy] } else { &[] };
            if el.set_valid_dnd_actions(id, actions).is_ok() {
                active.accepted = accepted;
            }
        }
    }

    fn leave<R: WindowRenderer + 'static>(view: &mut View<R>) {
        let position = PhysicalPosition::new(-1.0, -1.0);
        let drag = drag_event(view, position, Arc::from([]));
        view.doc.handle_ui_event(UiEvent::DragLeave(drag));
        view.request_redraw();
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
                    self.active.insert(
                        window,
                        Active {
                            transfer: *id,
                            position: *position,
                            accepted: false,
                        },
                    );
                    if let Some(position) = position {
                        self.hover(el, windows.get_mut(&window)?, *id, *position);
                    }
                }
            }
            WindowEvent::DragPosition { id, position, .. } => {
                self.hover(el, windows.get_mut(&window)?, *id, *position);
            }
            WindowEvent::DragLeft { id } => {
                if self
                    .active
                    .get(&window)
                    .is_some_and(|active| active.transfer == *id)
                {
                    self.active.remove(&window);
                    Self::leave(windows.get_mut(&window)?);
                }
            }
            WindowEvent::DragDropped { id, .. } => {
                let active = self.active.remove(&window)?;
                let position = active.position?;
                if active.transfer != *id || !active.accepted {
                    Self::leave(windows.get_mut(&window)?);
                    return None;
                }
                let Ok(serial) = el.fetch_data_transfer(*id, &TypeHint::UriList) else {
                    Self::leave(windows.get_mut(&window)?);
                    return None;
                };
                {
                    self.pending.insert(
                        serial,
                        Pending {
                            window,
                            transfer: *id,
                            position,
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
                    window,
                    position,
                    expires,
                    ..
                } = self.pending.remove(serial)?;
                let view = windows.get_mut(&window)?;
                if Instant::now() >= expires {
                    Self::leave(view);
                    return None;
                }
                let paths: Arc<[PathBuf]> = result
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|uri| local_path(uri))
                    .take(MAX_DROPPED_FILES)
                    .collect();
                let drag = drag_event(view, position, paths);
                view.doc.handle_ui_event(UiEvent::Drop(drag));
                view.request_redraw();
                return Some(window);
            }
            _ => {}
        }
        None
    }
}
