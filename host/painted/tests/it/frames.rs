//! An `iframe` on a host whose reader hosts no web view.

use exact_painted::presenter::PainterChoice;
use exact_painted::Presenter;

fn journal(p: &Presenter<()>) -> String {
    p.host().runner().journal().collect::<Vec<_>>().join("\n")
}

/// The frame keeps its box and draws nothing, and the journal says so once,
/// when the first frame mounts.
#[test]
fn an_iframe_no_reader_shows_is_said_once_in_the_journal() {
    const LINE: &str = "iframe: this host has no web engine";
    let plan = contract::compile(
        r#"component App
  state open = false
  action show
    open = true
  view
    column
      button "Open" press=show testId="open" height=30
      if open
        iframe src="https://example.com/" width=300 height=100
        iframe src="https://example.org/" width=300 height=100
"#,
    )
    .unwrap();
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
    p.frame();
    let said = |p: &Presenter<()>| journal(p).matches(LINE).count();
    assert_eq!(said(&p), 0, "{}", journal(&p));
    let kernel = p.host().kernel();
    let open = kernel
        .node_by_key(kernel.find_by_test_id("open")[0])
        .unwrap()
        .id;
    p.tap(open).unwrap();
    p.frame();
    // A later frame does not say it again, nor does the second iframe.
    p.frame();
    assert_eq!(said(&p), 1, "{}", journal(&p));

    // A replaced host starts a fresh journal and says it once again.
    let reloaded = contract::compile(
        r#"component App
  view
    iframe src="https://example.com/" width=300 height=100
"#,
    )
    .unwrap();
    p.reload(&reloaded.encode(), ()).unwrap();
    p.frame();
    p.frame();
    assert_eq!(said(&p), 1, "{}", journal(&p));
}

/// An app whose frames a host shows in web views of its own.
const HOSTED: &str = r#"component App
  state heard = ""
  state shown = true
  action got(text: string)
    heard = heard + "message " + text + ";"
  action loaded
    heard = heard + "load;"
  action closed
    heard = heard + "close;"
  action failed(e: FrameNavigation)
    heard = heard + e.error + ";"
  action refused(message: string)
    heard = heard + "error " + message + ";"
  action reply
    postMessage("one", "guest")
    postMessage("two", "guest")
  action hide
    shown = false
  view
    column
      button "Reply" press=reply testId="reply" height=30
      button "Hide" press=hide testId="hide" height=30
      iframe id="guest" src="https://example.com/" sandbox="allow-scripts" load=loaded message=got close=closed error=refused width=300 height=100 testId="guest"
      box width=200 height=40 overflow="hidden"
        iframe src="data:text/html,x" width=300 height=100 testId="clipped"
      if shown
        iframe id="tab" src="https://example.org/" partition="persist:a" navigateerror=failed width=300 height=100 testId="tab"
      text heard testId="heard"
"#;

fn hosted() -> Presenter<()> {
    hosted_with(HOSTED)
}

fn hosted_with(source: &str) -> Presenter<()> {
    let plan = contract::compile(source).unwrap();
    let (mut p, error) = Presenter::boot_with(
        &plan.encode(),
        (),
        (400., 600.),
        1.,
        std::path::PathBuf::new(),
        PainterChoice::Cpu,
    )
    .unwrap();
    assert!(error.is_none(), "{error:?}");
    p.serve_web_frames();
    p.frame();
    p
}

fn node(p: &Presenter<()>, test_id: &str) -> (u32, exact_kernel::NodeKey) {
    let kernel = p.host().kernel();
    let node = kernel
        .node_by_key(kernel.find_by_test_id(test_id)[0])
        .unwrap();
    (node.id, node.key)
}

fn heard(p: &Presenter<()>) -> String {
    let kernel = p.host().kernel();
    let key = kernel.find_by_test_id("heard")[0];
    let node = kernel.node_by_key(key).unwrap();
    let text = node.props.str(exact_kernel::PropId::Text);
    text.unwrap_or_default().to_owned()
}

fn tap(p: &mut Presenter<()>, test_id: &str) {
    let (id, _) = node(p, test_id);
    p.tap(id).unwrap();
    p.run_commands(|| ());
    p.frame();
}

