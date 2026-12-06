//! Service scheduled work and choose the next window wake.
use super::*;
use crate::{
    accessibility::Event,
    fullscreen,
    wheel::{Delivery, Delta, Report, Run},
};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Weak;
use winit::event::{MouseScrollDelta, TouchPhase};

pub(super) fn editor_input<D: DataSource + 'static>(
    owner: Rc<OnceCell<Weak<RefCell<App<D>>>>>,
    handled: Rc<Cell<bool>>,
) -> crate::ime::EditorHook {
    editor_input_with(
        owner,
        handled,
        exact_ink::device::d3d11::fields::enabled,
        exact_ink::device::d3d11::fields::message_hook(),
    )
}

pub(super) fn editor_input_with<D: DataSource + 'static>(
    owner: Rc<OnceCell<Weak<RefCell<App<D>>>>>,
    handled: Rc<Cell<bool>>,
    enabled: impl Fn() -> bool + 'static,
    editor: impl Fn(*const std::ffi::c_void) -> bool + 'static,
) -> crate::ime::EditorHook {
    Rc::new(move |message| {
        if enabled() && is_editor_input(message) {
            if let Some(app) = owner.get().and_then(Weak::upgrade) {
                if let Ok(mut app) = app.try_borrow_mut() {
                    app.flush_wheel_from_callback();
                }
            }
        }
        let consumed = editor(message);
        handled.set(handled.get() || consumed);
        consumed
    })
}

#[allow(unsafe_code)]
fn is_editor_input(raw: *const std::ffi::c_void) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // The Winit message hook lends this MSG until the hook returns.
    unsafe { raw.cast::<MSG>().as_ref() }.is_some_and(|message| {
        matches!(
            message.message,
            WM_KEYFIRST..=WM_KEYLAST
                | WM_IME_STARTCOMPOSITION..=WM_IME_COMPOSITION
                | WM_IME_SETCONTEXT..=WM_IME_KEYUP
                | WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_LBUTTONUP
                | WM_MOUSEMOVE
        )
    })
}

