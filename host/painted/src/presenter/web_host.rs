//! The frames of a host whose presenter drives the web engine itself and
//! draws each frame's picture in its own paint, under the frame's clips and
//! below what is painted over it (Linux: `crate::web_engine`).
//!
//! At the end of every turn the engine's frames follow the tree: which
//! frames exist, what each shows, where the last paint put it and whether
//! the window can be seen; then what the engine told is applied one event at
//! a time, the app's posts are delivered, and each new picture is copied for
//! the paint ([`Presenter::web_turn`]). Each document a frame is asked to
//! show has a number, which every event from that document carries, and an
//! event is applied only while its frame still shows that document, judged
//! as it is applied, as on Windows (`host/windows/src/web.rs`).
//!
//! The person's pointer, wheel and keys reach a frame only through the
//! `web_*` input calls a carrier makes for the person's own input: the
//! agent's operations never become a guest's input.

use super::{WebFrameHeard, WebFramePlace};
use crate::canvas2d::{CanvasPaint, CanvasUpdate};
use crate::paint::native::WebPicture;
use crate::presenter::Presenter;
use crate::web_engine::{self, modifiers, pointer, told, Engine, Input, Loader, Taken, Told};
use exact_kernel::{NodeKey, NodeType, PropId, ViewId};
use exact_runner::DataSource;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;

/// A frame the engine shows.
struct Shown {
    id: u32,
    view: ViewId,
    key: NodeKey,
    session: u64,
    /// The number of the document it was last asked to show.
    document: u32,
    src: String,
    sandbox: Option<String>,
    /// Where the last paint put it, its untransformed content box, and the
    /// scale the engine was told.
    place: Option<WebFramePlace>,
    space: Option<Space>,
    scale: f32,
    /// A picture waits to be taken, and the document it is of.
    picture: bool,
    pictured: u32,
    /// The document loaded (or its `src` was refused), and when a picture
    /// of it was last taken since.
    loaded: bool,
    drawn: Option<std::time::Instant>,
    /// The CSS cursor its guest asked for.
    cursor: Option<String>,
}

/// A shown frame's content box as its own document lays out: its size in
/// CSS pixels before any transform, and the mapping from the window's CSS
/// pixels into it, the inverse of the paint's. A transform scales or turns
/// the frame's picture, as it does any painted content, not the page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Space {
    size: [f32; 2],
    from_window: [f32; 9],
}

/// What the engine told, waiting for the next turn, and the descriptor a
/// polling loop wakes on.
struct Inbox {
    told: Mutex<VecDeque<Told>>,
    wake: Option<crate::wake::Stream>,
}

/// The engine a presenter drives, and its frames.
pub(crate) struct Driven {
    load: Option<Loader>,
    flags: u32,
    assets: std::path::PathBuf,
    engine: Option<Box<dyn Engine>>,
    inbox: Arc<Inbox>,
    woken: Option<crate::wake::Stream>,
    shown: Vec<Shown>,
    next: u32,
    /// The last document number given.
    documents: u32,
    /// The tree's stamp when the frames last followed it.
    followed: Option<(u64, u64)>,
    /// The frame that holds the keyboard, after a press in it.
    keyboard: Option<u32>,
    /// The frame a press began in, which has the pointer until every
    /// button is released, and the buttons held, as [`modifiers`]' bits.
    pressed: Option<u32>,
    buttons: u32,
    /// The frame under the pointer.
    hovered: Option<u32>,
    seen: Option<bool>,
}

impl Drop for Driven {
    fn drop(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            for shown in self.shown.drain(..) {
                engine.destroy(shown.id);
            }
        }
    }
}

impl<D: DataSource> Presenter<D> {
    /// The host's frames are shown by the engine `load` makes, the first
    /// time the tree has a frame; their pages are read from `assets`. A run
    /// that is `private` (the agent's) keeps no web data across launches.
    pub fn serve_web_engine(
        &mut self,
        load: Loader,
        assets: std::path::PathBuf,
        private: bool,
        development: bool,
    ) {
        let (woken, wake) = match crate::wake::Stream::pair() {
            Ok((read, write)) => {
                let _ = read.set_nonblocking(true);
                let _ = write.set_nonblocking(true);
                (Some(read), Some(write))
            }
            Err(_) => (None, None),
        };
        let flags = bits(&[
            (private, web_engine::PRIVATE),
            (development, web_engine::DEVELOPMENT),
        ]);
        self.frames.driven = Some(Box::new(Driven {
            load: Some(load),
            flags,
            assets,
            engine: None,
            inbox: Arc::new(Inbox {
                told: Mutex::default(),
                wake,
            }),
            woken,
            shown: Vec::new(),
            next: 0,
            documents: 0,
            followed: None,
            keyboard: None,
            pressed: None,
            buttons: 0,
            hovered: None,
            seen: None,
        }));
        self.serve_web_frames();
    }

