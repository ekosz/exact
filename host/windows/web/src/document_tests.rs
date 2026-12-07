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
        Source::Page("https://app.exact.invalid/deck/index.html?slide=2#top".into())
    );
    assert_eq!(
        source("/assets/a b.html"),
        Source::Page("https://app.exact.invalid/assets/a%20b.html".into())
    );
    for refused in [
        "javascript:alert(1)",
        "file:///C:/Windows/win.ini",
        "app:/data/page.html",
        "index.html",
        "deck/../secret.html",
        "//example.com/deck/x.html",
        "https://exact.invalid/frame/1/1/index.html",
        "http://EXACT.invalid./frame/1/1/index.html",
        "https://app.exact.invalid/deck/index.html",
    ] {
        assert!(matches!(source(refused), Source::Refused(_)), "{refused}");
    }
}

#[test]
fn a_page_request_reads_a_file_under_the_page_trees_only() {
    let root = Path::new("/app");
    assert_eq!(
        page_file(root, "https://app.exact.invalid/deck/js/app.js?v=1"),
        Some(root.join("deck").join("js").join("app.js"))
    );
    assert_eq!(
        page_file(root, "https://app.exact.invalid/assets/a%20b.html"),
        Some(root.join("assets").join("a b.html"))
    );
    for outside in [
        "https://app.exact.invalid/app.plan",
        "https://app.exact.invalid/deck/%2e%2e/app.plan",
        "https://app.exact.invalid/deck/..%5capp.plan",
        "https://app.exact.invalid/deck/C%3a/x",
        "https://app.exact.invalid/deck/",
        "https://exact.invalid/deck/index.html",
        "http://app.exact.invalid/deck/index.html",
    ] {
        assert_eq!(page_file(root, outside), None, "{outside}");
    }
}

