use super::*;
use std::path::Path;

#[test]
fn a_src_is_a_url_as_written_a_page_of_the_app_or_refused() {
    for url in [
        "https://example.com/a?b#c",
        "HTTP://example.com/",
        "data:text/html,<p>x",
        "about:blank",
        "blob:https://example.com/1",
    ] {
        assert_eq!(source(url), Source::Url(url.into()), "{url}");
    }
    assert_eq!(source(""), Source::Url("about:blank".into()));
    assert_eq!(
        source("deck/index.html?slide=2#top"),
        Source::Page("exact-app://app/deck/index.html?slide=2#top".into())
    );
    assert_eq!(
        source("/assets/a b.html"),
        Source::Page("exact-app://app/assets/a%20b.html".into())
    );
    for refused in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "app:/data/page.html",
        "index.html",
        "deck/../secret.html",
        "deck/%2e%2e/secret.html",
        "//example.com/deck/x.html",
        "https://exact.invalid/frame/1/1/index.html",
        "http://EXACT.invalid./frame/1/1/index.html",
        "https://app.exact.invalid/deck/index.html",
        "exact-app://app/deck/index.html",
    ] {
        assert!(matches!(source(refused), Source::Refused(_)), "{refused}");
    }
    let Source::Refused(why) = source("app:/x.html") else {
        unreachable!()
    };
    assert!(why.contains("Linux does not yet show an app file"), "{why}");
}

#[test]
fn a_page_request_reads_a_file_under_the_page_trees_only() {
    let root = Path::new("/app");
    assert_eq!(
        page_file(root, "exact-app://app/deck/js/app.js?v=1"),
        Some(root.join("deck").join("js").join("app.js"))
    );
    assert_eq!(
        page_file(root, "exact-app://app/assets/a%20b.html"),
        Some(root.join("assets").join("a b.html"))
    );
    for outside in [
        "exact-app://app/app.plan",
        "exact-app://app/deck/%2e%2e/app.plan",
        "exact-app://app/deck/..%2fapp.plan",
        "exact-app://app/deck/",
        "exact-app://other/deck/index.html",
        "exact-app://app:8080/deck/index.html",
        "https://app.exact.invalid/deck/index.html",
    ] {
        assert_eq!(page_file(root, outside), None, "{outside}");
    }
}