    /// Readable when the engine told something: a polling loop wakes on it
    /// and runs a turn, whose [`Self::web_turn`] applies it.
    pub fn web_wake_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        let driven = self.frames.driven.as_ref()?;
        driven.woken.as_ref().map(|s| s.as_raw_fd())
    }

    /// The engine's frames after everything a turn did, before the loop
    /// sleeps; see the module. True when the engine told something, a
    /// picture came or the tree moved, so the caller paints and runs another
    /// turn.
    pub fn web_turn(&mut self, seen: bool) -> bool {
        let Some(mut driven) = self.frames.driven.take() else {
            return false;
        };
        let changed = driven.turn(self, seen);
        self.frames.driven = Some(driven);
        changed
    }

    /// The person's pointer at `(x, y)`: a press, a release or a move
    /// ([`pointer`]'s kinds) of `button` (1 primary, 2 middle, 3 secondary).
    /// True when a frame took it, and the presenter is not to see it; a move
    /// goes to the frame under it and to the presenter both.
    pub fn web_pointer(&mut self, kind: u32, x: f32, y: f32, button: u32, clicks: u32) -> bool {
        let Some(mut driven) = self.frames.driven.take() else {
            return false;
        };
        let took = driven.pointer(self, kind, (x, y), button, clicks);
        self.frames.driven = Some(driven);
        took
    }

    /// Before a one-shot picture (`EXACT_SHOT`, a smoke run): the frames run,
    /// painted and placed, until each shown frame has drawn its page, the
    /// engine says it cannot, or `within` passes.
    pub fn wait_web_frames(&mut self, within: std::time::Duration) {
        let until = std::time::Instant::now() + within;
        loop {
            let _ = self.frame();
            self.web_turn(true);
            if self.web_frames_drawn() || std::time::Instant::now() >= until {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    /// Whether every shown frame's page has loaded and its pictures have
    /// settled, or none will come.
    fn web_frames_drawn(&self) -> bool {
        let Some(driven) = self.frames.driven.as_ref() else {
            return true;
        };
        if self.frame_absence_reason().is_some() || driven.load.is_none() && driven.engine.is_none()
        {
            return true;
        }
        if driven.shown.is_empty() {
            // No frame is to come unless the tree holds one the engine has
            // yet to be given: a partitioned frame is refused, never shown.
            let kernel = self.host.kernel();
            let frames =
                kernel.preorder_where(&kernel.roots(), |kind, _| kind == NodeType::WebView);
            return (frames.into_iter())
                .filter_map(|id| kernel.node(id))
                .all(|n| n.props.str(PropId::Partition).is_some());
        }
        // A page draws a few pictures before its content: it is drawn once
        // a picture taken after it loaded is the last for a moment.
        let settled = std::time::Duration::from_millis(150);
        (driven.shown.iter())
            .filter(|s| s.space.is_some())
            .all(|s| !s.picture && s.drawn.is_some_and(|at| at.elapsed() >= settled))
    }

    /// The person's pointer was lost, as [`Self::pointer_lost`] hears it.
    pub(crate) fn web_pointer_lost(&mut self) {
        if let Some(driven) = self.frames.driven.as_mut() {
            driven.pointer_lost();
        }
    }

    /// The person's wheel at `(x, y)`, in CSS pixels, a positive `dy`
    /// scrolling down: true when a frame under it took it.
    pub fn web_wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        let Some(mut driven) = self.frames.driven.take() else {
            return false;
        };
        let took = driven.wheel(self, (x, y), (dx, dy));
        self.frames.driven = Some(driven);
        took
    }

    /// The person's key, by the DOM's `code` and `key`: true when a frame
    /// holds the keyboard and took it.
    pub fn web_key(&mut self, code: &str, key: &str, down: bool) -> bool {
        let Some(mut driven) = self.frames.driven.take() else {
            return false;
        };
        let holder = driven.holder(self);
        self.frames.driven = Some(driven);
        let Some(id) = holder else {
            return false;
        };
        // The presenter keeps the modifiers it hears from every key, as its
        // own keys do (`hardware_key`): the guest's keys carry them, and a
        // modifier released in the guest is not held after.
        self.hold_modifier(code, down);
        let modifiers = held(self);
        let Some(engine) = (self.frames.driven.as_mut()).and_then(|d| d.engine.as_mut()) else {
            return false;
        };
        let (code, key) = (code.to_owned(), key.to_owned());
        engine.input(
            id,
            &Input::Key {
                down,
                code,
                key,
                modifiers,
            },
        );
        true
    }

    /// Whether the pointer over `hit` reaches a frame there: an open painted
    /// select menu takes every press, and a page an open surface makes inert
    /// takes none.
    fn reaches_frames(&mut self, hit: ViewId) -> bool {
        self.live_painted_menu().is_none() && self.focus_refusal(hit).is_none()
    }

    /// The cursor a guest under `(x, y)` asked for.
    pub(crate) fn web_cursor_at(&mut self, x: f32, y: f32) -> Option<exact_kernel::Cursor> {
        self.frames
            .driven
            .as_ref()
            .filter(|d| !d.shown.is_empty())?;
        let hit = self.hit(x, y)?;
        if !self.reaches_frames(hit) {
            return None;
        }
        let driven = self.frames.driven.as_ref()?;
        let shown = driven.shown.iter().find(|s| s.view == hit)?;
        exact_kernel::Cursor::from_name(shown.cursor.as_deref()?)
    }
}

/// The modifier keys held, as WPE's bits.
fn held<D: DataSource>(p: &Presenter<D>) -> u32 {
    let m = p.modifiers();
    bits(&[
        (m.ctrl, modifiers::CONTROL),
        (m.shift, modifiers::SHIFT),
        (m.alt, modifiers::ALT),
        (m.meta, modifiers::META),
    ])
}

/// The bit of WPE's button `button` (1 primary, 2 middle, 3 secondary).
fn button_bit(button: u32) -> u32 {
    match button {
        1..=5 => modifiers::BUTTON1 << (button - 1),
        _ => 0,
    }
}

/// The bits whose flag is set.
fn bits(flags: &[(bool, u32)]) -> u32 {
    (flags.iter())
        .filter(|(set, _)| *set)
        .fold(0, |all, (_, bit)| all | bit)
}

/// The tree's stamp: a commit of any change, props included, moves it.
fn stamp<D: DataSource>(p: &Presenter<D>) -> (u64, u64) {
    let (incarnation, epoch, _) = p.host().kernel().layout_stamp();
    (incarnation, epoch)
}

/// No frame shows: the journal says why once, and stderr says it now.
fn unavailable<D: DataSource>(p: &mut Presenter<D>, why: String) {
    eprintln!("exact: iframe: {why}");
    p.web_engine(Err(why));
}

impl Driven {
    /// The engine, made at the first call.
    fn engine<D: DataSource>(&mut self, p: &mut Presenter<D>) -> Option<&mut Box<dyn Engine>> {
        if self.engine.is_none() {
            let load = self.load.take()?;
            match load() {
                Ok(mut engine) => {
                    let inbox = self.inbox.clone();
                    let tell: web_engine::Tell = Arc::new(move |told| {
                        let first = {
                            let mut queue = inbox.told.lock().unwrap_or_else(|e| e.into_inner());
                            queue.push_back(told);
                            queue.len() == 1
                        };
                        if let (true, Some(wake)) = (first, inbox.wake.as_ref()) {
                            use std::io::Write;
                            let _ = (&*wake).write(&[1]);
                        }
                    });
                    engine.open(&p.web_engine_data(), &self.assets, self.flags, tell);
                    self.engine = Some(engine);
                }
                Err(why) => {
                    unavailable(p, format!("WPE WebKit is unavailable: {why}"));
                    return None;
                }
            }
        }
        self.engine.as_mut()
    }

    fn turn<D: DataSource>(&mut self, p: &mut Presenter<D>, seen: bool) -> bool {
        if let Some(woken) = self.woken.as_ref() {
            use std::io::Read;
            let mut drained = [0u8; 64];
            while matches!((&**woken).read(&mut drained), Ok(n) if n > 0) {}
        }
        let (start, mut told, mut follows) = (stamp(p), false, 0);
        loop {
            if self.followed != Some(stamp(p)) {
                if follows == 4 {
                    return true;
                }
                follows += 1;
                self.follow_tree(p);
                continue;
            }
            let next = (self.inbox.told.lock())
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            let Some(heard) = next else { break };
            told = true;
            self.apply(p, heard);
        }
        self.set_seen(seen);
        self.place(p);
        self.holder(p);
        // A press in a frame that became hidden or inert ends, as one whose
        // frame closed did.
        let refused = |s: &Shown| p.focus_refusal(s.view).is_some();
        if (self.pressed).is_some_and(|id| self.shown.iter().any(|s| s.id == id && refused(s))) {
            self.pointer_lost();
        }
        self.posts(p);
        let pictured = self.pictures(p);
        told || pictured || stamp(p) != start
    }

    /// Makes the engine's frames match the tree: one per live frame, each
    /// showing its frame's `src` and `sandbox`, the rest closed. A changed
    /// source is a new document under a new number. Refusing a partition
    /// can commit; the stamp is the tree's before that, so the turn follows
    /// such a commit.
    fn follow_tree<D: DataSource>(&mut self, p: &mut Presenter<D>) {
        let before = stamp(p);
        self.followed = Some(before);
        if self.shown.is_empty() && !p.host().kernel().has_type(NodeType::WebView) {
            return;
        }
        let frames = p.web_frames(p.brush.scale);
        if frames.is_empty() && self.shown.is_empty() {
            return;
        }
        if self.engine(p).is_none() {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        let mut gone = Vec::new();
        self.shown.retain(|s| {
            let live =
                (frames.iter()).any(|f| (f.view, f.key, f.session) == (s.view, s.key, s.session));
            if !live {
                engine.destroy(s.id);
                gone.push((s.id, s.view));
            }
            live
        });
        for (id, view) in gone {
            for held in [&mut self.keyboard, &mut self.pressed, &mut self.hovered] {
                if *held == Some(id) {
                    *held = None;
                }
            }
            if self.pressed.is_none() {
                self.buttons = 0;
            }
            if p.brush.media.web_pixels.remove(&view).is_some() {
                p.dirty = true;
            }
        }
        for frame in &frames {
            let id = (frame.view, frame.key, frame.session);
            let sandbox = frame.sandbox.as_deref();
            match self
                .shown
                .iter_mut()
                .find(|s| (s.view, s.key, s.session) == id)
            {
                Some(shown) => {
                    if shown.src != frame.src || shown.sandbox.as_deref() != sandbox {
                        self.documents += 1;
                        engine.show(shown.id, &frame.src, sandbox, self.documents);
                        (shown.src, shown.sandbox) = (frame.src.clone(), frame.sandbox.clone());
                        shown.document = self.documents;
                        (shown.loaded, shown.drawn) = (false, None);
                        // The old document's picture is not the new one's.
                        if p.brush.media.web_pixels.remove(&frame.view).is_some() {
                            p.dirty = true;
                        }
                    }
                }
                None => {
                    self.next += 1;
                    self.documents += 1;
                    engine.create(self.next);
                    engine.show(self.next, &frame.src, sandbox, self.documents);
                    self.shown.push(Shown {
                        id: self.next,
                        view: frame.view,
                        key: frame.key,
                        session: frame.session,
                        document: self.documents,
                        src: frame.src.clone(),
                        sandbox: frame.sandbox.clone(),
                        place: None,
                        space: None,
                        scale: 0.,
                        picture: false,
                        pictured: 0,
                        loaded: false,
                        drawn: None,
                        cursor: None,
                    });
                }
            }
        }
    }

    /// Each frame where the last paint put it, at the paint's scale.
    fn place<D: DataSource>(&mut self, p: &mut Presenter<D>) {
        if self.shown.is_empty() {
            return;
        }
        let scale = p.brush.scale;
        let frames = p.web_frames(scale);
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for frame in frames {
            let id = (frame.view, frame.key, frame.session);
            let Some(shown) = self
                .shown
                .iter_mut()
                .find(|s| (s.view, s.key, s.session) == id)
            else {
                continue;
            };
            let space = frame.place.and_then(|_| space(p, frame.view));
            if shown.place == frame.place && shown.space == space && shown.scale == scale {
                continue;
            }
            let size = space.map_or([0; 2], |s| s.size.map(|v| (v * scale).round() as i32));
            engine.place(shown.id, size, scale, space.is_some());
            (shown.place, shown.space, shown.scale) = (frame.place, space, scale);
        }
    }

    /// A page that cannot be seen is told so, and its engine throttles it.
    fn set_seen(&mut self, seen: bool) {
        if self.seen == Some(seen) {
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        self.seen = Some(seen);
        engine.seen(seen);
    }

    fn posts<D: DataSource>(&mut self, p: &mut Presenter<D>) {
        let posts = p.take_web_posts();
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for (view, key, text) in posts {
            if let Some(shown) = self.shown.iter().find(|s| (s.view, s.key) == (view, key)) {
                engine.post(shown.id, &text);
            }
        }
    }

    fn apply<D: DataSource>(&mut self, p: &mut Presenter<D>, heard: Told) {
        match heard.kind {
            told::ENGINE_READY => p.web_engine(Ok(())),
            told::ENGINE_FAILED => {
                if let Some(mut engine) = self.engine.take() {
                    for shown in self.shown.drain(..) {
                        engine.destroy(shown.id);
                        p.brush.media.web_pixels.remove(&shown.view);
                    }
                }
                (self.keyboard, self.pressed, self.hovered) = (None, None, None);
                unavailable(p, format!("WPE WebKit is unavailable: {}", heard.text));
            }
            // As the Apple arm says its frames' lines: on stderr too.
            told::LOG => {
                eprintln!("exact: {}", heard.text);
                p.host_mut().log(heard.text);
            }
            _ => self.frame_heard(p, heard),
        }
    }

    /// What frame `heard.id` told, if it still shows the document that told
    /// it; a picture, the cursor and the focus are its frame's, whatever it
    /// shows.
    fn frame_heard<D: DataSource>(&mut self, p: &mut Presenter<D>, heard: Told) {
        let Some(shown) = self.shown.iter_mut().find(|s| s.id == heard.id) else {
            return;
        };
        let current = heard.document == shown.document;
        let (id, view, key, session) = (shown.id, shown.view, shown.key, shown.session);
        if current && matches!(heard.kind, told::LOAD | told::ERROR) {
            shown.loaded = true;
            // A page that draws nothing after it loads has drawn: the
            // picture already taken of this document is its last.
            if p.brush.media.web_pixels.contains_key(&view) {
                shown.drawn = Some(std::time::Instant::now());
            }
        }
        let said = match heard.kind {
            told::LOAD if current => WebFrameHeard::Load,
            told::MESSAGE if current => WebFrameHeard::Message(heard.text),
            told::CLOSE if current => WebFrameHeard::Close,
            told::ERROR if current => WebFrameHeard::Error(heard.text),
            told::FRAME => {
                (shown.picture, shown.pictured) = (true, heard.document);
                return;
            }
            told::CURSOR => return shown.cursor = Some(heard.text),
            // Only a frame that still holds the keyboard gives it on: one
            // that lost it while this was on its way moves no focus.
            told::GIVE_FOCUS if self.keyboard == Some(id) => {
                self.keyboard = None;
                if let Some(engine) = self.engine.as_mut() {
                    engine.input(id, &Input::Focus(false));
                }
                WebFrameHeard::FocusLeft {
                    backward: heard.text == "previous",
                }
            }
            _ => return,
        };
        p.web_frame_heard(view, key, session, said);
    }

    /// Copies each frame's new picture for the paint: only what changed,
    /// into the frame's own pixels, which the painter draws in its box.
    /// True when a picture changed, so the window paints.
    fn pictures<D: DataSource>(&mut self, p: &mut Presenter<D>) -> bool {
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        let mut changed = false;
        for shown in self.shown.iter_mut().filter(|s| s.picture) {
            shown.picture = false;
            // A picture of a document the frame no longer shows is taken, so
            // the engine draws the next, and dropped.
            let current = shown.pictured == shown.document;
            let kept = (p.brush.media.web_pixels.remove(&shown.view)).filter(|_| current);
            let mut kept = (kept.filter(|k| (k.key, k.session) == (shown.key, shown.session)))
                .map(|k| k.paint);
            let previous = kept
                .as_ref()
                .and_then(|k| k.update)
                .map_or(0, |u| u.revision());
            let mut whole = kept.is_none();
            let mut taken = Taken::Nothing;
            for _ in 0..2 {
                let target = match kept.as_mut() {
                    Some(paint) => Arc::make_mut(&mut paint.pixels),
                    None => &mut Pixmap::new(1, 1).expect("a pixel"),
                };
                taken = engine.take(shown.id, target, whole);
                let Taken::Size(width, height) = taken else {
                    break;
                };
                let Some(pixels) = Pixmap::new(width, height) else {
                    break;
                };
                kept = Some(CanvasPaint {
                    pixels: Arc::new(pixels),
                    update: None,
                });
                whole = true;
            }
            if !current {
                continue;
            }
            if let (Taken::Copied(area), Some(paint)) = (taken, kept.as_mut()) {
                if shown.loaded {
                    shown.drawn = Some(std::time::Instant::now());
                }
                let previous = if whole { 0 } else { previous };
                paint.update = Some(CanvasUpdate::changed(previous, area));
                changed = true;
            }
            if let Some(paint) = kept {
                let picture = WebPicture {
                    key: shown.key,
                    session: shown.session,
                    paint,
                };
                p.brush.media.web_pixels.insert(shown.view, picture);
            }
        }
        if changed {
            p.dirty = true;
        }
        changed
    }

    /// The shown frame under `(x, y)` and the point in its content box, in
    /// CSS pixels.
    fn frame_at<D: DataSource>(
        &self,
        p: &mut Presenter<D>,
        (x, y): (f32, f32),
    ) -> Option<(u32, f64, f64)> {
        if self.shown.is_empty() {
            return None;
        }
        let hit = p.hit(x, y)?;
        if !p.reaches_frames(hit) {
            return None;
        }
        let shown = self
            .shown
            .iter()
            .find(|s| s.view == hit && s.space.is_some())?;
        let (lx, ly) = local(shown, (x, y));
        Some((shown.id, lx, ly))
    }

    fn pointer<D: DataSource>(
        &mut self,
        p: &mut Presenter<D>,
        kind: u32,
        at: (f32, f32),
        button: u32,
        clicks: u32,
    ) -> bool {
        if self.engine.is_none() {
            return false;
        }
        let under = self.frame_at(p, at);
        let bit = button_bit(button);
        match kind {
            pointer::DOWN => {
                // A chord's next button goes to the frame its first went to.
                let (id, x, y) = match (self.pressed, under) {
                    (Some(id), _) => {
                        let (x, y) = self.at(id, at);
                        (id, x, y)
                    }
                    (None, Some(under)) => under,
                    (None, None) => {
                        // A press on the window's own drawing takes the keyboard back.
                        self.focus(p, None);
                        return false;
                    }
                };
                if self.pressed.is_none() {
                    self.focus(p, Some(id));
                }
                (self.pressed, self.buttons) = (Some(id), self.buttons | bit);
                let modifiers = held(p) | self.buttons;
                let input = Input::Pointer {
                    kind,
                    x,
                    y,
                    button,
                    clicks,
                    modifiers,
                };
                self.send(id, input);
                true
            }
            pointer::UP => {
                let Some(id) = self.pressed else {
                    return false;
                };
                // A button that went down on the window's own drawing is
                // released there, whatever a frame holds.
                if self.buttons & bit == 0 {
                    return false;
                }
                self.buttons &= !bit;
                if self.buttons == 0 {
                    self.pressed = None;
                }
                let (x, y) = self.at(id, at);
                let modifiers = held(p) | self.buttons;
                let input = Input::Pointer {
                    kind,
                    x,
                    y,
                    button,
                    clicks: 0,
                    modifiers,
                };
                self.send(id, input);
                true
            }
            _ => {
                let modifiers = held(p) | self.buttons;
                let over = under.map(|u| u.0);
                if self.hovered != over && self.pressed.is_none() {
                    if let Some(left) = self.hovered.take() {
                        let (x, y) = self.at(left, at);
                        self.send(left, move_input(pointer::LEAVE, x, y, modifiers));
                    }
                    if let Some((id, x, y)) = under {
                        self.send(id, move_input(pointer::ENTER, x, y, modifiers));
                    }
                    self.hovered = over;
                }
                if let Some(id) = self.pressed.or(over) {
                    let (x, y) = self.at(id, at);
                    self.send(id, move_input(pointer::MOVE, x, y, modifiers));
                }
                false
            }
        }
    }

    fn wheel<D: DataSource>(
        &mut self,
        p: &mut Presenter<D>,
        at: (f32, f32),
        (dx, dy): (f32, f32),
    ) -> bool {
        if self.engine.is_none() {
            return false;
        }
        let Some((id, x, y)) = self.frame_at(p, at) else {
            return false;
        };
        let modifiers = held(p) | self.buttons;
        let (dx, dy) = (f64::from(dx), f64::from(dy));
        self.send(
            id,
            Input::Scroll {
                x,
                y,
                dx,
                dy,
                modifiers,
            },
        );
        true
    }

    /// `at` in frame `id`'s content box.
    fn at(&self, id: u32, at: (f32, f32)) -> (f64, f64) {
        self.shown
            .iter()
            .find(|s| s.id == id)
            .map_or((0., 0.), |s| local(s, at))
    }

    /// The person's pointer is lost (the window lost the focus, the pointer
    /// left it, a device or a VNC client went away): a press in a frame
    /// ends there with a release outside its view, which ends the guest's
    /// press without a click, and the frame the pointer was over hears it
    /// leave.
    fn pointer_lost(&mut self) {
        let outside = |kind, button| Input::Pointer {
            kind,
            x: -1.,
            y: -1.,
            button,
            clicks: 0,
            modifiers: 0,
        };
        if let Some(id) = self.pressed.take() {
            for button in 1..=5 {
                if self.buttons & button_bit(button) != 0 {
                    self.buttons &= !button_bit(button);
                    self.send(id, outside(pointer::UP, button));
                }
            }
            self.send(id, outside(pointer::LEAVE, 0));
            if self.hovered == Some(id) {
                self.hovered = None;
            }
        }
        if let Some(id) = self.hovered.take() {
            self.send(id, outside(pointer::LEAVE, 0));
        }
    }

    fn send(&mut self, id: u32, input: Input) {
        if let Some(engine) = self.engine.as_mut() {
            engine.input(id, &input);
        }
    }

    /// The frame that holds the keyboard, if it still may: it is open, not
    /// hidden or inert, and the presenter has focused no node of its own
    /// since. One that may not gives it up, and its guest hears the blur.
    fn holder<D: DataSource>(&mut self, p: &mut Presenter<D>) -> Option<u32> {
        let id = self.keyboard?;
        let shown = self.shown.iter().find(|s| s.id == id);
        if shown.is_some_and(|s| p.focus_refusal(s.view).is_none()) && p.focus().is_none() {
            return Some(id);
        }
        self.focus(p, None);
        None
    }

    /// Frame `to` holds the keyboard, or none does: a frame gives it up as
    /// another takes it, and the presenter hears both.
    fn focus<D: DataSource>(&mut self, p: &mut Presenter<D>, to: Option<u32>) {
        if self.keyboard == to {
            return;
        }
        for (id, focused) in [(self.keyboard, false), (to, true)] {
            let Some(id) = id else { continue };
            self.send(id, Input::Focus(focused));
            if let Some(s) = self.shown.iter().find(|s| s.id == id) {
                let (view, key, session) = (s.view, s.key, s.session);
                p.web_frame_heard(view, key, session, WebFrameHeard::Focused(focused));
            }
        }
        self.keyboard = to;
    }
}

fn move_input(kind: u32, x: f64, y: f64, modifiers: u32) -> Input {
    Input::Pointer {
        kind,
        x,
        y,
        button: 0,
        clicks: 0,
        modifiers,
    }
}

/// `(x, y)` in CSS pixels of the window, in `shown`'s content box.
fn local(shown: &Shown, (x, y): (f32, f32)) -> (f64, f64) {
    let Some(Space { from_window: m, .. }) = shown.space else {
        return (0., 0.);
    };
    let w = m[6] * x + m[7] * y + m[8];
    let (u, v) = (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]);
    (f64::from(u / w), f64::from(v / w))
}

/// Frame `view`'s [`Space`], as the last paint placed it.
fn space<D: DataSource>(p: &Presenter<D>, view: ViewId) -> Option<Space> {
    let kernel = p.host().kernel();
    let node = kernel.node(view)?;
    let painted = p.boxes.iter().find(|b| b.id == view && b.visible)?;
    let (left, top, width, height) = exact_kernel::svg::scene::content_box(kernel, &node);
    let local = painted.scroll_rect();
    let to_window = crate::paint::space::mul3(
        &painted.scroll_mapping()?,
        &[1., 0., local.0 + left, 0., 1., local.1 + top, 0., 0., 1.],
    );
    let from_window = crate::placement::inverse(to_window)?;
    Some(Space {
        size: [width, height],
        from_window,
    })
}
