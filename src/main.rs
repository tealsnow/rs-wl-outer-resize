#![warn(clippy::pedantic)]
#![allow(clippy::cast_possible_wrap)]
#![allow(clippy::uninlined_format_args)]

use std::num::NonZero;

use calloop::{EventLoop, LoopSignal};
use calloop_wayland_source::WaylandSource;
use log::{debug, info, trace, warn};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell, XdgSurface,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

// Configuration for our inset and window
const MARGIN: u32 = 20;
const LOGICAL_WIDTH: u32 = 400;
const LOGICAL_HEIGHT: u32 = 400;

struct AppState {
    registry_state: RegistryState,
    compositor_state: CompositorState,
    output_state: OutputState,
    shm_state: Shm,
    xdg_shell_state: XdgShell,
    seat_state: SeatState,

    loop_signal: LoopSignal,
    window: Option<Window>,
    pool: SlotPool,

    // Input tracking
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_pos: (f64, f64),

    width: u32,
    height: u32,
}

impl AppState {
    fn draw(&mut self, _qh: &QueueHandle<Self>, window: &Window) {
        let buf_width = self.width + (MARGIN * 2);
        let buf_height = self.height + (MARGIN * 2);
        let stride = buf_width * 4;

        debug!(
            "draw: window_geometry=({}, {}, {}, {}) buffer=({}x{})",
            MARGIN, MARGIN, self.width, self.height, buf_width, buf_height
        );

        let (buffer, canvas) = self
            .pool
            .create_buffer(
                buf_width as i32,
                buf_height as i32,
                stride as i32,
                wl_shm::Format::Argb8888,
            )
            .expect("Failed to allocate SHM buffer");

        for y in 0..buf_height {
            for x in 0..buf_width {
                let pixel_index = ((y * buf_width + x) * 4) as usize;

                let is_margin =
                    x < MARGIN || x >= buf_width - MARGIN || y < MARGIN || y >= buf_height - MARGIN;

                if is_margin {
                    // Margin: Semi-transparent blue for visualization
                    canvas[pixel_index] = 100; // B
                    canvas[pixel_index + 1] = 0; // G
                    canvas[pixel_index + 2] = 0; // R
                    canvas[pixel_index + 3] = 100; // A
                } else {
                    // Logical Window: Classic Wayland Checkerboard
                    let log_x = x - MARGIN;
                    let log_y = y - MARGIN;

                    let check = ((log_x / 20) % 2) ^ ((log_y / 20) % 2);
                    let color = if check == 0 { 255 } else { 100 };

                    canvas[pixel_index] = color;
                    canvas[pixel_index + 1] = color;
                    canvas[pixel_index + 2] = color;
                    canvas[pixel_index + 3] = 255;
                }
            }
        }

        // here is the main event:
        // we tell that the geometry is the buffer size (width and height) less MARGIN*2
        // and offset by MARGIN (x and y)
        window.xdg_surface().set_window_geometry(
            MARGIN as i32,
            MARGIN as i32,
            self.width as i32,
            self.height as i32,
        );

        let wl_surface = window.wl_surface();
        buffer
            .attach_to(wl_surface)
            .expect("Failed to attach buffer");
        wl_surface.damage_buffer(0, 0, buf_width as i32, buf_height as i32);
        wl_surface.commit();
    }
}

// Helper to calculate which edge was clicked based on the pointer coordinates
fn determine_resize_edge(x: f64, y: f64, width: u32, height: u32, margin: f64) -> ResizeEdge {
    let buf_w = f64::from(width) + margin * 2.0;
    let buf_h = f64::from(height) + margin * 2.0;

    let is_left = x < margin;
    let is_right = x > buf_w - margin;
    let is_top = y < margin;
    let is_bottom = y > buf_h - margin;

    let edge = if is_top && is_left {
        ResizeEdge::TopLeft
    } else if is_top && is_right {
        ResizeEdge::TopRight
    } else if is_bottom && is_left {
        ResizeEdge::BottomLeft
    } else if is_bottom && is_right {
        ResizeEdge::BottomRight
    } else if is_top {
        ResizeEdge::Top
    } else if is_bottom {
        ResizeEdge::Bottom
    } else if is_left {
        ResizeEdge::Left
    } else if is_right {
        ResizeEdge::Right
    } else {
        ResizeEdge::None
    };

    trace!(
        "determine_resize_edge: pos=({:.1}, {:.1}) buf=({:.0}x{:.0}) edge={:?}",
        x, y, buf_w, buf_h, edge
    );

    edge
}

// --- Delegate Implementations ---

impl WindowHandler for AppState {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.loop_signal.stop();
    }

    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        serial: u32,
    ) {
        let new_w = configure.new_size.0.map_or(LOGICAL_WIDTH, NonZero::get);
        let new_h = configure.new_size.1.map_or(LOGICAL_HEIGHT, NonZero::get);

        if new_w != self.width || new_h != self.height {
            info!(
                "configure: size changed to {}x{} (serial {})",
                new_w, new_h, serial
            );
        }

        self.width = new_w;
        self.height = new_h;
        self.draw(qh, window);
    }
}

