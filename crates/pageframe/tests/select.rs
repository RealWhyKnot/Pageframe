use std::fmt::Write as _;

use crate::support::{self, open, pixel, render};
use pageframe::{App, Page};
use pageframe_test_harness::Harness;

type Opened = Harness<Page<()>>;

const PAGE: &str = r#"<html><head><style>
body{margin:0;font:16px Arial}
#narrow{width:60px}
</style></head><body>
<select id="fruit"><option value="a">Apple</option><option selected>Banana
  split</option><option disabled>Cherry</option></select>
<select id="plain"><option disabled>Pick</option><option>One</option><option>Two</option></select>
<select id="none"></select>
<select id="narrow"><option>x</option></select>
</body></html>"#;

fn value(harness: &mut Opened, selector: &str) -> Option<String> {
    harness.doc.ui().select(selector).value()
}

fn size(harness: &Opened, selector: &str) -> (f32, f32) {
    let rect = harness.layout_rect(selector);
    (rect.width, rect.height)
}

#[test]
fn value_is_the_selected_option() {
    let mut harness = open(App::new((), PAGE));
    assert_eq!(
        value(&mut harness, "#fruit").as_deref(),
        Some("Banana split")
    );
    assert_eq!(value(&mut harness, "#plain").as_deref(), Some("One"));
    assert_eq!(value(&mut harness, "#none"), None);
}

#[test]
fn set_value_picks_the_matching_option() {
    let mut harness = open(App::new((), PAGE));
    harness.doc.ui().select("#fruit").set_value("a");
    assert_eq!(value(&mut harness, "#fruit").as_deref(), Some("a"));
    harness.doc.ui().select("#fruit").set_value("missing");
    assert_eq!(value(&mut harness, "#fruit"), None);
    harness.doc.ui().select("#fruit").set_value("Cherry");
    assert_eq!(value(&mut harness, "#fruit").as_deref(), Some("Cherry"));
}

#[test]
fn selected_attribute_moves_the_selection() {
    let mut harness = open(App::new((), PAGE));
    harness
        .doc
        .ui()
        .select("#plain option:nth-child(3)")
        .set_attr("selected", "");
    assert_eq!(value(&mut harness, "#plain").as_deref(), Some("Two"));
    assert_eq!(harness.query_all("#plain option:checked").len(), 1);
}

#[test]
fn new_options_get_a_selection() {
    let mut harness = open(App::new((), PAGE));
    harness
        .doc
        .ui()
        .select("#fruit")
        .set_html("<option>X</option><option>Y</option>");
    assert_eq!(value(&mut harness, "#fruit").as_deref(), Some("X"));
    harness
        .doc
        .ui()
        .select("#fruit")
        .set_html("<option>X</option><option selected>Y</option><option selected>Z</option>");
    assert_eq!(value(&mut harness, "#fruit").as_deref(), Some("Z"));
    harness.doc.ui().select("#fruit").set_html("");
    assert_eq!(value(&mut harness, "#fruit"), None);
}

#[test]
fn closed_select_is_one_line_as_wide_as_its_longest_option() {
    let mut harness = open(App::new((), PAGE));
    let (wide, height) = size(&harness, "#fruit");
    assert!((height - 19.0).abs() < 0.01, "height {height}");
    assert!((wide - 96.0).abs() < 0.01, "width {wide}");
    harness.doc.ui().select("#fruit").set_value("a");
    harness.pump();
    assert_eq!(size(&harness, "#fruit"), (wide, height));
    let shown = harness.layout_rect("#fruit option:checked");
    let hidden = harness.layout_rect("#fruit option:not(:checked)");
    assert!(shown.height > 10.0, "shown {}", shown.height);
    assert!(hidden.height.abs() < 0.01, "hidden {}", hidden.height);
}

