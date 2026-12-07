//! An iframe's web view through the carrier's turns, with the stand-in for
//! `exact_web.dll` (`web_fake.rs`): the web views follow what the presenter
//! commits while the window paints nothing (`App::reconcile_web`).
use super::*;
use crate::web::fake;
use exact_painted::presenter::WebFramePlace;

pub(super) fn run(events: &ActiveEventLoop, proxy: EventLoopProxy<crate::accessibility::Event>) {
    a_web_view_hides_and_shows_with_the_window(events, proxy.clone());
    a_frame_the_idle_work_removes_closes_before_the_loop_sleeps(events, proxy.clone());
    a_frame_a_presentation_removes_closes_before_the_loop_sleeps(events, proxy.clone());
    a_post_after_a_src_change_reaches_the_new_document_only(events, proxy.clone());
    a_frame_mounted_unseen_loads_hidden_and_takes_posts_as_any(events, proxy.clone());
    a_message_after_one_that_changes_src_is_not_heard(events, proxy.clone());
    a_refused_src_on_a_frame_that_showed_a_page_is_heard(events, proxy.clone());
    a_frames_focus_outlasts_another_frames_late_blur(events, proxy.clone());
    tab_out_of_a_frame_moves_on_in_its_direction(events, proxy);
}

const PLACE: WebFramePlace = WebFramePlace {
    content: [0, 0, 100, 50],
    visible: [0, 0, 100, 50],
};

/// A frame whose web view the stand-in shows, in a minimised app on `plan`;
/// `prepare` runs before the first paint.
fn framed(
    proxy: EventLoopProxy<crate::accessibility::Event>,
    plan: &str,
    prepare: impl FnOnce(&mut Presenter<()>),
) -> App<()> {
    let plan = contract::compile(plan).unwrap().encode();
    let mut app = windowless_app(proxy, &plan);
    let p = app.presenter.as_mut().unwrap();
    // As `Frames::start` and a running engine leave it.
    p.serve_web_frames();
    p.web_engine(Ok(()));
    prepare(p);
    p.frame();
    let frame = p.web_frames(1.).remove(0);
    app.web.fake_frame(&frame, PLACE);
    fake::take();
    app
}

/// A turn as the loop ends one, and what it asked of the web views.
fn turn(events: &ActiveEventLoop, app: &mut App<()>) -> Vec<String> {
    app.about_to_wait::<false>(events);
    fake::take()
}

/// Minimised or hidden, the window paints nothing, and its web view is
/// hidden all the same; seen again, it shows at its place, which did not
/// change. A turn that changes nothing asks nothing.
fn a_web_view_hides_and_shows_with_the_window(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = "component App\n  view\n    iframe src=\"about:blank\" width=100 height=50\n";
    let mut app = framed(proxy, plan, |_| ());
    assert!(turn(events, &mut app).is_empty());
    app.minimized = true;
    assert_eq!(turn(events, &mut app), ["place 1 0"]);
    assert!(turn(events, &mut app).is_empty());
    app.minimized = false;
    assert_eq!(turn(events, &mut app), ["place 1 1"]);
    app.hidden = true;
    assert_eq!(turn(events, &mut app), ["place 1 0"]);
    app.hidden = false;
    assert_eq!(turn(events, &mut app), ["place 1 1"]);
}

/// The idle work runs late in a turn; its removal of a frame closes the
/// frame's web view in that same turn, though the minimised window draws
/// nothing and nothing else wakes the loop.
fn a_frame_the_idle_work_removes_closes_before_the_loop_sleeps(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  state shown = true
  action remove
    shown = false
  task idle mount
    after(20, remove, wait=idle, max=60000)
  view
    column
      if shown
        iframe src="about:blank" width=100 height=50
"#;
    let mut app = framed(proxy, plan, |_| ());
    app.minimized = true;
    app.started = Instant::now() - Duration::from_millis(23);
    let started = app.started;
    let p = app.presenter.as_mut().unwrap();
    p.set_live_clock(Some(exact_painted::presenter::wall_since(started)));
    assert_eq!(turn(events, &mut app), ["destroy 1"]);
    let runner = app.presenter.as_ref().unwrap().host().runner();
    assert_eq!(
        runner.slot("shown"),
        Some(&exact_runner::Value::Bool(false))
    );
}