impl<D: DataSource + Default + 'static> App<D> {
    pub(super) fn service_event<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
        event: crate::accessibility::Event,
    ) {
        let _span = crate::probe::Span::new("user event", 0);
        if self.ended {
            return;
        }
        if !matches!(event, crate::accessibility::Event::ModalWake) {
            self.flush_wheel_and_sync();
        }
        if matches!(event, crate::accessibility::Event::Close) {
            self.closing = true;
            if let Some(window) = &self.window {
                self.window_event::<DEVELOPMENT>(events, window.id(), WindowEvent::CloseRequested);
            }
            return;
        }
        match event {
            crate::accessibility::Event::TrayAccess(request) => {
                return self.tray_access::<DEVELOPMENT>(events, request)
            }
            crate::accessibility::Event::DisplayChanged(display_change) => {
                let source = if display_change {
                    fullscreen::UpdateSource::DisplayChange
                } else {
                    fullscreen::UpdateSource::External
                };
                self.sync_fullscreen(None, source);
                if let Some(p) = self.presenter.as_mut() {
                    let mut prefs = p.host().runner().viewport().preferences;
                    let orientation = crate::displays::orientation();
                    if prefs.orientation != orientation {
                        prefs.orientation = orientation;
                        if let Some(error) = p.set_preferences(prefs) {
                            eprintln!("exact-windows: {error}");
                        }
                    }
                }
            }
            Event::Focus => {
                self.bring_forward();
            }
            Event::Hide => {
                self.hide_by_app();
            }
            Event::Fullscreen(enter) => {
                self.sync_fullscreen(Some(enter), fullscreen::UpdateSource::Command)
            }
            Event::Agent(ref line, ref reply) if DEVELOPMENT => {
                // The stdio thread closes the loop after it flushes the final reply.
                drop(reply.send(self.agent_answer(line)));
            }
            Event::AgentClosed if DEVELOPMENT => {
                self.end();
                events.exit();
                return;
            }
            _ => {}
        }
        if let crate::accessibility::Event::Timer(fired) = event {
            if counters::enabled() {
                self.service_causes |= counters::TIMER;
            }
            self.deliver_timer(fired, self.now());
            self.serve_if_ready::<DEVELOPMENT>(events, self.modal.active());
            return;
        }
        if matches!(event, crate::accessibility::Event::ModalWake) {
            if counters::enabled() {
                self.service_causes |= counters::TIMER;
            }
            if self.wheel.waiting() && self.reconcile_wheel_wait(events, None) {
                self.serve::<DEVELOPMENT>(events, false);
                if self.ended {
                    return;
                }
            }
            // Requesting another WM_PAINT is insufficient inside a native
            // modal loop. Consume its deadline in this dispatched callback.
            let result = self.draw::<DEVELOPMENT>(events);
            if counters::enabled() {
                self.service_causes &= !counters::TIMER;
                self.service_causes |= counters::DRAW;
            }
            let modal_served = match result {
                Ok(served) => served,
                Err(error) => {
                    self.fail(events, error);
                    return;
                }
            };
            self.serve_if_ready::<DEVELOPMENT>(events, self.modal.active() && !modal_served);
            return;
        }
        // Service executor, image, tray, appearance and hatch wakes before the next input.
        if matches!(event, crate::accessibility::Event::Wake) && counters::enabled() {
            self.service_causes |= counters::WORKER;
        }
        if let crate::accessibility::Event::Access(event) = event {
            if let (Some(access), Some(p), Some(window)) =
                (&mut self.accessibility, &mut self.presenter, &self.window)
            {
                if event.window_id != window.id() {
                    return;
                }
                Self::input_time(p, self.started, self.config.agent);
                access.event(
                    p,
                    window,
                    self.title.caption(&self.name),
                    event.window_event,
                );
            }
        }
        self.serve_if_ready::<DEVELOPMENT>(events, self.modal.active());
    }

    pub(super) fn sync_fullscreen(
        &mut self,
        request: Option<bool>,
        source: fullscreen::UpdateSource,
    ) {
        let now = self.now();
        let (Some(window), Some(presenter)) = (&self.window, &mut self.presenter) else {
            return;
        };
        let Some(native) = fullscreen::native::NativeWindow::new(
            window,
            self.hidden,
            self.titlebar.as_ref().is_some_and(|bar| bar.enabled()),
            self.min_size,
        ) else {
            return;
        };
        let bar = self.titlebar.as_ref();
        let caret = &mut self.caret;
        let scale = &mut self.scale;
        let rolled_back = self.fullscreen.sync(
            &native,
            presenter,
            request,
            self.pending_show.is_some(),
            source,
            |fullscreen, presenter, source| {
                fit_window_viewport(
                    fullscreen, window, bar, caret, scale, presenter, now, source,
                )
            },
        );
        if rolled_back {
            presenter.repaint();
            window.request_redraw();
        }
    }

    pub(super) fn fit_viewport(
        &mut self,
        source: fullscreen::UpdateSource,
    ) -> Result<bool, String> {
        debug_assert_eq!(source, fullscreen::UpdateSource::Draw);
        let now = self.now();
        let (Some(window), Some(presenter)) = (&self.window, &mut self.presenter) else {
            return Ok(true);
        };
        fit_draw_viewport(
            &mut self.fullscreen,
            window,
            self.titlebar.as_ref(),
            &mut self.caret,
            &mut self.scale,
            presenter,
            now,
        )
    }

    /// Announce agent readiness once first pixel has activated the presenter (and after the first
    /// presented frame on a visible launch), never before hatches connect.
    pub(super) fn maybe_start_agent<const DEVELOPMENT: bool>(&mut self, events: &ActiveEventLoop) {
        if !DEVELOPMENT || self.ended || self.failed || self.agent_ready.is_none() {
            return;
        }
        if !agent::ready_to_announce(self.presenter.as_ref(), self.hidden, self.frames) {
            return;
        }
        if self.hidden {
            if let Some(p) = &mut self.presenter {
                p.sync_surfaces();
            }
        }
        let boot_error = self.agent_ready.take().flatten();
        if let Err(error) = agent::start(self, boot_error.as_deref()) {
            self.fail(events, error);
        }
    }

    pub(super) fn queue_wheel(&mut self, delta: MouseScrollDelta, phase: TouchPhase) {
        let at_ms = self.now();
        self.sync_wheel_input();
        // The windowless editor consumes input before winit can deliver it.
        if self.field_input.get() {
            self.flush_wheel_and_sync();
            self.field_edits(at_ms);
        }
        if self.touches.has_cancel() {
            self.flush_wheel_and_sync();
            self.drain_cancels();
        }
        let Some(p) = &self.presenter else { return };
        let delta = match delta {
            MouseScrollDelta::LineDelta(x, y) => Delta::lines(x, y, crate::wheel::preferences()),
            MouseScrollDelta::PixelDelta(at) => Delta::Pixels(at.x, at.y),
        };
        let report = Report {
            at_ms,
            position: self.pointer,
            delta,
            modifiers: p.modifiers(),
            buttons: self.buttons,
            phase: phase as u8,
        };
        let can_draw = !self.unseen() && self.window.is_some();
        let mut pending = std::mem::take(&mut self.wheel);
        pending.accept(
            self,
            report,
            can_draw,
            |app| {
                app.presenter
                    .as_ref()
                    .and_then(|p| crate::wheel::deadline(p, app.timers.next_delivery()))
            },
            |app, delivery| match delivery {
                Delivery::Wheel(wheel) => app.deliver_wheel(wheel),
                Delivery::Due(at_ms) => {
                    app.deliver_due_timers(at_ms);
                    if let Some(p) = app.presenter.as_mut() {
                        p.with_wheel_time(at_ms, |p| {
                            if let Some(error) = p.advance(at_ms) {
                                eprintln!("exact-windows: {error}");
                            }
                        });
                    }
                }
            },
        );
        self.wheel = pending;
        self.sync_wheel_input();
        if self.wheel.waiting() {
            if self.ended {
                self.wheel.take();
                return;
            }
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }

    fn frame_schedule(&self) -> FrameSchedule {
        let continuous =
            agent::continuous_frames(self.presenter.as_ref(), self.frame_limit, self.config.agent);
        let unpaced =
            self.frame_limit.is_some() && std::env::var_os("EXACT_AGENT_WINDOW_UNPACED").is_some();
        // A task can wake the loop from its own frame. Keep the next tick at
        // display cadence, and honor the compositor's deadline after a refusal.
        FrameSchedule {
            cadence: (continuous && !unpaced).then_some(self.next_frame),
            retry: None,
            present: self
                .presenter
                .as_ref()
                .and_then(|p| p.painter_present_deadline()),
        }
    }

    pub(super) fn admit_frame<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
    ) -> Option<Instant> {
        self.admit_frame_with::<DEVELOPMENT>(events, Instant::now)
    }

    pub(super) fn admit_frame_with<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
        mut clock: impl FnMut() -> Instant,
    ) -> Option<Instant> {
        if self.unseen() {
            self.flush_wheel_and_sync();
            return None;
        }
        let mut now = clock();
        let schedule = self.frame_schedule();
        if schedule.defer(now, &mut self.redraw_pending) {
            if self.wheel.waiting() && self.reconcile_wheel_wait(events, Some(schedule.admit(now)))
            {
                self.serve::<DEVELOPMENT>(events, false);
            }
            return None;
        }
        if self.wheel.waiting() {
            self.flush_wheel_and_sync();
            if self.ended || self.unseen() {
                return None;
            }
            now = clock();
            let schedule = self.frame_schedule();
            if schedule.defer(now, &mut self.redraw_pending) {
                self.wait_until(events, Some(schedule.admit(now)));
                return None;
            }
        } else {
            self.sync_wheel_input();
        }
        Some(now)
    }

    pub(super) fn wake_wheel<const DEVELOPMENT: bool>(&mut self, events: &ActiveEventLoop) {
        if self.wheel.waiting() {
            if self.reconcile_wheel_wait(events, None) {
                self.serve::<DEVELOPMENT>(events, false);
            } else {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
                self.wait_until(events, None);
            }
        }
    }

    pub(super) fn service_wake_due(&self) -> bool {
        self.service_wake.is_some_and(|due| due <= Instant::now())
    }

    /// Reconcile Windows native timers and non-idle wake deadlines while a
    /// wheel run awaits its frame. Returns whether due service work must run.
    pub(super) fn reconcile_wheel_wait(
        &mut self,
        events: &ActiveEventLoop,
        frame: Option<Instant>,
    ) -> bool {
        if self.ended {
            return false;
        }
        if self.field_input.get() || self.touches.has_cancel() || self.appearance.pending() {
            return true;
        }
        let now = Instant::now();
        let now_ms = self.now();
        let Some(p) = &mut self.presenter else {
            return false;
        };
        if let Err(e) = self.timers.update(
            p.native_timer_generation(),
            p.host().runner().native_timers(),
            now_ms,
        ) {
            self.fail(events, e);
            return false;
        }
        let pads_active = self.focused && !self.minimized && p.has_gamepad_input();
        let instant = |ms: f64| self.started + Duration::from_secs_f64((ms / 1000.).max(0.));
        self.service_wake =
            crate::wheel::service_deadline(p, self.timers.next_delivery(), self.config.agent)
                .map(instant)
                .into_iter()
                .chain(pads_active.then(|| self.pads.next_poll(now)))
                .chain(p.collect_painter_retirement(now))
                .chain(self.presents.next_poll())
                .min();
        if self.service_wake_due() {
            return true;
        }
        self.wait_until(events, frame);
        false
    }

    pub(super) fn serve_if_ready<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
        before_sleep: bool,
    ) {
        // An empty message queue can occur between reports even before a paint.
        if !self.wheel.waiting() {
            self.serve::<DEVELOPMENT>(events, before_sleep);
            return;
        }
        let now = Instant::now();
        let frame = self
            .redraw_pending
            .then(|| self.frame_schedule().admit(now));
        if frame.is_some_and(|due| now >= due) {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        if self.reconcile_wheel_wait(events, frame) {
            self.serve::<DEVELOPMENT>(events, before_sleep);
        }
    }

    fn wait_until(&self, events: &ActiveEventLoop, frame: Option<Instant>) {
        let wake = presents::sooner(self.service_wake, frame);
        events.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        self.modal.wait_until(wake);
    }

    pub(super) fn deliver_timer(&mut self, fired: Arc<crate::timers::Fired>, now: f64) {
        if let Some(p) = &mut self.presenter {
            if fired.live(p.native_timer_generation()) {
                let due = p
                    .host()
                    .runner()
                    .native_timers()
                    .into_iter()
                    .find(|row| {
                        row.index == fired.row.index && row.generation == fired.row.generation
                    })
                    .map(|row| row.due_ms);
                if let Some(due) = due.filter(|due| *due > now) {
                    self.timers.defer(due, fired);
                    return;
                }
                if let Some(e) = p.fire_native_timer(fired.epoch, &fired.row, now) {
                    eprintln!("exact-windows: {e}");
                }
            }
        }
        fired.complete();
    }

    fn deliver_due_timers(&mut self, now: f64) {
        for fired in self.timers.take_due(now) {
            self.deliver_timer(fired, now);
        }
    }

    /// A service turn, whichever way it ends, then the web views
    /// ([`Self::reconcile_web`]).
    pub(super) fn serve<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
        before_sleep: bool,
    ) {
        self.serve_turn::<DEVELOPMENT>(events, before_sleep);
        self.reconcile_web();
    }

    /// The iframes' web views follow what the presenter commits, which it
    /// does outside a paint too: in window events (input), service events
    /// (timers, worker and image wakes, the agent's operations), a turn's
    /// commands, idle work and presentation acknowledgements, and the paint.
    /// The invariant: after anything that can commit a change to the tree or
    /// a node's props, and before the loop sleeps, the web views match the
    /// tree (which frames exist and what each shows), are hidden while the
    /// window cannot be seen, and only then take the app's posts. It holds
    /// because this runs at the end of every service turn (`serve`, also
    /// inside native modal loops, where winit sends no `AboutToWait`) and at
    /// the end of `about_to_wait`, which winit's loop calls whenever its
    /// queue empties, after every event of any kind, before it blocks.
    /// What this does can commit in turn (a web view's event, a refused
    /// partition): it follows such commits itself, and when the tree still
    /// moved it wakes the loop for another turn, whose work and schedule
    /// follow from it. Only placement waits for a paint (`sync`).
    pub(super) fn reconcile_web(&mut self) {
        let seen = !self.unseen();
        let Some(p) = &mut self.presenter else { return };
        if self.web.reconcile(p, seen, self.scale, self.ended) {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            let _ = self.proxy.send_event(crate::accessibility::Event::Wake);
        }
    }

    /// Once the app starts to end, its timers and commands can no longer run.
    fn serve_turn<const DEVELOPMENT: bool>(
        &mut self,
        events: &ActiveEventLoop,
        before_sleep: bool,
    ) {
        if self.ended {
            return;
        }
        self.flush_wheel_and_sync();
        self.drain_cancels();
        self.file_dialog_answers();
        self.handed_launches();
        self.tray_input(events);
        if self.ended {
            return;
        }
        self.unshown_first_pixel();
        self.maybe_start_agent::<DEVELOPMENT>(events);
        self.wait(events, before_sleep, |p| {
            (p.painter_retry_deadline(), p.painter_present_deadline())
        });
        self.queue_file_dialogs();
        self.tray_sync();
    }

    pub(super) fn wait(
        &mut self,
        events: &ActiveEventLoop,
        before_sleep: bool,
        deadlines: impl FnOnce(&Presenter<D>) -> (Option<Instant>, Option<Instant>),
    ) {
        let causes = if counters::enabled() {
            std::mem::take(&mut self.service_causes)
        } else {
            0
        };
        counters::service(causes);
        let _span = crate::probe::Span::new("carrier service", causes);
        crate::probe::sample();
        let now = self.now();
        self.deliver_due_timers(now);
        self.field_edits(self.now());
        if let Some(p) = self.presenter.as_mut() {
            p.timer_visibility(self.minimized || self.occluded || self.hidden);
            if !self.config.agent {
                if let Some(e) = p.follow_local_offset() {
                    eprintln!("exact-windows: {e}");
                }
                let now = self.started.elapsed().as_secs_f64() * 1000.0;
                if p.wake_due_ms().is_some_and(|due| due <= now) {
                    if let Some(e) = p.advance(now) {
                        eprintln!("exact-windows: {e}");
                    }
                }
            }
            // Deliver nonvisual effects even when this turn needs no presentation
            let pump_now = agent::service_now_ms(p, self.started, self.config.agent);
            if let Some(e) = p.pump(pump_now) {
                eprintln!("exact-windows: {e}");
            }
            p.run_commands(D::default);
            if let Some(window) = &self.window {
                self.tooltip.update(
                    p,
                    window,
                    (self.pointer_inside && self.focused && self.buttons == 0)
                        .then_some(self.pointer),
                    false,
                );
            }
            crate::orientation::apply(p);
            p.hatch_turn();
            p.poll_images();
            if before_sleep && !self.config.agent {
                if let Some(e) = p.admit_idle_timer(self.started.elapsed().as_secs_f64() * 1000.0) {
                    eprintln!("exact-windows: {e}");
                }
            }
        }
        if self.appearance.take() {
            if let (Some(window), Some(p)) = (&self.window, &mut self.presenter) {
                p.refresh_windows_place();
                system_theme(p, window.theme().unwrap_or(Theme::Light), self.config.agent);
                if let Some(scale) = self.appearance.text_scale() {
                    if let Some(error) = p.set_text_scale(scale) {
                        eprintln!("exact-windows: text size: {error}");
                    }
                }
                window.request_redraw();
            }
        }
        if let Err(error) = self.blink(Instant::now()) {
            self.fail(events, error);
            return;
        }
        let visible = !self.unseen();
        let Some(p) = &mut self.presenter else { return };
        let wake = self.presents.poll(p, self.started);
        let retirement = presents::sooner(p.collect_painter_retirement(Instant::now()), wake);
        let pads_active = self.focused && !self.minimized && p.has_gamepad_input();
        if self.pads_active != pads_active {
            self.pads_active = pads_active;
            self.pads.forget();
            p.forget_pads();
        }
        if pads_active {
            let at = agent::service_now_ms(p, self.started, self.config.agent);
            self.pads.poll(
                Instant::now(),
                crate::pads::read,
                |index, connected, buttons, axes| {
                    crate::pads::register(index, connected, buttons, axes);
                    p.hardware_pad(index, connected, buttons, axes, at)
                },
            );
        }
        if let Some(window) = &self.window {
            if apply_title(&mut self.title, p, window, &self.name) {
                if let Some(access) = &mut self.accessibility {
                    // A full accessibility refresh can render a canvas before the display frame.
                    access.set_title(self.title.caption(&self.name));
                }
            }
        }
        let timers_now = agent::service_now_ms(p, self.started, self.config.agent);
        if let Err(e) = self.timers.update(
            p.native_timer_generation(),
            p.host().runner().native_timers(),
            timers_now,
        ) {
            self.fail(events, e);
            return;
        }
        let continuous = agent::continuous_frames(Some(p), self.frame_limit, self.config.agent);
        let unpaced =
            self.frame_limit.is_some() && std::env::var_os("EXACT_AGENT_WINDOW_UNPACED").is_some();
        let (retry, present) = deadlines(p);
        let schedule = FrameSchedule {
            cadence: (continuous && !unpaced).then_some(self.next_frame),
            retry,
            present,
        };
        let now = Instant::now();
        let draw_refused = self.fullscreen.draw_refused(p);
        let retry_refused = !draw_refused && self.fullscreen.has_refused_draw();
        let redraw = (visible && !draw_refused)
            .then(|| {
                schedule.redraw(
                    now,
                    p.dirty() || continuous || self.redraw_pending || retry_refused,
                )
            })
            .flatten();
        // Only an app with an input canvas needs controller discovery wakes.
        let pad_poll = pads_active.then(|| self.pads.next_poll(now));
        let caret = agent::caret_eligible(p, self.focused, visible)
            .then(|| self.caret.deadline())
            .flatten();
        let instant = |ms: f64| self.started + Duration::from_secs_f64((ms / 1000.).max(0.));
        let live_due = (!self.config.agent).then(|| p.wake_due_ms()).flatten();
        self.service_wake = live_due
            .map(instant)
            .into_iter()
            .chain(self.timers.next_delivery().map(instant))
            .chain(retirement)
            .chain(pad_poll)
            .chain(caret)
            .min();
        if redraw.is_some_and(|due| now >= due) {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
        self.wait_until(events, redraw);
    }
}

