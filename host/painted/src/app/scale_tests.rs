use super::{scale, window_mode, window_mode_from};

#[test]
fn production_ignores_unsigned_plans_and_development_servers() {
    const CHILD: &str = "EXACT_PRODUCTION_ENV_TEST";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::scale_tests::production_ignores_unsigned_plans_and_development_servers",
            ])
            .env(CHILD, "1")
            .env("EXACT_PLAN", "/must-not-open")
            .env("EXACT_DEV_PLAN", "https://127.0.0.1/must-not-fetch")
            .env("EXACT_VNC", "1")
            .env("EXACT_AGENT", "1")
            .env("EXACT_AGENT_SHARE", "untrusted")
            .env("EXACT_UPDATE_ORIGIN", "https://127.0.0.1/must-not-check")
            .env("EXACT_UPDATE_DIR", "/must-not-open")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    super::prepare_environment(r#"{"embedded":{"trust":"development"}}"#);
    assert!(std::env::var_os("EXACT_PLAN").is_some());
    super::prepare_environment(r#"{"embedded":{"trust":"production"}}"#);
    for name in [
        "EXACT_PLAN",
        "EXACT_DEV_PLAN",
        "EXACT_VNC",
        "EXACT_AGENT",
        "EXACT_AGENT_SHARE",
        "EXACT_UPDATE_ORIGIN",
        "EXACT_UPDATE_DIR",
    ] {
        assert!(std::env::var_os(name).is_none(), "{name}");
    }

    let path = std::env::temp_dir().join(format!("exact-baked-plan-{}.plan", std::process::id()));
    std::fs::write(&path, b"local").unwrap();
    std::env::set_var("EXACT_PLAN", &path);
    let development = r#"{"embedded":{"trust":"development"}}"#;
    let baked = super::Config::from_bake::<false>(b"baked", development, Default::default());
    let editable = super::Config::from_bake::<true>(b"baked", development, Default::default());
    let production = super::Config::from_bake::<true>(
        b"baked",
        r#"{"embedded":{"trust":"production"}}"#,
        Default::default(),
    );
    std::fs::remove_file(path).unwrap();
    assert_eq!(baked.plan.as_ref(), b"baked");
    assert_eq!(editable.plan.as_ref(), b"local");
    assert_eq!(production.plan.as_ref(), b"baked");
}

#[test]
fn device_preparation_and_config_use_the_same_window_mode() {
    for (key, value, expected) in [
        ("", "", true),
        ("EXACT_AGENT", "1", false),
        ("EXACT_SMOKE", "1", false),
        ("EXACT_SHOT", "out.png", false),
        ("EXACT_DISPLAY", "headless", false),
        ("EXACT_SHOT", "", true),
        ("EXACT_AGENT", "0", true),
        ("EXACT_SMOKE", "0", true),
        ("EXACT_DISPLAY", "window", true),
    ] {
        assert_eq!(
            window_mode_from(|k| (k == key).then(|| value.to_owned())),
            expected,
            "{key}={value}"
        );
    }
    assert!(!window_mode(false, false, Some("out.png"), None));
    assert!(window_mode(false, false, None, None));
}

#[test]
fn a_scale_no_frame_can_take_is_refused_for_one() {
    assert_eq!(scale(None, (420., 860.)), 1.0);
    assert_eq!(scale(Some("2".into()), (420., 860.)), 2.0);
    assert_eq!(scale(Some("19".into()), (420., 860.)), 19.0);
    for refused in ["1000", "20", "0", "-1", "abc", "NaN", "inf"] {
        assert_eq!(scale(Some(refused.into()), (420., 860.)), 1.0, "{refused}");
    }
}
