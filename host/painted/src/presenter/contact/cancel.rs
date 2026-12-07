//! Primary-contact and whole-stream pointer cancellation.
use super::*;

impl<D: DataSource> Presenter<D> {
    pub(super) fn end_contact(
        &mut self,
        held: &Hold,
        end: HoldEnd,
        now_ms: f64,
    ) -> Result<(), String> {
        match held.kind {
            HeldKind::Arrange(token) => self.end_arrange(token, None, now_ms).map(|_| ()),
            HeldKind::Transform { pair, .. } => self.end_transform_drag(pair, None, now_ms),
            HeldKind::Height { .. } => self.cancel_height_drag(held, end, now_ms),
            HeldKind::Swipe { .. } => self.end_swipe(held, end, now_ms),
        }
    }

    /// The device's pointer is gone (a lost device, a dropped report, a
    /// refused mapping, a window without the focus): its contact and every
    /// button, none of which is down any more.
    pub fn pointer_lost(&mut self, now_ms: f64) -> Result<(), String> {
        // A press a frame's guest holds ends too.
        #[cfg(target_os = "linux")]
        self.web_pointer_lost();
        self.pressed = 0;
        self.pointers.cancelled = 0;
        let result = self.pointer_abandoned(now_ms);
        self.agent_contact = crate::agent::contact::AgentContact::None;
        result
    }

    /// Escape abandons the contact and what each button holds. The buttons
    /// stay down: their releases are still to come.
    pub fn pointer_abandoned(&mut self, now_ms: f64) -> Result<(), String> {
        self.cancel_aux(self.contact_canvas(), now_ms);
        self.pointers.cancelled |= self.pressed & super::super::pointer::POINTER_BUTTONS;
        self.pointer_cancel(now_ms)
    }

    /// Escape, wheel takeover, disconnection, or an invalidated binding sends
    /// pointercancel before a pan that began releases at rest. The
    /// button may still be down: its release is the shell's to say.
    pub fn pointer_cancel(&mut self, now_ms: f64) -> Result<(), String> {
        self.brush.ripples.input(now_ms);
        self.stage_cancel(now_ms);
        self.overlay_pointer_cancel();
        self.field_drag = None;
        self.mouse_selection.release();
        self.end_range_drag();
        self.forget_range_drag();
        self.brush.scrollbars.drag = None;
        self.brush.scrollbars.pressed = false;
        let at = self
            .contact_position()
            .or_else(|| self.agent_contact.position())
            .or(self.pointers.primary_at)
            .or(self.pointer)
            .unwrap_or((0., 0.));
        let mark = self.hatch_pointer_mark(crate::hatches::Phase::Cancel, at.0, at.1);
        let result = self.pointer_abandon(now_ms);
        self.cancel_ripple();
        self.refresh_feedback();
        self.hatch_pointer(mark, crate::hatches::Phase::Cancel, at.0, at.1);
        result
    }

    /// Cancel the whole touch stream: secondary fingers and the primary contact.
    fn pointer_abandon(&mut self, now_ms: f64) -> Result<(), String> {
        #[cfg(any(target_os = "android", test))]
        self.cancel_fingers(now_ms);
        crate::presenter::pointer::cancel_all(self, now_ms);
        self.abandon_primary(now_ms)
    }

    /// Cancel only the primary contact (sending `pointercancel` before any
    /// `panrelease(0, 0)` or hold/group cancellation), preserving secondary fingers.
    pub(super) fn abandon_primary(&mut self, now_ms: f64) -> Result<(), String> {
        self.pointers.cancelled |= self.pressed & 1;
        let contact = if self.contact.is_some() {
            self.pointer_sample(0., 0., now_ms)?;
            self.contact.take()
        } else {
            None
        };
        let at = contact
            .as_ref()
            .map(|contact| contact.position)
            .or_else(|| self.agent_contact.position());
        let mut result = self
            .pointer_lifted_by(at, None, now_ms)
            .0
            .map_or(Ok(()), Err);
        let Some(contact) = contact else {
            return result;
        };
        if let Some(canvas) = contact.canvas {
            let (x, y) = contact.position;
            self.cancel_canvas(canvas, x, y, now_ms);
        }
        if let Some(key) = contact.feedback {
            self.press_feedback(key, Edge::Cancel, now_ms);
            self.dirty = true;
        }
        let ended = contact.hold.as_ref().map_or(Ok(()), |held| {
            self.end_contact(held, HoldEnd::Cancel, now_ms)
        });
        result = result.and(ended);
        if contact.group {
            result = result.and(self.end_group(false, now_ms).map(|_| ()));
        }
        if let (true, Some(Candidate::Pan(key))) = (contact.panning, contact.candidate) {
            if let Some(error) = self.release_pan(key, (0., 0.), now_ms) {
                result = result.and(Err(error));
            }
        }
        if !contact.group
            && !contact
                .hold
                .as_ref()
                .is_some_and(|h| matches!(h.kind, HeldKind::Arrange(_)))
        {
            self.set_collection_interaction(None);
        }
        if self.host.end_drag_layers() {
            self.dirty = true;
        }
        result
    }
}