/// Each live unpartitioned frame is told with what it shows, its content
/// box in device pixels, and the part its ancestors' clips leave visible.
#[test]
fn a_host_is_told_where_each_frame_is_and_what_it_shows() {
    let mut p = hosted();
    let frames = p.web_frames(2.);
    let (guest, guest_key) = node(&p, "guest");
    let (clipped, _) = node(&p, "clipped");
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert_eq!((frames[0].view, frames[0].key), (guest, guest_key));
    assert_eq!(frames[0].src, "https://example.com/");
    assert_eq!(frames[0].sandbox.as_deref(), Some("allow-scripts"));
    let place = frames[0].place.unwrap();
    // Below two 30 px buttons, at twice the CSS pixels.
    assert_eq!(place.content, [0, 120, 600, 200]);
    assert_eq!(place.visible, place.content);
    assert_eq!(frames[1].view, clipped);
    assert_eq!(frames[1].sandbox, None);
    let place = frames[1].place.unwrap();
    assert_eq!(place.content, [0, 320, 600, 200]);
    // The 200 × 40 box clips it.
    assert_eq!(place.visible, [0, 320, 400, 80]);

    // A reload's frames are another session's, so the host makes their web
    // views anew; what it learned of its engine stands.
    p.web_engine(Ok(()));
    p.reload(&contract::compile(HOSTED).unwrap().encode(), ())
        .unwrap();
    p.frame();
    let reloaded = p.web_frames(2.);
    assert_ne!(reloaded[0].session, frames[0].session);
    assert!(p.web_frames_shown());
}

