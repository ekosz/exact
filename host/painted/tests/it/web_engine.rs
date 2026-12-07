//! An `iframe` whose engine the presenter drives itself and whose picture
//! it draws in its own paint (Linux), with a fake engine in place of WPE
//! WebKit: what crosses between them.

use exact_painted::presenter::PainterChoice;
use exact_painted::web_engine::{modifiers, pointer, told, Engine, Input, Taken, Tell, Told};
use exact_painted::Presenter;
use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;

/// What the presenter asked of the fake engine.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Open(u32),
    Create(u32),
    Show(u32, String, Option<String>, u32),
    Place(u32, [i32; 2], bool),
    Seen(bool),
    Post(u32, String),
    Input(u32, Input),
    Take(u32, bool),
    Destroy(u32),
}

/// A frame's picture as the fake has it: one colour, and what changed.
#[derive(Clone, Copy)]
struct Picture {
    size: (u32, u32),
    rgba: [u8; 4],
    changed: [i32; 4],
}

#[derive(Default)]
struct Shared {
    calls: Vec<Call>,
    tell: Option<Tell>,
    pictures: std::collections::BTreeMap<u32, Picture>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Shared>>);

impl Fake {
    fn calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.0.lock().unwrap().calls)
    }
    fn tell(&self, id: u32, document: u32, kind: u32, text: &str) {
        let tell = self.0.lock().unwrap().tell.clone().expect("opened");
        let text = text.into();
        tell(Told {
            id,
            document,
            kind,
            text,
        });
    }
    /// Frame `id` drew a picture of `size` in one colour, `changed` of it new.
    fn draw(&self, id: u32, size: (u32, u32), rgba: [u8; 4], changed: [i32; 4]) {
        let picture = Picture {
            size,
            rgba,
            changed,
        };
        self.0.lock().unwrap().pictures.insert(id, picture);
        self.tell(id, 0, told::FRAME, "");
    }
}

impl Engine for Fake {
    fn open(&mut self, _: &std::path::Path, _: &std::path::Path, flags: u32, tell: Tell) {
        let mut shared = self.0.lock().unwrap();
        shared.calls.push(Call::Open(flags));
        shared.tell = Some(tell);
    }
    fn create(&mut self, id: u32) {
        self.0.lock().unwrap().calls.push(Call::Create(id));
    }
    fn show(&mut self, id: u32, src: &str, sandbox: Option<&str>, document: u32) {
        let call = Call::Show(id, src.into(), sandbox.map(str::to_owned), document);
        self.0.lock().unwrap().calls.push(call);
    }
    fn place(&mut self, id: u32, size: [i32; 2], _: f32, shown: bool) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(Call::Place(id, size, shown));
    }
    fn seen(&mut self, seen: bool) {
        self.0.lock().unwrap().calls.push(Call::Seen(seen));
    }
    fn post(&mut self, id: u32, text: &str) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(Call::Post(id, text.into()));
    }
    fn input(&mut self, id: u32, input: &Input) {
        self.0
            .lock()
            .unwrap()
            .calls
            .push(Call::Input(id, input.clone()));
    }
    fn take(&mut self, id: u32, into: &mut Pixmap, whole: bool) -> Taken {
        let mut shared = self.0.lock().unwrap();
        shared.calls.push(Call::Take(id, whole));
        let Some(picture) = shared.pictures.remove(&id) else {
            return Taken::Nothing;
        };
        if (into.width(), into.height()) != picture.size {
            shared.pictures.insert(id, picture);
            return Taken::Size(picture.size.0, picture.size.1);
        }
        let color = tiny_skia::Color::from_rgba8(
            picture.rgba[0],
            picture.rgba[1],
            picture.rgba[2],
            picture.rgba[3],
        );
        into.fill(color);
        Taken::Copied(if whole {
            [0, 0, picture.size.0 as i32, picture.size.1 as i32]
        } else {
            picture.changed
        })
    }
    fn destroy(&mut self, id: u32) {
        self.0.lock().unwrap().calls.push(Call::Destroy(id));
    }
}

