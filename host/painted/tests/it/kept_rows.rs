//! A virtualized list's kept rows (`paint/rows.rs`), on every painter.
use exact_painted::presenter::PainterChoice;
use exact_painted::Presenter;

/// Two clipped texts in one row with nothing drawn between them: the GPU
/// painter's recording has an empty fragment between the first's glyphs and
/// the second's clip.
#[test]
fn a_clip_after_clipped_text_in_a_kept_row_is_where_its_box_is() {
    let plan = contract::compile(
        r##"component App
  view
    column width=300 height=60 background-color="#ffffff"
      list virtualized=true appearance="none" estimated-item-height=60 flex=1 min-height=0
        for glyphs in ["MMMM"] key=glyphs
          box position="relative" height=60
            text glyphs position="absolute" left=40 top=20 width=60 white-space="nowrap" overflow="hidden" color="#000000"
            text "MMMMMMMM" testId="second" position="absolute" left=120 top=0 width=160 font-size=24 white-space="nowrap" overflow="hidden" color="#000000"
"##,
    )
    .unwrap();
    let mut choices = vec![PainterChoice::Cpu];
    if exact_painted::gpu::Gpu::new().is_ok() {
        choices.push(PainterChoice::Gpu);
    }
    if exact_painted::ink::Ink::new().is_ok() {
        choices.push(PainterChoice::Ink);
    }
    for choice in choices {
        let (mut p, error) = Presenter::boot_with(
            &plan.encode(),
            (),
            (300., 60.),
            1.,
            std::path::PathBuf::new(),
            choice,
        )
        .unwrap();
        assert!(error.is_none(), "{error:?}");
        let k = p.host().kernel();
        let second = k.node_by_key(k.find_by_test_id("second")[0]).unwrap().id;
        let (left, top, _, _) = p.rect_of(second).unwrap();
        let frame = p.frame();
        // A clip placed by the first text's glyphs starts 40 right and 20 down, past this corner.
        let ink = (0..20).any(|y| {
            (0..40).any(|x| frame.pixel(left as u32 + x, top as u32 + y).unwrap().red() < 128)
        });
        assert!(
            ink,
            "{choice:?}: the second text's first glyphs are clipped away"
        );
    }
}