/// A picture's presentation, heard after the turn's timers and commands,
/// commits `exactPage().presented`, which removes a frame; its web view
/// closes in that same turn.
fn a_frame_a_presentation_removes_closes_before_the_loop_sleeps(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"shape Page
  presented: bool

component App
  resource page = exactPage() as shape Page
  view
    column
      if not page.presented
        iframe src="about:blank" width=100 height=50
"#;
    // A display host's runner awaits its first picture's present.
    let was = exact_runner::page::set_awaits_present(true);
    let mut app = framed(proxy, plan, |p| p.presents_pictures(true));
    exact_runner::page::set_awaits_present(was);
    let carried = app.presenter.as_mut().unwrap().picture_carried();
    let started = app.started;
    app.presents.wait_for_test(carried, 1, 0., 0., started);
    app.minimized = true;
    assert_eq!(turn(events, &mut app), ["destroy 1"]);
}

/// While the window paints nothing, a change of the frame's `src` serves the
/// new document before the post the same action makes reaches it, and what
/// the old document told that was not yet applied is not the frame's any
/// more.
fn a_post_after_a_src_change_reaches_the_new_document_only(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  state src = "deck/a.html"
  state heard = ""
  action change
    src = "deck/b.html"
    postMessage("for b", "guest")
  action got(text: string)
    heard = heard + text
  task idle mount
    after(20, change, wait=idle, max=60000)
  view
    column
      iframe id="guest" src=src message=got width=100 height=50
"#;
    let mut app = framed(proxy, plan, |_| ());
    app.minimized = true;
    app.web.fake_told(1, crate::web::MESSAGE, "from a");
    app.started = Instant::now() - Duration::from_millis(23);
    let started = app.started;
    let p = app.presenter.as_mut().unwrap();
    p.set_live_clock(Some(exact_painted::presenter::wall_since(started)));
    assert_eq!(turn(events, &mut app), ["src 1 deck/b.html", "place 1 0"]);
    // The action's post is a command, which the next turn runs: the new
    // document's, as the old one's channel closed with its source.
    assert_eq!(turn(events, &mut app), ["post 1 for b"]);
    let runner = app.presenter.as_ref().unwrap().host().runner();
    assert_eq!(
        runner.slot("src"),
        Some(&exact_runner::Value::str("deck/b.html"))
    );
    assert_eq!(runner.slot("heard"), Some(&exact_runner::Value::str("")));
}

/// A frame mounted while the window paints nothing gets its web view at
/// once, hidden, its guest loading; the app's post to it goes to the web
/// view as any frame's does, which lets it in once the guest loaded or spoke
/// (`document::Channel::takes_posts`) and drops it before.
fn a_frame_mounted_unseen_loads_hidden_and_takes_posts_as_any(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  state late = false
  action mount
    late = true
    postMessage("hello", "late")
  task idle mount
    after(20, mount, wait=idle, max=60000)
  view
    column
      iframe src="deck/first.html" width=100 height=50
      if late
        iframe id="late" src="deck/late.html" width=100 height=50
"#;
    let mut app = framed(proxy, plan, |_| ());
    app.minimized = true;
    app.started = Instant::now() - Duration::from_millis(23);
    let started = app.started;
    let p = app.presenter.as_mut().unwrap();
    p.set_live_clock(Some(exact_painted::presenter::wall_since(started)));
    assert_eq!(
        turn(events, &mut app),
        [
            "src 2 deck/late.html",
            "place 2 0",
            "place 1 0",
            "place 2 0"
        ]
    );
    assert_eq!(turn(events, &mut app), ["post 2 hello"]);
}