/// An app with a frame in a clipping, rounded box, a box painted over the
/// frame's corner, and a button on each side of the frame.
const APP: &str = r##"component App
  state heard = ""
  state shown = true
  state src = "https://example.com/"
  action got(text: string)
    heard = heard + "message " + text + ";"
  action loaded
    heard = heard + "load;"
  action closed
    heard = heard + "close;"
  action reply
    postMessage("one", "guest")
  action hide
    shown = false
  action move
    src = "https://example.org/"
  view
    column
      button "Before" press=reply testId="before" height=30
      if shown
        box width=200 height=100 border-radius=20 overflow="hidden" testId="clip"
          iframe id="guest" src=src sandbox="allow-scripts" load=loaded message=got close=closed width=300 height=100 testId="guest"
      button "Hide" press=hide testId="hide" height=30
      button "Move" press=move testId="move" height=30
      box position="absolute" top=30 left=150 width=50 height=20 background-color="#00ff00"
      text heard testId="heard"
"##;

fn boot(scale: f32) -> (Presenter<()>, Fake) {
    let plan = contract::compile(APP).unwrap();
    let (mut p, error) = Presenter::boot_with(
        &plan.encode(),
        (),
        (300., 400.),
        scale,
        std::path::PathBuf::new(),
        PainterChoice::Cpu,
    )
    .unwrap();
    assert!(error.is_none(), "{error:?}");
    let fake = Fake::default();
    let engine = fake.clone();
    p.serve_web_engine(
        Box::new(move || Ok(Box::new(engine) as Box<dyn Engine>)),
        std::path::PathBuf::new(),
        true,
        false,
    );
    p.frame();
    p.web_turn(true);
    fake.tell(0, 0, told::ENGINE_READY, "");
    p.web_turn(true);
    p.frame();
    p.web_turn(true);
    (p, fake)
}

fn node(p: &Presenter<()>, test_id: &str) -> u32 {
    let kernel = p.host().kernel();
    kernel
        .node_by_key(kernel.find_by_test_id(test_id)[0])
        .unwrap()
        .id
}

fn heard(p: &Presenter<()>) -> String {
    let kernel = p.host().kernel();
    let node = kernel
        .node_by_key(kernel.find_by_test_id("heard")[0])
        .unwrap();
    node.props
        .str(exact_kernel::PropId::Text)
        .unwrap_or_default()
        .to_owned()
}

fn tap(p: &mut Presenter<()>, test_id: &str) {
    p.tap(node(p, test_id)).unwrap();
    p.run_commands(|| ());
}

/// The engine is opened at the first frame, private under the agent; the
/// frame is made, shown its `src` as document 1, and placed at its content
/// box in device pixels once a paint put it there; the window is seen.
#[test]
fn a_frame_is_made_shown_and_placed_as_the_tree_has_it() {
    let (_, fake) = boot(2.);
    let calls = fake.calls();
    assert_eq!(
        calls[0],
        Call::Open(exact_painted::web_engine::PRIVATE),
        "{calls:?}"
    );
    assert!(calls.contains(&Call::Create(1)), "{calls:?}");
    let show = Call::Show(
        1,
        "https://example.com/".into(),
        Some("allow-scripts".into()),
        1,
    );
    assert!(calls.contains(&show), "{calls:?}");
    assert!(
        calls.contains(&Call::Place(1, [600, 200], true)),
        "{calls:?}"
    );
    assert!(calls.contains(&Call::Seen(true)), "{calls:?}");
}

/// The picture is drawn in the frame's content box as part of the paint:
/// clipped by its ancestor's box and rounded corner, and under what is
/// painted after it.
#[test]
fn a_picture_is_drawn_in_its_box_under_its_clips_and_below_later_paint() {
    let (mut p, fake) = boot(1.);
    fake.calls();
    fake.draw(1, (300, 100), [255, 0, 0, 255], [0, 0, 300, 100]);
    assert!(p.web_turn(true));
    assert!(p.dirty());
    let frame = p.frame();
    let at = |x: u32, y: u32| frame.pixel(x, y).unwrap().demultiply();
    let rgb = |x, y| {
        let c = at(x, y);
        (c.red(), c.green(), c.blue())
    };
    assert_eq!(rgb(100, 80), (255, 0, 0), "inside the frame");
    assert_eq!(rgb(160, 35), (0, 255, 0), "the box painted over it");
    assert_ne!(rgb(250, 80), (255, 0, 0), "clipped by its 200 px box");
    assert_ne!(rgb(1, 31), (255, 0, 0), "outside its box's rounded corner");
    // The first picture is taken whole, into pixels of its size.
    assert_eq!(fake.calls(), vec![Call::Take(1, true), Call::Take(1, true)]);
}