#[test]
fn grouped_options_count_as_options() {
    let mut harness = open(App::new((), PAGE));
    harness.doc.ui().select("#plain").set_html(
        "<optgroup label=\"G\"><option>In</option><option selected>Second</option></optgroup>         <optgroup disabled><option>Off</option></optgroup><option>Out</option>",
    );
    harness.pump();
    assert_eq!(value(&mut harness, "#plain").as_deref(), Some("Second"));
    let (_, height) = size(&harness, "#plain");
    assert!((height - 19.0).abs() < 0.01, "height {height}");
    harness.doc.ui().select("#plain").set_value("Out");
    assert_eq!(value(&mut harness, "#plain").as_deref(), Some("Out"));
}

#[test]
fn closed_select_paints_its_arrow_and_only_the_selected_text() {
    let mut harness = open(App::new((), PAGE));
    let buffer = render(&mut harness);
    let dark = |column: usize, row: usize| pixel(&buffer, column, row)[0] < 80;
    let arrow = (83..93).flat_map(|column| (6..13).map(move |row| (column, row)));
    assert!(arrow.filter(|&(column, row)| dark(column, row)).count() >= 8);
    let text = (4..80).flat_map(|column| (2..17).map(move |row| (column, row)));
    assert!(text.filter(|&(column, row)| dark(column, row)).count() >= 20);
    harness
        .doc
        .ui()
        .select("#fruit option:first-child")
        .set_text("Pear");
    harness.pump();
    let after = render(&mut harness);
    let changed = after
        .iter()
        .zip(&buffer)
        .filter(|(after_px, before_px)| after_px != before_px)
        .count();
    assert_eq!(changed, 0);
}

#[test]
fn empty_selects_keep_one_line() {
    let mut harness = open(App::new((), PAGE));
    assert_eq!(size(&harness, "#none"), (22.0, 19.0));
    harness
        .doc
        .ui()
        .select("#none")
        .set_html("<option></option>");
    harness.pump();
    assert_eq!(size(&harness, "#none"), (22.0, 19.0));
}

#[test]
fn oversized_options_stay_inside_a_sized_select() {
    let mut harness = open(App::new((), PAGE));
    let mut rows = String::new();
    for index in 0..2_000 {
        let _ = write!(rows, "<option>Row {index}</option>");
    }
    let html = format!("<option>{}</option>{rows}", "W".repeat(20_000));
    harness.doc.ui().select("#narrow").set_html(&html);
    harness.pump();
    assert_eq!(size(&harness, "#narrow"), (60.0, 19.0));
    assert_eq!(
        value(&mut harness, "#narrow").map(|text| text.len()),
        Some(20_000)
    );
}

fn grey_at_double_scale(page: &str) -> (Vec<u8>, usize) {
    let mut harness = open(App::new((), page));
    let scheme = harness.base().get_viewport().color_scheme;
    let width = support::WIDTH * 2;
    let height = support::HEIGHT * 2;
    harness
        .base_mut()
        .set_viewport(pageframe_traits::shell::Viewport::new(
            width, height, 2.0, scheme,
        ));
    harness.pump();
    let mut doc = harness.base_mut();
    let buffer = pageframe_render::render_to_buffer::<pageframe_render::VelloCpuImageRenderer, _>(
        |scene| pageframe_paint::paint_scene(scene, &mut doc, 2.0, width, height, 0, 0),
        width,
        height,
    );
    let (pixels, _) = buffer.as_chunks::<4>();
    let grey = pixels
        .iter()
        .map(|rgba| {
            let alpha = u32::from(rgba[3]);
            let ink = u32::from(rgba[0]) + (255 - alpha);
            u8::try_from(ink.min(255)).expect("clamped to a byte")
        })
        .collect();
    (
        grey,
        usize::try_from(width).expect("test width fits in usize"),
    )
}