impl<D: DataSource> App<D> {
    fn drain_cancels(&mut self) {
        if let Some(p) = &mut self.presenter {
            self.touches.drain_cancels(p, p.host().now());
        }
    }

    fn field_edits(&mut self, now: f64) {
        self.field_input.set(false);
        if let Some(p) = &mut self.presenter {
            p.windows_field_edits(now);
        }
    }

    pub(super) fn flush_wheel(&mut self) {
        if let Some(wheel) = self.wheel.take() {
            self.deliver_wheel(wheel);
        }
    }

    pub(super) fn flush_wheel_from_callback(&mut self) {
        if self.wheel.waiting() {
            // Completing composition can send messages back into winit while this
            // native callback still holds the App borrow. Sync on winit's turn.
            self.flush_wheel();
            if let Err(error) = self.proxy.send_event(crate::accessibility::Event::Wake) {
                eprintln!("exact-windows: could not sync wheel input: {error}");
            }
        }
    }

    pub(super) fn flush_wheel_and_sync(&mut self) {
        self.flush_wheel();
        self.sync_wheel_input();
    }

    fn deliver_wheel(&mut self, run: Run) {
        let p = self.presenter.as_mut().expect("wheel presenter");
        self.clicks.clear();
        let scale = self.scale;
        crate::wheel::deliver(p, run, |p, wheel| {
            crate::wheel::dispatch(p, wheel.position, wheel.delta, scale);
        });
        self.wheel_sync_pending = true;
    }

