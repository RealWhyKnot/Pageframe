//! Checkboxes that never generate a box (`display: none` inside an inline
//! `<label>`, as in `DuckDuckGo`'s image CAPTCHA) can still be toggled by clicking
//! their label.

use pageframe_test_harness::Harness;

const HTML: &str = r#"<html><head><style>
    input { display: none }
    input:checked { display: block; position: absolute }
    img { display: inline-block; width: 100px; height: 100px }
</style></head><body><div>
    <label for="a"><input type="checkbox" id="a"><img id="img-a" src="data:,"></label>
</div></body></html>"#;

#[test]
fn clicking_label_toggles_hidden_checkbox() {
    let mut harness = Harness::from_html(HTML);
    assert!(harness.query("#a:checked").is_none());

    harness.click("#img-a");
    assert!(harness.query("#a:checked").is_some());

    harness.click("#img-a");
    assert!(harness.query("#a:checked").is_none());
}