#[test]
fn closed_select_draws_chromes_rounded_frame_and_thin_arrow_at_2x() {
    let page = "<!doctype html><style>body{margin:0}</style>\
<select style=\"width:100px;margin:4px\"><option>a</option></select>";
    let (grey, width) = grey_at_double_scale(page);
    let at = |column: usize, row: usize| grey[row * width + column];
    for (column, row) in [(8, 8), (9, 8), (10, 8), (8, 9), (8, 10)] {
        assert!(
            at(column, row) > 240,
            "corner pixel {column},{row} is {}",
            at(column, row)
        );
    }
    for (column, row) in [(11, 8), (9, 9), (8, 11)] {
        assert!(
            at(column, row) < 140,
            "border pixel {column},{row} is {}",
            at(column, row)
        );
    }
    let mut ink = Vec::new();
    for row in 12..44 {
        for column in 150..204 {
            if at(column, row) < 247 {
                ink.push((column, row, f32::from(255 - at(column, row)) / 255.0));
            }
        }
    }
    let left = ink.iter().map(|point| point.0).min();
    let right = ink.iter().map(|point| point.0).max();
    let top = ink.iter().map(|point| point.1).min();
    let bottom = ink.iter().map(|point| point.1).max();
    assert_eq!(
        (left, right, top, bottom),
        (Some(182), Some(199), Some(22), Some(32))
    );
    let coverage: f32 = ink.iter().map(|point| point.2).sum();
    assert!(
        (40.0..54.0).contains(&coverage),
        "arrow coverage {coverage}"
    );
}

#[test]
fn right_to_left_select_draws_its_arrow_on_the_left_like_chrome() {
    let page = "<!doctype html><style>body{margin:0}</style>\
<select dir=rtl style=\"width:100px;margin:4px\"><option>a</option></select>";
    let (grey, width) = grey_at_double_scale(page);
    let ink: Vec<(usize, usize)> = (12..42)
        .flat_map(|row| (12..80).map(move |column| (column, row)))
        .filter(|&(column, row)| grey[row * width + column] < 247)
        .collect();
    let columns = ink.iter().map(|point| point.0);
    let rows = ink.iter().map(|point| point.1);
    assert_eq!(
        (
            columns.clone().min(),
            columns.max(),
            rows.clone().min(),
            rows.max()
        ),
        (Some(16), Some(33), Some(22), Some(32))
    );
}

#[test]
fn closed_selects_ignore_author_line_height_like_chrome() {
    let page = "<!doctype html><style>body{margin:0}</style>\
<select id=tall style=\"line-height:40px\"><option>Option</option></select>\
<select id=option><option style=\"line-height:40px\">Option</option></select>";
    let harness = open(App::new((), page));
    assert_eq!(size(&harness, "#tall"), (62.0, 19.0));
    assert_eq!(size(&harness, "#option"), (62.0, 19.0));
}

const SCALED: &str = "<!doctype html><style>body{margin:0}</style>\
<select id=small><option>Option</option></select>\
<select id=large style=\"font-size:16px\"><option>Option</option></select>";

fn sizes_at_scale(scale: f32) -> [(f32, f32); 2] {
    let mut harness = open(App::new((), SCALED));
    let scheme = harness.base().get_viewport().color_scheme;
    harness
        .base_mut()
        .set_viewport(pageframe_traits::shell::Viewport::new(
            support::WIDTH * 2,
            support::HEIGHT * 2,
            scale,
            scheme,
        ));
    harness.pump();
    [size(&harness, "#small"), size(&harness, "#large")]
}

#[test]
fn closed_selects_snap_their_line_to_device_pixels_like_chrome() {
    let cases = [
        (1.0, [(62.0, 19.0), (70.0, 21.0)]),
        (1.5, [(60.666_67, 17.333_33), (68.666_67, 20.666_67)]),
        (2.0, [(61.5, 19.0), (69.5, 22.0)]),
    ];
    for (scale, expected) in cases {
        let sizes = sizes_at_scale(scale);
        for ((width, height), (chrome_width, chrome_height)) in sizes.into_iter().zip(expected) {
            assert!(
                (width - chrome_width).abs() < 0.01 && (height - chrome_height).abs() < 0.01,
                "at {scale}x got {width}x{height}, Chrome draws {chrome_width}x{chrome_height}"
            );
        }
    }
}