/// A link under a page tree is followed only as far as the tree: a file
/// it leads to outside is not served, one inside is, at its own path.
#[cfg(unix)]
#[test]
fn a_page_file_through_a_link_out_of_its_tree_is_not_served() {
    let root =
        std::env::temp_dir().join(format!("exact-linux-web-contained-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (deck, outside) = (root.join("deck"), root.join("outside"));
    std::fs::create_dir_all(deck.join("inner")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(deck.join("inner").join("page.html"), "in").unwrap();
    std::fs::write(outside.join("secret.txt"), "out").unwrap();
    std::os::unix::fs::symlink(&outside, deck.join("out")).unwrap();
    std::os::unix::fs::symlink(deck.join("inner"), deck.join("alias")).unwrap();
    let served = |url: &str| page_file(&root, url).and_then(|f| contained(&root, &f));
    assert_eq!(served("exact-app://app/deck/out/secret.txt"), None);
    let inner = deck.join("inner").join("page.html").canonicalize().unwrap();
    assert_eq!(
        served("exact-app://app/deck/alias/page.html"),
        Some(inner.clone())
    );
    assert_eq!(served("exact-app://app/deck/inner/page.html"), Some(inner));
    assert_eq!(served("exact-app://app/deck/missing.html"), None);
    std::fs::remove_dir_all(&root).unwrap();
}

/// A page tree that is itself a link out of the app's folder, or to the
/// folder itself, is not served, however its own files are laid out.
#[cfg(unix)]
#[test]
fn a_page_tree_that_links_out_of_the_root_is_not_served() {
    let base = std::env::temp_dir().join(format!("exact-linux-web-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, outside) = (base.join("app"), base.join("outside"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("index.html"), "out").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("deck")).unwrap();
    let file = page_file(&root, "exact-app://app/deck/index.html").unwrap();
    assert_eq!(contained(&root, &file), None);
    std::fs::write(root.join("beside.txt"), "beside").unwrap();
    std::os::unix::fs::symlink(".", root.join("assets")).unwrap();
    let file = page_file(&root, "exact-app://app/assets/beside.txt").unwrap();
    assert_eq!(contained(&root, &file), None);
    std::fs::remove_dir_all(&base).unwrap();
}

/// The app's post reaches the wrapper whole, as a string literal its script
/// cannot be ended by.
#[test]
fn a_post_is_a_string_literal_whatever_it_holds() {
    for text in ["hello", "x\0y", "\"quoted\" </script><b>", "", "\u{2028}"] {
        let script = host_post(text);
        let literal = script
            .strip_prefix("window.__exactHostPost?.(")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap();
        assert!(!literal.contains('<'), "{script}");
        let back: serde_json::Value = serde_json::from_str(literal).unwrap();
        assert_eq!(back.as_str(), Some(text), "{script}");
    }
}

#[test]
fn a_guest_posts_from_its_srcs_origin_or_an_opaque_sandboxs() {
    let web = source("https://Example.com:443/page");
    assert_eq!(
        guest_origin(&web, None).as_deref(),
        Some("https://example.com")
    );
    let port = source("http://[::1]:8080/");
    assert_eq!(
        guest_origin(&port, None).as_deref(),
        Some("http://[::1]:8080")
    );
    let page = source("deck/index.html");
    assert_eq!(
        guest_origin(&page, None).as_deref(),
        Some("exact-app://app")
    );
    assert_eq!(
        guest_origin(&web, Some("allow-scripts")).as_deref(),
        Some("null")
    );
    assert_eq!(guest_origin(&web, Some("")).as_deref(), Some("null"));
    assert_eq!(
        guest_origin(&web, Some("allow-scripts ALLOW-SAME-ORIGIN")).as_deref(),
        Some("https://example.com")
    );
    let data = source("data:text/html,x");
    assert_eq!(guest_origin(&data, None), None);
    assert_eq!(
        guest_origin(&data, Some("allow-scripts")).as_deref(),
        Some("null")
    );
    assert_eq!(guest_origin(&source("about:blank"), None), None);
    assert_eq!(
        guest_origin(&source("app:/x.html"), Some("allow-scripts")),
        None
    );
}

#[test]
fn an_http_guest_has_an_http_wrapper() {
    assert_eq!(
        wrapper_url(3, 7, &source("http://example.com/")),
        "http://exact.invalid/frame/3/7/index.html"
    );
    for other in [
        "https://example.com/",
        "deck/index.html",
        "data:text/html,x",
    ] {
        assert_eq!(
            wrapper_url(3, 7, &source(other)),
            "https://exact.invalid/frame/3/7/index.html"
        );
    }
}

/// The inner frame carries `src` and `sandbox` exactly as written, escaped
/// as attributes; no attribute is invented for an absent `sandbox`.
#[test]
fn the_wrapper_carries_src_and_sandbox_as_written() {
    let page = wrapper(
        &source("https://example.com/?a=1&b=\"2\""),
        Some("allow-scripts allow-forms"),
        4,
        "t0k",
    );
    assert!(page.contains(r#"<iframe id="exact-frame" allow="fullscreen *" src="https://example.com/?a=1&amp;b=&quot;2&quot;" sandbox="allow-scripts allow-forms"></iframe>"#), "{page}");
    assert!(page.contains("const guestOrigin = \"null\";"), "{page}");
    assert!(page.contains("{generation: 4, token: \"t0k\"}"), "{page}");
    // The module's revocation closes the channel whether or not the guest loaded.
    assert!(
        page.contains("window.__exactRevokeGuest = () => {\n    if (closed) return;"),
        "{page}"
    );
    // A focusable edge on each side of the guest, and nothing else to focus.
    assert_eq!(page.matches("tabindex=\"0\"").count(), 2, "{page}");
    // The script listens before the inner frame is parsed: an `about:blank`
    // frame loads while it is.
    assert!(page.find("<script>") < page.find("<iframe"), "{page}");
    assert!(
        page.contains("document.addEventListener('load', "),
        "{page}"
    );
    let open = wrapper(&source("https://example.com/"), None, 1, "t");
    assert!(!open.contains("sandbox="), "{open}");
    assert!(
        open.contains("const guestOrigin = \"https://example.com\";"),
        "{open}"
    );
    // An empty sandbox is the strictest one, not no sandbox.
    assert!(wrapper(&source("about:blank"), Some(""), 1, "t").contains(r#" sandbox="""#));
}

#[test]
fn a_refused_src_is_an_error_page_with_no_channel() {
    let page = wrapper(
        &source("javascript:alert('</script>')"),
        None,
        2,
        "</script>",
    );
    assert!(page.contains(" srcdoc=\""), "{page}");
    assert!(!page.contains(" src=\""), "{page}");
    assert!(page.contains("const guestOrigin = null;"), "{page}");
    assert_eq!(page.matches("</script>").count(), 1, "{page}");
}

#[test]
fn only_the_current_wrappers_words_are_heard() {
    let said = |kind: &str, generation: u32, token: &str| {
        format!(
            r#"{{"kind":"{kind}","generation":{generation},"token":"{token}","payload":"hi","direction":"previous"}}"#
        )
    };
    assert_eq!(bridged(&said("load", 3, "t"), 3, "t"), Some(Bridged::Load));
    assert_eq!(
        bridged(&said("close", 3, "t"), 3, "t"),
        Some(Bridged::Close)
    );
    assert_eq!(
        bridged(&said("message", 3, "t"), 3, "t"),
        Some(Bridged::Message("hi".into()))
    );
    assert_eq!(
        bridged(&said("focus", 3, "t"), 3, "t"),
        Some(Bridged::Focus { backward: true })
    );
    assert_eq!(bridged(&said("load", 2, "t"), 3, "t"), None);
    // A guest reaches the same handler, but not the wrapper's token.
    assert_eq!(bridged(&said("message", 3, "guessed"), 3, "t"), None);
    assert_eq!(bridged(r#"{"kind":"message","generation":3}"#, 3, ""), None);
    assert_eq!(
        bridged(
            r#"{"kind":"message","payload":{},"generation":3,"token":"t"}"#,
            3,
            "t"
        ),
        None
    );
    assert_eq!(bridged(&said("navigate", 3, "t"), 3, "t"), None);
    assert_eq!(bridged("load", 3, "t"), None);
}

fn told(kind: &str, generation: u32) -> String {
    match kind {
        "message" => {
            format!(r#"{{"kind":"message","payload":"hi","generation":{generation},"token":"t"}}"#)
        }
        _ => format!(r#"{{"kind":"{kind}","generation":{generation},"token":"t"}}"#),
    }
}

fn channel(generation: u32, suppress_load: bool) -> Channel {
    Channel::new(generation, "t".into(), suppress_load)
}

/// A guest that speaks and then starts another document before its `load`
/// has replaced its document: the channel closes as the replacement starts,
/// once, and its messages and the app's posts are refused.
#[test]
fn a_document_after_the_first_closes_the_channel_whether_or_not_it_loaded() {
    let mut channel = channel(2, false);
    assert!(!channel.navigation_started());
    assert!(!channel.takes_posts());
    assert_eq!(
        channel.told(&told("message", 2)),
        Some(Told::Message("hi".into()))
    );
    assert!(channel.takes_posts());
    assert!(channel.navigation_started());
    assert!(!channel.navigation_started());
    assert_eq!(channel.told(&told("message", 2)), None);
    assert_eq!(channel.told(&told("close", 2)), None);
    assert!(!channel.takes_posts());
    // The replacement's `load` still fires, as an `<iframe>`'s does.
    assert_eq!(channel.told(&told("load", 2)), Some(Told::Load));
    assert!(!channel.takes_posts());
}

/// Where the module saw no replacement start, the wrapper's second `load`
/// closes the channel, and the module hears that once.
#[test]
fn the_wrappers_close_is_heard_once() {
    let mut channel = channel(1, false);
    assert_eq!(channel.told(&told("load", 1)), Some(Told::Load));
    assert!(channel.takes_posts());
    assert_eq!(channel.told(&told("close", 1)), Some(Told::Close));
    assert_eq!(channel.told(&told("close", 1)), None);
    assert_eq!(channel.told(&told("load", 1)), Some(Told::Load));
    assert!(!channel.takes_posts());
}

/// A reply to a guest that spoke before it loaded goes in.
#[test]
fn a_guest_that_spoke_takes_posts_before_its_load() {
    let mut channel = channel(1, false);
    assert!(!channel.takes_posts());
    assert_eq!(
        channel.told(&told("message", 1)),
        Some(Told::Message("hi".into()))
    );
    assert!(channel.takes_posts());
    assert_eq!(channel.told(&told("message", 2)), None);
}

/// Only its own generation's first `load` is suppressed: a new document's
/// channel decides afresh.
#[test]
fn a_suppressed_load_is_that_documents_alone() {
    let mut refused = channel(3, true);
    assert_eq!(refused.told(&told("load", 3)), None);
    assert!(refused.loaded());
    assert_eq!(refused.told(&told("load", 3)), Some(Told::Load));
    let mut next = channel(4, false);
    assert_eq!(next.told(&told("load", 3)), None);
    assert_eq!(next.told(&told("load", 4)), Some(Told::Load));
}

/// The focus leaves through the wrapper's edges whatever the channel's
/// state: it concerns the frame, not the guest's document.
#[test]
fn the_focus_leaves_a_closed_channel_too() {
    let mut channel = channel(1, false);
    assert!(!channel.navigation_started());
    assert!(channel.navigation_started());
    let focus = r#"{"kind":"focus","direction":"next","generation":1,"token":"t"}"#;
    assert_eq!(
        channel.told(focus),
        Some(Told::FocusLeft { backward: false })
    );
}