impl SeatHandler for AppState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        info!("new_seat: {:?}", seat);
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
            if self.pointer.is_some() {
                info!("new_seat: pointer obtained");
            } else {
                warn!("new_seat: failed to get pointer");
            }
        }
    }

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        info!(
            "new_capability: seat={:?} capability={:?}",
            seat, capability
        );

        // Store the seat reference when we see pointer capability.
        // new_seat is NOT called for seats discovered during initial
        // registry_queue_init, so we must capture the seat here.
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            info!("new_capability: seat stored");
        }

        if capability == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
            if self.pointer.is_some() {
                info!("new_capability: pointer obtained");
            } else {
                warn!("new_capability: failed to get pointer");
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        info!("remove_capability: capability={:?}", capability);
        if capability == Capability::Pointer
            && let Some(pointer) = self.pointer.take()
        {
            info!("remove_capability: releasing pointer");
            pointer.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        info!("remove_seat: {:?}", seat);
        if Some(seat) == self.seat {
            self.seat = None;
            self.pointer = None;
        }
    }
}

const LEFT_MOUSE_BUTTON: u32 = 272;

impl PointerHandler for AppState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            self.pointer_pos = event.position;

            match event.kind {
                PointerEventKind::Enter { .. } => {
                    debug!("pointer_enter: pos={:?}", event.position);
                }
                PointerEventKind::Leave { .. } => {
                    debug!("pointer_leave");
                }
                PointerEventKind::Motion { .. } => {
                    trace!("pointer_motion: pos={:?}", event.position);
                }
                PointerEventKind::Press { button, serial, .. } => {
                    debug!(
                        "pointer_press: button={} serial={} pos={:?}",
                        button, serial, event.position
                    );

                    if button == LEFT_MOUSE_BUTTON {
                        let (x, y) = self.pointer_pos;
                        let edge =
                            determine_resize_edge(x, y, self.width, self.height, f64::from(MARGIN));

                        debug!(
                            "resize check: pos=({:.1}, {:.1}) width={} height={} -> edge={:?}",
                            x, y, self.width, self.height, edge
                        );

                        if edge != ResizeEdge::None {
                            if let (Some(window), Some(seat)) = (&self.window, &self.seat) {
                                info!(
                                    "sending xdg_toplevel.resize(seat={:?}, serial={}, edge={:?})",
                                    seat, serial, edge
                                );
                                window.xdg_toplevel().resize(seat, serial, edge);
                            } else {
                                warn!(
                                    "resize skipped: window={} seat={}",
                                    self.window.is_some(),
                                    self.seat.is_some()
                                );
                            }
                        } else {
                            // The pointer was not on the edge but in bounds. We can offset it depending on how the toolkit wants to handle it:

                            let offset_x = x - f64::from(MARGIN);
                            let offset_y = y - f64::from(MARGIN);

                            info!(
                                "click in bounds corrected: pos=({:.1}, {:.1})",
                                offset_x, offset_y
                            );
                        }
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    trace!("pointer_release: button={}", button);
                }
                PointerEventKind::Axis { .. } => {}
            }
        }
    }
}

impl ProvidesRegistryState for AppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl CompositorHandler for AppState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _qh: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for AppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for AppState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm_state
    }
}

delegate_compositor!(AppState);
delegate_output!(AppState);
delegate_registry!(AppState);
delegate_shm!(AppState);
delegate_xdg_shell!(AppState);
delegate_xdg_window!(AppState);
delegate_seat!(AppState);
delegate_pointer!(AppState);

fn main() {
    env_logger::builder()
        .filter_level(log::LevelFilter::Debug)
        .parse_default_env()
        .init();
    info!("Starting Wayland outer resize inset demo");

    let conn = Connection::connect_to_env().expect("Failed to connect to Wayland.");
    let (globals, event_queue) =
        registry_queue_init(&conn).expect("Failed to initialize registry queue");
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<AppState> = EventLoop::try_new().unwrap();
    let loop_signal = event_loop.get_signal();

    let registry_state = RegistryState::new(&globals);
    let compositor_state =
        CompositorState::bind(&globals, &qh).expect("wl_compositor not available");
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let shm_state = Shm::bind(&globals, &qh).expect("wl_shm not available");
    let xdg_shell_state = XdgShell::bind(&globals, &qh).expect("xdg_shell not available");

    let pool = SlotPool::new(
        ((LOGICAL_WIDTH + MARGIN * 2) * (LOGICAL_HEIGHT + MARGIN * 2) * 4) as usize,
        &shm_state,
    )
    .expect("Failed to create SHM pool");

    let mut state = AppState {
        registry_state,
        compositor_state,
        output_state,
        shm_state,
        xdg_shell_state,
        seat_state,
        loop_signal,
        window: None,
        pool,
        seat: None,
        pointer: None,
        pointer_pos: (0.0, 0.0),
        width: LOGICAL_WIDTH,
        height: LOGICAL_HEIGHT,
    };

    let surface = state.compositor_state.create_surface(&qh);
    let window = state
        .xdg_shell_state
        .create_window(surface, WindowDecorations::None, &qh);

    window.set_title("SCTK Interactive Inset Demo");
    window.commit();

    info!("Window created and committed, entering event loop");
    state.window = Some(window);

    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .unwrap();

    println!("Starting Wayland client. Borders are now interactive.");
    event_loop.run(None, &mut state, |_| {}).unwrap();
}