/// A frame that drew nothing new costs nothing: no take, no paint. A new
/// picture copies only what changed into the frame's kept pixels.
#[test]
fn an_unchanged_frame_costs_nothing_and_a_new_picture_only_its_change() {
    let (mut p, fake) = boot(1.);
    fake.draw(1, (300, 100), [255, 0, 0, 255], [0, 0, 300, 100]);
    p.web_turn(true);
    p.frame();
    fake.calls();
    assert!(!p.web_turn(true));
    assert!(!p.dirty());
    assert!(fake.calls().iter().all(|c| !matches!(c, Call::Take(..))));
    fake.draw(1, (300, 100), [0, 0, 255, 255], [10, 10, 20, 20]);
    assert!(p.web_turn(true));
    assert_eq!(fake.calls(), vec![Call::Take(1, false)]);
}

/// Each document a frame shows is numbered; what an earlier document told
/// is dropped, whenever it arrives.
#[test]
fn only_the_document_a_frame_shows_is_heard() {
    let (mut p, fake) = boot(1.);
    fake.tell(1, 1, told::LOAD, "");
    p.web_turn(true);
    assert_eq!(heard(&p), "load;");
    tap(&mut p, "move");
    p.web_turn(true);
    let show = Call::Show(
        1,
        "https://example.org/".into(),
        Some("allow-scripts".into()),
        2,
    );
    assert!(fake.calls().contains(&show));
    fake.tell(1, 1, told::MESSAGE, "stale");
    fake.tell(1, 1, told::CLOSE, "");
    fake.tell(1, 2, told::MESSAGE, "fresh");
    p.web_turn(true);
    assert_eq!(heard(&p), "load;message fresh;");
}

/// The app's post goes to its frame's engine view.
#[test]
fn the_apps_post_reaches_its_frame() {
    let (mut p, fake) = boot(1.);
    fake.calls();
    tap(&mut p, "before");
    p.web_turn(true);
    assert_eq!(fake.calls(), vec![Call::Post(1, "one".into())]);
}

/// The person's press in the frame is the frame's, at its own coordinates,
/// and gives it the keyboard; their keys follow it, and a press elsewhere
/// takes the keyboard back. The agent's tap on the frame is not input.
#[test]
fn the_persons_input_reaches_the_frame_and_the_agents_does_not() {
    let (mut p, fake) = boot(1.);
    fake.calls();
    p.tap(node(&p, "guest")).unwrap();
    p.run_commands(|| ());
    p.web_turn(true);
    assert!(fake.calls().iter().all(|c| !matches!(c, Call::Input(..))));
    assert!(!p.web_key("KeyA", "a", true), "no frame holds the keyboard");

    assert!(
        !p.web_pointer(pointer::MOVE, 50., 60., 0, 0),
        "a move is the page's too"
    );
    assert!(p.web_pointer(pointer::DOWN, 50., 60., 1, 1));
    assert!(p.web_pointer(pointer::UP, 50., 60., 1, 0));
    let calls = fake.calls();
    let down = Input::Pointer {
        kind: pointer::DOWN,
        x: 50.,
        y: 30.,
        button: 1,
        clicks: 1,
        modifiers: modifiers::BUTTON1,
    };
    assert!(
        calls.contains(&Call::Input(1, Input::Focus(true))),
        "{calls:?}"
    );
    assert!(calls.contains(&Call::Input(1, down)), "{calls:?}");
    assert!(p.web_key("KeyA", "a", true));
    let key = Input::Key {
        down: true,
        code: "KeyA".into(),
        key: "a".into(),
        modifiers: 0,
    };
    assert_eq!(fake.calls(), vec![Call::Input(1, key)]);
    assert!(p.web_wheel(50., 60., 0., 40.));
    assert!(
        !p.web_wheel(50., 140., 0., 40.),
        "the wheel off the frame is the page's"
    );

    // A press on the window's own drawing takes the keyboard back.
    assert!(!p.web_pointer(pointer::DOWN, 50., 145., 1, 1));
    assert!(fake.calls().contains(&Call::Input(1, Input::Focus(false))));
    assert!(!p.web_key("KeyA", "a", true));
}