    fn sync_wheel_input(&mut self) {
        if self.wheel_sync_pending {
            self.tooltip.clear();
            self.sync_input();
        }
    }

    pub(super) fn sync_input(&mut self) {
        self.wheel_sync_pending = false;
        if let (Some(window), Some(p)) = (&self.window, &mut self.presenter) {
            self.ime.sync(window, p);
            if (!self.pointer_inside || !self.focused) && self.cursor != CursorIcon::Default {
                window.set_cursor(CursorIcon::Default);
                self.cursor = CursorIcon::Default;
            }
        }
    }
}

fn window_frame(window: &Window, bar: Option<&titlebar::TitleBar>) -> fullscreen::WindowFrame {
    let size = window.inner_size();
    fullscreen::WindowFrame {
        pixel_size: (size.width, size.height),
        scale: window.scale_factor(),
        minimized: window.is_minimized() == Some(true),
        overlay: bar.is_some_and(|bar| bar.enabled()),
        measured_area: bar.and_then(|bar| bar.area()),
    }
}

fn apply_published_scale<D: DataSource>(
    window: &Window,
    caret: &mut crate::caret::Caret,
    current_scale: &mut f64,
    presenter: &mut Presenter<D>,
    scale: f64,
) {
    caret.clear();
    *current_scale = scale;
    presenter.set_drag_slop(file_drop::drag_slop(scale));
    window.request_redraw();
}