/// A link under a page tree is followed only as far as the tree: a file
/// it leads to outside is not served, one inside is, at its own path.
#[cfg(unix)]
#[test]
fn a_page_file_through_a_link_out_of_its_tree_is_not_served() {
    let root = std::env::temp_dir().join(format!("exact-web-contained-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (deck, outside) = (root.join("deck"), root.join("outside"));
    std::fs::create_dir_all(deck.join("inner")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(deck.join("inner").join("page.html"), "in").unwrap();
    std::fs::write(outside.join("secret.txt"), "out").unwrap();
    std::os::unix::fs::symlink(&outside, deck.join("out")).unwrap();
    std::os::unix::fs::symlink(deck.join("inner"), deck.join("alias")).unwrap();
    let served = |url: &str| page_file(&root, url).and_then(|f| contained(&root, &f));
    assert_eq!(
        served("https://app.exact.invalid/deck/out/secret.txt"),
        None
    );
    let inner = deck.join("inner").join("page.html").canonicalize().unwrap();
    assert_eq!(
        served("https://app.exact.invalid/deck/alias/page.html"),
        Some(inner.clone())
    );
    assert_eq!(
        served("https://app.exact.invalid/deck/inner/page.html"),
        Some(inner)
    );
    assert_eq!(served("https://app.exact.invalid/deck/missing.html"), None);
    std::fs::remove_dir_all(&root).unwrap();
}

/// The app's post reaches the wrapper whole, as a string, NULs included.
#[test]
fn a_post_is_a_json_string_with_no_nul_in_it() {
    for text in ["hello", "x\0y", "\"quoted\" <b>", ""] {
        let json = host_post(text);
        assert!(!json.contains('\0'), "{json:?}");
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back.as_str(), Some(text), "{json}");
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
    assert_eq!(guest_origin(&page, None).as_deref(), Some(PAGES));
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
    );
    assert!(page.contains(r#"<iframe id="exact-frame" allow="fullscreen *" src="https://example.com/?a=1&amp;b=&quot;2&quot;" sandbox="allow-scripts allow-forms"></iframe>"#), "{page}");
    assert!(page.contains("const guestOrigin = \"null\";"), "{page}");
    assert!(page.contains("{generation: 4}"), "{page}");
    // The arm's revocation closes the channel whether or not the guest loaded.
    assert!(
        page.contains("window.__exactRevokeGuest = () => {\n    if (closed) return;"),
        "{page}"
    );
    let open = wrapper(&source("https://example.com/"), None, 1);
    assert!(!open.contains("sandbox="), "{open}");
    assert!(
        open.contains("const guestOrigin = \"https://example.com\";"),
        "{open}"
    );
    // An empty sandbox is the strictest one, not no sandbox.
    assert!(wrapper(&source("about:blank"), Some(""), 1).contains(r#" sandbox="""#));
}

#[test]
fn a_refused_src_is_an_error_page_with_no_channel() {
    let page = wrapper(&source("javascript:alert('</script>')"), None, 2);
    assert!(page.contains(" srcdoc=\""), "{page}");
    assert!(!page.contains(" src=\""), "{page}");
    assert!(page.contains("const guestOrigin = null;"), "{page}");
    assert_eq!(page.matches("</script>").count(), 1, "{page}");
}

#[test]
fn only_the_current_wrappers_words_are_heard() {
    assert_eq!(
        bridged(r#"{"kind":"load","generation":3}"#, 3),
        Some(Bridged::Load)
    );
    assert_eq!(
        bridged(r#"{"kind":"close","generation":3}"#, 3),
        Some(Bridged::Close)
    );
    assert_eq!(
        bridged(r#"{"kind":"message","payload":"hi","generation":3}"#, 3),
        Some(Bridged::Message("hi".into()))
    );
    assert_eq!(bridged(r#"{"kind":"load","generation":2}"#, 3), None);
    assert_eq!(
        bridged(r#"{"kind":"message","payload":{},"generation":3}"#, 3),
        None
    );
    assert_eq!(bridged(r#"{"kind":"navigate","generation":3}"#, 3), None);
    assert_eq!(bridged("load", 3), None);
}

fn told(kind: &str, generation: u32) -> String {
    match kind {
        "message" => format!(r#"{{"kind":"message","payload":"hi","generation":{generation}}}"#),
        _ => format!(r#"{{"kind":"{kind}","generation":{generation}}}"#),
    }
}

/// A guest that speaks and then navigates before its `load` has replaced
/// its document: the channel closes as the navigation starts, once, and
/// the replacement's messages and the app's posts are refused.
#[test]
fn a_navigation_after_the_first_closes_the_channel_whether_or_not_it_loaded() {
    let mut channel = Channel::new(2, false);
    // The first navigation and a redirect of it, which keeps its id.
    assert!(!channel.navigation_started(7));
    assert!(!channel.takes_posts());
    assert_eq!(
        channel.told(&told("message", 2)),
        Some(Told::Message("hi".into()))
    );
    assert!(!channel.navigation_started(7));
    assert!(channel.takes_posts());
    assert!(channel.navigation_started(8));
    assert!(!channel.navigation_started(9));
    assert_eq!(channel.told(&told("message", 2)), None);
    assert_eq!(channel.told(&told("close", 2)), None);
    assert!(!channel.takes_posts());
    // The replacement's `load` still fires, as an `<iframe>`'s does.
    assert_eq!(channel.told(&told("load", 2)), Some(Told::Load));
    assert!(!channel.takes_posts());
}

/// Where the arm saw no navigation, the wrapper's second `load` closes the
/// channel, and the arm hears that once.
#[test]
fn the_wrappers_close_is_heard_once() {
    let mut channel = Channel::new(1, false);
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
    let mut channel = Channel::new(1, false);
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
    let mut refused = Channel::new(3, true);
    assert_eq!(refused.told(&told("load", 3)), None);
    assert!(refused.loaded());
    assert_eq!(refused.told(&told("load", 3)), Some(Told::Load));
    let mut next = Channel::new(4, false);
    assert_eq!(next.told(&told("load", 3)), None);
    assert_eq!(next.told(&told("load", 4)), Some(Told::Load));
}
