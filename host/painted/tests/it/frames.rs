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