/// Tab past the guest's last element gives the keyboard back, and the
/// page's next stop after the frame takes it, its ring shown.
#[test]
fn tab_out_of_the_frame_moves_on_from_it() {
    let (mut p, fake) = boot(1.);
    p.web_pointer(pointer::DOWN, 50., 60., 1, 1);
    p.web_pointer(pointer::UP, 50., 60., 1, 0);
    fake.calls();
    fake.tell(1, 0, told::GIVE_FOCUS, "next");
    p.web_turn(true);
    assert_eq!(p.focus(), Some(node(&p, "hide")));
    assert!(fake.calls().contains(&Call::Input(1, Input::Focus(false))));
    assert!(!p.web_key("Tab", "Tab", true));
}

/// A reload's frames are another session's, made anew in the same engine,
/// and a frame's engine view closes when its node goes.
#[test]
fn a_frame_closes_with_its_node_and_on_reload() {
    let (mut p, fake) = boot(1.);
    fake.calls();
    p.reload(&contract::compile(APP).unwrap().encode(), ())
        .unwrap();
    p.frame();
    p.web_turn(true);
    let calls = fake.calls();
    assert!(calls.contains(&Call::Destroy(1)), "{calls:?}");
    assert!(calls.contains(&Call::Create(2)), "{calls:?}");
    assert!(
        !calls.iter().any(|c| matches!(c, Call::Open(_))),
        "one engine: {calls:?}"
    );
    tap(&mut p, "hide");
    p.web_turn(true);
    assert_eq!(fake.calls(), vec![Call::Destroy(2)]);
}

/// A window that cannot be seen is told once, and again when it is seen.
#[test]
fn a_window_that_cannot_be_seen_is_told() {
    let (mut p, fake) = boot(1.);
    fake.calls();
    p.web_turn(false);
    p.web_turn(false);
    p.web_turn(true);
    assert_eq!(fake.calls(), vec![Call::Seen(false), Call::Seen(true)]);
}