#[allow(clippy::too_many_arguments)]
fn fit_window_viewport<D: DataSource>(
    fullscreen: &mut WindowFullscreen<fullscreen::native::Placement>,
    window: &Window,
    bar: Option<&titlebar::TitleBar>,
    caret: &mut crate::caret::Caret,
    current_scale: &mut f64,
    presenter: &mut Presenter<D>,
    now: f64,
    source: fullscreen::UpdateSource,
) -> Result<(), String> {
    let size = window.inner_size();
    if window.is_minimized() == Some(true) || size.width == 0 || size.height == 0 {
        return Ok(());
    }
    if let Some(bar) = bar {
        bar.fit(window, presenter)?;
    }
    let frame = window_frame(window, bar);
    if let Some(scale) =
        fullscreen.publish_display(presenter, now, *current_scale, frame, source)?
    {
        apply_published_scale(window, caret, current_scale, presenter, scale);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fit_draw_viewport<D: DataSource>(
    fullscreen: &mut WindowFullscreen<fullscreen::native::Placement>,
    window: &Window,
    bar: Option<&titlebar::TitleBar>,
    caret: &mut crate::caret::Caret,
    current_scale: &mut f64,
    presenter: &mut Presenter<D>,
    now: f64,
) -> Result<bool, String> {
    let size = window.inner_size();
    if window.is_minimized() == Some(true) || size.width == 0 || size.height == 0 {
        return Ok(true);
    }
    if let Some(bar) = bar {
        bar.fit(window, presenter)?;
    }
    let frame = window_frame(window, bar);
    match fullscreen.publish_draw(presenter, now, *current_scale, frame) {
        fullscreen::DrawFit::Ready(Some(scale)) => {
            apply_published_scale(window, caret, current_scale, presenter, scale);
            Ok(true)
        }
        fullscreen::DrawFit::Ready(None) => Ok(true),
        fullscreen::DrawFit::Refused => Ok(false),
    }
}