/// Until the host says whether its engine runs, no absence is said; one
/// that does not run is said once, with why, and `tree` calls each frame
/// unavailable. One that runs says nothing, and the frames are available.
#[test]
fn the_absence_line_waits_for_the_engine_and_says_why() {
    const LINE: &str =
        "iframe: WebView2 is not installed, so an iframe keeps its box and draws nothing";
    let mut p = hosted();
    let said = |p: &Presenter<()>| journal(p).matches(LINE).count();
    assert_eq!(said(&p), 0, "{}", journal(&p));
    assert!(!journal(&p).contains("no web engine"), "{}", journal(&p));
    p.web_engine(Err("WebView2 is not installed".into()));
    p.frame();
    p.web_engine(Err("WebView2 is not installed".into()));
    p.frame();
    assert_eq!(said(&p), 1, "{}", journal(&p));
    let tree = exact_painted::agent::handle(&mut p, r#"{"op":"tree"}"#);
    assert!(tree.contains("\"unavailable\":true"), "{tree}");

    let mut p = hosted();
    p.web_engine(Ok(()));
    p.frame();
    assert!(!journal(&p).contains("keeps its box"), "{}", journal(&p));
    for (frame, unavailable) in [("guest", false), ("clipped", false), ("tab", true)] {
        assert_eq!(
            tree_row(&mut p, frame)["unavailable"].as_bool(),
            unavailable.then_some(true),
            "{frame}"
        );
    }
}

/// `tree`'s row for the node with `test_id`.
fn tree_row(p: &mut Presenter<()>, test_id: &str) -> serde_json::Value {
    let tree = exact_painted::agent::handle(p, r#"{"op":"tree"}"#);
    let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
    let mut rows = vec![tree];
    while let Some(row) = rows.pop() {
        if row["props"]["testId"] == test_id {
            return row;
        }
        if let Some(children) = row["children"].as_array() {
            rows.extend(children.iter().cloned());
        }
        if let Some(nodes) = row["nodes"].as_array() {
            rows.extend(nodes.iter().cloned());
        }
    }
    panic!("no {test_id} in the tree");
}

/// The web view's `load`, `message`, `close` and `error` reach the frame
/// they were made for, and nothing reaches a renewed allocation or a
/// replaced session.
#[test]
fn what_the_web_view_hears_reaches_only_its_frame() {
    use exact_painted::presenter::WebFrameHeard::{Close, Error, Load, Message};
    let mut p = hosted();
    p.web_engine(Ok(()));
    let frame = p.web_frames(1.).remove(0);
    let (view, key, session) = (frame.view, frame.key, frame.session);
    let stale = exact_kernel::NodeKey {
        generation: key.generation.wrapping_add(1),
        ..key
    };
    assert!(!p.web_frame_heard(view, stale, session, Load));
    assert!(!p.web_frame_heard(view, key, session.wrapping_add(1), Close));
    // The partitioned frame's refusal, and nothing of what the guest heard.
    assert_eq!(heard(&p), "NotSupportedError;");
    assert!(p.web_frame_heard(view, key, session, Load));
    assert!(p.web_frame_heard(view, key, session, Message("hi".into())));
    assert!(p.web_frame_heard(view, key, session, Close));
    assert!(p.web_frame_heard(view, key, session, Error("app:/x refused".into())));
    p.frame();
    assert_eq!(
        heard(&p),
        "NotSupportedError;load;message hi;close;error app:/x refused;"
    );
    // A frame with no handler for what it heard takes nothing.
    let clipped = p.web_frames(1.).remove(1);
    assert!(!p.web_frame_heard(clipped.view, clipped.key, clipped.session, Close));
}

/// The app's posts reach the host in order, for their frame.
#[test]
fn the_apps_posts_reach_the_host_in_order() {
    let mut p = hosted();
    p.web_engine(Ok(()));
    tap(&mut p, "reply");
    let (guest, key) = node(&p, "guest");
    let posts = p.take_web_posts();
    assert_eq!(
        posts,
        [
            (guest, key, "one".to_owned()),
            (guest, key, "two".to_owned())
        ]
    );
    assert!(p.take_web_posts().is_empty());
}

/// A partitioned frame is not loaded: its `navigateerror` and the journal
/// say so once while it stays, and it is not among the frames shown.
#[test]
fn a_partitioned_frame_is_refused_once() {
    // The host's name is the presenter's to give (Windows on Windows).
    let said = |p: &Presenter<()>| {
        (journal(p).lines())
            .filter(|l| l.contains("iframe tab: partition \"persist:a\": "))
            .filter(|l| {
                l.ends_with(" does not yet keep an iframe's partition, so the frame is not loaded")
            })
            .count()
    };
    let mut p = hosted();
    p.web_engine(Ok(()));
    for _ in 0..3 {
        let frames = p.web_frames(1.);
        assert!(frames.iter().all(|f| f.view != node(&p, "tab").0));
        p.frame();
    }
    assert_eq!(heard(&p), "NotSupportedError;");
    assert_eq!(said(&p), 1, "{}", journal(&p));
    tap(&mut p, "hide");
    assert_eq!(p.web_frames(1.).len(), 2);
    assert_eq!(said(&p), 1, "{}", journal(&p));
}

/// A frame the web view focused holds the keyboard: no painted node keeps it.
#[test]
fn a_focused_web_view_takes_the_keyboard_from_the_page() {
    use exact_painted::presenter::WebFrameHeard::Focused;
    let mut p = hosted();
    p.web_engine(Ok(()));
    let (reply, _) = node(&p, "reply");
    p.tap(reply).unwrap();
    p.frame();
    assert_eq!(p.focus(), Some(reply));
    let frame = p.web_frames(1.).remove(0);
    assert!(p.web_frame_heard(frame.view, frame.key, frame.session, Focused(true)));
    assert_eq!(p.focus(), None);
    assert!(p.web_frame_heard(frame.view, frame.key, frame.session, Focused(false)));
}

/// Which frames are live, and what each shows, follows the tree with no
/// paint between: a frame whose node went is gone, a changed `src` is the
/// new one, and a replaced runner's frames are another session's, so a host
/// whose window draws nothing still follows them.
#[test]
fn which_frames_are_live_and_what_they_show_needs_no_paint() {
    let mut p = hosted();
    p.web_engine(Ok(()));
    let ids = |p: &mut Presenter<()>| {
        (p.web_frames(1.).into_iter())
            .map(|f| (f.view, f.key, f.session, f.src))
            .collect::<Vec<_>>()
    };
    let (guest, guest_key) = node(&p, "guest");
    let (clipped, clipped_key) = node(&p, "clipped");
    let session = p.web_frames(1.)[0].session;
    let data = "data:text/html,x".to_owned();
    assert_eq!(
        ids(&mut p),
        [
            (guest, guest_key, session, "https://example.com/".to_owned()),
            (clipped, clipped_key, session, data.clone()),
        ]
    );
    let moved = HOSTED.replace("https://example.com/", "https://example.net/");
    p.reload(&contract::compile(&moved).unwrap().encode(), ())
        .unwrap();
    let after = ids(&mut p);
    assert_eq!(after.len(), 2);
    assert!(after.iter().all(|f| f.2 != session));
    assert_eq!(after[0].3, "https://example.net/");
    let plain = contract::compile("component App\n  view\n    text \"no frame\"\n").unwrap();
    p.reload(&plain.encode(), ()).unwrap();
    assert!(p.web_frames(1.).is_empty());
}

/// Tab past a web view's last element goes on to the page's next stop after
/// the frame, and Shift+Tab before its first to the stop before it, as Tab
/// leaves an `<iframe>`.
#[test]
fn tab_out_of_a_web_view_goes_on_from_the_frame() {
    use exact_painted::presenter::WebFrameHeard::{FocusLeft, Focused};
    let mut p = hosted_with(
        r#"component App
  view
    column
      button "Start" testId="start" height=30
      button "Before" testId="before" height=30
      iframe src="https://example.com/" width=300 height=100
      button "After" testId="after" height=30
      button "End" testId="end" height=30
"#,
    );
    p.web_engine(Ok(()));
    let frame = p.web_frames(1.).remove(0);
    for (backward, to) in [(false, "after"), (true, "before")] {
        assert!(p.web_frame_heard(frame.view, frame.key, frame.session, Focused(true)));
        assert_eq!(p.focus(), None);
        let left = FocusLeft { backward };
        assert!(p.web_frame_heard(frame.view, frame.key, frame.session, left));
        assert_eq!(p.focus(), Some(node(&p, to).0), "{to}");
    }
}

/// Tab out of a web view is keyboard input the presenter never saw: the stop
/// it lands on shows its focus ring, though the last input here was a pointer's.
#[test]
fn tab_out_of_a_web_view_shows_the_focus_ring() {
    use exact_painted::presenter::WebFrameHeard::{FocusLeft, Focused};
    let mut p = hosted_with(
        r#"component App
  view
    column
      iframe src="https://example.com/" width=300 height=100
      button "After" testId="after" height=30
"#,
    );
    p.web_engine(Ok(()));
    let frame = p.web_frames(1.).remove(0);
    let after = node(&p, "after").0;
    p.tap(after).unwrap();
    assert_eq!(p.focus(), Some(after));
    let pressed = p.frame().data().to_vec();
    assert!(p.web_frame_heard(frame.view, frame.key, frame.session, Focused(true)));
    let left = FocusLeft { backward: false };
    assert!(p.web_frame_heard(frame.view, frame.key, frame.session, left));
    assert_eq!(p.focus(), Some(after));
    assert!(p.frame().data() != pressed.as_slice(), "no focus ring");
}

/// A refusal whose handler changes another partitioned frame does not
/// refuse that frame as it was: it is refused once, as it is now.
#[test]
fn a_frame_an_earlier_refusal_changed_is_refused_as_it_is_now() {
    let mut p = hosted_with(
        r#"component App
  state heard = ""
  state second = "https://example.org/"
  action firstFailed(e: FrameNavigation)
    heard = heard + "first;"
    second = "https://example.net/"
  action secondFailed(e: FrameNavigation)
    heard = heard + "second;"
  view
    column
      iframe src="https://example.com/" partition="persist:a" navigateerror=firstFailed width=300 height=100
      iframe src=second partition="persist:b" navigateerror=secondFailed width=300 height=100
      text heard testId="heard"
"#,
    );
    p.web_engine(Ok(()));
    for _ in 0..3 {
        assert!(p.web_frames(1.).is_empty());
        p.frame();
    }
    assert_eq!(heard(&p), "first;second;");
}