/// Two messages wait from the frame's document, and the first one's
/// handler changes its `src`: the web view serves the new document before
/// the second is judged, which the old document told and so is not heard.
fn a_message_after_one_that_changes_src_is_not_heard(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  state src = "deck/a.html"
  state heard = ""
  action got(text: string)
    heard = heard + text
    src = "deck/b.html"
  view
    column
      iframe src=src message=got width=100 height=50
"#;
    let mut app = framed(proxy, plan, |_| ());
    app.web.fake_told(1, crate::web::MESSAGE, "one");
    app.web.fake_told(1, crate::web::MESSAGE, "two");
    assert_eq!(turn(events, &mut app), ["src 1 deck/b.html"]);
    let runner = app.presenter.as_ref().unwrap().host().runner();
    assert_eq!(runner.slot("heard"), Some(&exact_runner::Value::str("one")));
}

/// A frame that showed a page is given a `src` the web view refuses, which
/// it tells as the host sets it: the app's `error` handler hears it once,
/// and the journal says why.
fn a_refused_src_on_a_frame_that_showed_a_page_is_heard(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  state src = "deck/a.html"
  state errors = 0
  state said = ""
  action go(text: string)
    src = "app:/data/page.html"
  action refused(message: string)
    errors = errors + 1
    said = message
  view
    column
      iframe src=src message=go error=refused width=100 height=50
"#;
    let why = "app:/data/page.html: Windows does not yet show an app file in an iframe";
    let line = format!("iframe: {why}");
    let mut app = framed(proxy, plan, |_| ());
    let told = [(crate::web::LOG, line.as_str()), (crate::web::ERROR, why)];
    fake::on_src("app:/data/page.html", &told);
    app.web.fake_told(1, crate::web::MESSAGE, "go");
    assert_eq!(turn(events, &mut app), ["src 1 app:/data/page.html"]);
    assert!(turn(events, &mut app).is_empty());
    let runner = app.presenter.as_ref().unwrap().host().runner();
    assert_eq!(
        runner.slot("errors"),
        Some(&exact_runner::Value::Number(1.0))
    );
    assert_eq!(runner.slot("said"), Some(&exact_runner::Value::str(why)));
    assert!(
        runner.journal().any(|l| l.contains(&line)),
        "the journal says why"
    );
}

/// Focus moving from one frame to another can arrive as the second's focus
/// before the first's blur: the second still holds the keyboard.
fn a_frames_focus_outlasts_another_frames_late_blur(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  view
    column
      iframe src="deck/a.html" width=100 height=50
      iframe src="deck/b.html" width=100 height=50
"#;
    let mut app = framed(proxy, plan, |_| ());
    let p = app.presenter.as_mut().unwrap();
    let second = p.web_frames(1.).remove(1);
    app.web.fake_frame(&second, PLACE);
    app.web.fake_told(1, crate::web::FOCUSED, "");
    turn(events, &mut app);
    app.web.fake_told(2, crate::web::FOCUSED, "");
    app.web.fake_told(1, crate::web::BLURRED, "");
    turn(events, &mut app);
    assert_eq!(app.web.fake_focused(), Some(2));
}

/// Tab past a frame's last element goes on to the control after the frame,
/// and Shift+Tab before its first to the one before it.
fn tab_out_of_a_frame_moves_on_in_its_direction(
    events: &ActiveEventLoop,
    proxy: EventLoopProxy<crate::accessibility::Event>,
) {
    let plan = r#"component App
  view
    column
      button "Before" testId="before" height=30
      iframe src="deck/a.html" width=100 height=50
      button "After" testId="after" height=30
"#;
    let mut app = framed(proxy, plan, |_| ());
    for (way, to) in [("previous", "before"), ("next", "after")] {
        app.web.fake_told(1, crate::web::FOCUSED, "");
        app.web.fake_told(1, crate::web::GIVE_FOCUS, way);
        turn(events, &mut app);
        let p = app.presenter.as_ref().unwrap();
        let kernel = p.host().kernel();
        let id = kernel
            .node_by_key(kernel.find_by_test_id(to)[0])
            .unwrap()
            .id;
        assert_eq!(p.focus(), Some(id), "{way}");
    }
}