/// An engine that is missing, or that stops, leaves every frame empty and
/// says why once; `tree` calls the frames unavailable, and nothing more is
/// asked of it.
#[test]
fn a_missing_or_failed_engine_says_why_once() {
    const LINE: &str =
        "iframe: WPE WebKit is unavailable: not here, so an iframe keeps its box and draws nothing";
    let plan = contract::compile(APP).unwrap();
    let (mut p, _) = Presenter::<()>::boot_with(
        &plan.encode(),
        (),
        (300., 400.),
        1.,
        std::path::PathBuf::new(),
        PainterChoice::Cpu,
    )
    .unwrap();
    p.serve_web_engine(
        Box::new(|| Err("not here".into())),
        std::path::PathBuf::new(),
        true,
        false,
    );
    for _ in 0..3 {
        p.frame();
        p.web_turn(true);
    }
    let journal = p.host().runner().journal().collect::<Vec<_>>().join("\n");
    assert_eq!(journal.matches(LINE).count(), 1, "{journal}");
    let tree = exact_painted::agent::handle(&mut p, r#"{"op":"tree"}"#);
    assert!(tree.contains("\"unavailable\":true"), "{tree}");

    let (mut p, fake) = boot(1.);
    fake.draw(1, (300, 100), [255, 0, 0, 255], [0, 0, 300, 100]);
    fake.tell(0, 0, told::ENGINE_FAILED, "its web process ended");
    p.web_turn(true);
    let frame = p.frame();
    let c = frame.pixel(100, 80).unwrap().demultiply();
    assert_ne!(
        (c.red(), c.green(), c.blue()),
        (255, 0, 0),
        "no picture is drawn"
    );
    let journal = p.host().runner().journal().collect::<Vec<_>>().join("\n");
    assert!(
        journal.contains("WPE WebKit is unavailable: its web process ended"),
        "{journal}"
    );
    assert!(fake.calls().contains(&Call::Destroy(1)));
    tap(&mut p, "move");
    p.web_turn(true);
    assert!(fake.calls().is_empty());
}

/// The cursor a guest asks for is the window's over its frame, and only there.
#[test]
fn the_guests_cursor_is_the_windows_over_its_frame() {
    let (mut p, fake) = boot(1.);
    assert_eq!(p.cursor_at(50., 60.), exact_kernel::Cursor::Auto);
    fake.tell(1, 0, told::CURSOR, "text");
    p.web_turn(true);
    assert_eq!(p.cursor_at(50., 60.), exact_kernel::Cursor::Text);
    assert_eq!(p.cursor_at(50., 145.), exact_kernel::Cursor::Auto);
}

/// Frames under a toggled display, a field the app can focus, and frames
/// scaled and turned about their top-left corners.
const FOCUS: &str = r##"component App
  state hidden = false
  state draft = ""
  action hide
    hidden = true
  action field
    focus("name")
  action write(text: string)
    draft = text
  view
    column
      button "Hide" press=hide testId="hide" height=30
      button "Field" press=field testId="field" height=30
      input id="name" value=draft input=write testId="name" height=30
      box display=(hidden ? "none" : "block") height=100
        iframe id="guest" src="https://example.com/" width=300 height=100 testId="guest"
      iframe id="scaled" src="https://example.org/" position="absolute" left=0 top=200 width=100 height=50 scale=2 transform-origin="0 0" testId="scaled"
      iframe id="turned" src="https://example.net/" position="absolute" left=300 top=200 width=100 height=50 rotate="90deg" transform-origin="0 0" testId="turned"
"##;

fn boot_with(source: &str) -> (Presenter<()>, Fake) {
    let plan = contract::compile(source).unwrap();
    let (mut p, error) = Presenter::boot_with(
        &plan.encode(),
        (),
        (400., 400.),
        1.,
        std::path::PathBuf::new(),
        PainterChoice::Cpu,
    )
    .unwrap();
    assert!(error.is_none(), "{error:?}");
    let fake = Fake::default();
    let engine = fake.clone();
    p.serve_web_engine(
        Box::new(move || Ok(Box::new(engine) as Box<dyn Engine>)),
        std::path::PathBuf::new(),
        true,
        false,
    );
    p.frame();
    p.web_turn(true);
    p.frame();
    p.web_turn(true);
    (p, fake)
}

/// The id the engine was given for the frame that shows `src`.
fn frame_id(calls: &[Call], src: &str) -> u32 {
    calls
        .iter()
        .find_map(|c| match c {
            Call::Show(id, shown, ..) if shown == src => Some(*id),
            _ => None,
        })
        .unwrap()
}

/// A frame that becomes hidden gives the keyboard back, and its guest hears
/// the blur; the next key is the page's.
#[test]
fn a_hidden_frame_gives_the_keyboard_back() {
    let (mut p, fake) = boot_with(FOCUS);
    let guest = frame_id(&fake.calls(), "https://example.com/");
    assert!(p.web_pointer(pointer::DOWN, 50., 140., 1, 1));
    assert!(p.web_pointer(pointer::UP, 50., 140., 1, 0));
    assert!(p.web_key("KeyA", "a", true));
    fake.calls();
    tap(&mut p, "hide");
    p.frame();
    p.web_turn(true);
    assert!(fake
        .calls()
        .contains(&Call::Input(guest, Input::Focus(false))));
    assert!(!p.web_key("KeyB", "b", true));
}

/// The app's own focus moving to a field takes the keyboard from the frame
/// at once, before any key reaches the guest.
#[test]
fn the_apps_focus_takes_the_keyboard_from_a_frame() {
    let (mut p, fake) = boot_with(FOCUS);
    let guest = frame_id(&fake.calls(), "https://example.com/");
    assert!(p.web_pointer(pointer::DOWN, 50., 140., 1, 1));
    assert!(p.web_pointer(pointer::UP, 50., 140., 1, 0));
    tap(&mut p, "field");
    assert_eq!(p.focus(), Some(node(&p, "name")));
    assert!(!p.web_key("KeyB", "b", true), "the field's key");
    let calls = fake.calls();
    assert!(
        calls.contains(&Call::Input(guest, Input::Focus(false))),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::Input(_, Input::Key { .. }))),
        "{calls:?}"
    );
}

/// A modifier pressed or released while a frame holds the keyboard is held
/// or let go in the presenter too, so the guest's keys carry it and none is
/// left held.
#[test]
fn a_frames_keys_carry_the_modifiers_held() {
    let (mut p, fake) = boot_with(FOCUS);
    let guest = frame_id(&fake.calls(), "https://example.com/");
    assert!(p.web_pointer(pointer::DOWN, 50., 140., 1, 1));
    assert!(p.web_pointer(pointer::UP, 50., 140., 1, 0));
    fake.calls();
    assert!(p.web_key("ControlLeft", "Control", true));
    assert!(p.web_key("KeyA", "a", true));
    assert!(p.web_key("ControlLeft", "Control", false));
    assert!(!p.modifiers().ctrl, "released in the guest");
    let keys: Vec<_> = (fake.calls().into_iter())
        .filter_map(|c| match c {
            Call::Input(
                id,
                Input::Key {
                    code, modifiers, ..
                },
            ) if id == guest => Some((code, modifiers)),
            _ => None,
        })
        .collect();
    assert_eq!(
        keys,
        [
            ("ControlLeft".to_owned(), modifiers::CONTROL),
            ("KeyA".to_owned(), modifiers::CONTROL),
            ("ControlLeft".to_owned(), 0)
        ]
    );
}

/// A scaled or turned frame keeps its own size as its page's: the transform
/// moves and scales its picture, and a press maps back into its box.
#[test]
fn a_transformed_frame_keeps_its_size_and_maps_input_back() {
    let (mut p, fake) = boot_with(FOCUS);
    let calls = fake.calls();
    let (scaled, turned) = (
        frame_id(&calls, "https://example.org/"),
        frame_id(&calls, "https://example.net/"),
    );
    assert!(
        calls.contains(&Call::Place(scaled, [100, 50], true)),
        "{calls:?}"
    );
    assert!(
        calls.contains(&Call::Place(turned, [100, 50], true)),
        "{calls:?}"
    );
    // At 2×, the window's (100, 260) is the frame's (50, 30).
    assert!(p.web_pointer(pointer::DOWN, 100., 260., 1, 1));
    p.web_pointer(pointer::UP, 100., 260., 1, 0);
    // Turned a quarter about (300, 200), the window's (290, 220) is its (20, 10).
    assert!(p.web_pointer(pointer::DOWN, 290., 220., 1, 1));
    let presses: Vec<_> = (fake.calls().into_iter())
        .filter_map(|c| match c {
            Call::Input(
                id,
                Input::Pointer {
                    kind: pointer::DOWN,
                    x,
                    y,
                    ..
                },
            ) => Some((id, x.round(), y.round())),
            _ => None,
        })
        .collect();
    assert_eq!(presses, [(scaled, 50., 30.), (turned, 20., 10.)]);
}

/// The person's pointer, lost while a press in a frame holds it, ends the
/// guest's press with a release outside its view (no click) and a leave;
/// the frame holds the pointer no more. A press in a frame that becomes
/// hidden ends the same way.
#[test]
fn a_lost_pointer_ends_a_frames_press_without_a_click() {
    let (mut p, fake) = boot_with(FOCUS);
    let guest = frame_id(&fake.calls(), "https://example.com/");
    let ended = |calls: &[Call]| {
        let outside = |kind| Input::Pointer {
            kind,
            x: -1.,
            y: -1.,
            button: if kind == pointer::UP { 1 } else { 0 },
            clicks: 0,
            modifiers: 0,
        };
        calls.contains(&Call::Input(guest, outside(pointer::UP)))
            && calls.contains(&Call::Input(guest, outside(pointer::LEAVE)))
    };
    assert!(!p.web_pointer(pointer::MOVE, 50., 140., 0, 0));
    assert!(p.web_pointer(pointer::DOWN, 50., 140., 1, 1));
    fake.calls();
    p.pointer_lost(0.).unwrap();
    assert!(ended(&fake.calls()));
    // Over the page now: nothing reaches the guest, and no release is its.
    assert!(!p.web_pointer(pointer::MOVE, 50., 10., 0, 0));
    assert!(!p.web_pointer(pointer::UP, 50., 10., 1, 0));
    assert!(fake.calls().is_empty());

    assert!(p.web_pointer(pointer::DOWN, 50., 140., 1, 1));
    fake.calls();
    tap(&mut p, "hide");
    p.frame();
    p.web_turn(true);
    assert!(ended(&fake.calls()));
    assert!(!p.web_pointer(pointer::UP, 50., 140., 1, 0));
}
