#![cfg(target_os = "windows")]

use pageframe::{App, Page};
use pageframe_dom::BaseDocument;
use pageframe_test_harness::Harness;
use pageframe_traits::shell::Viewport;
use parley::PositionedLayoutItem;

const HTML: &str = "<!doctype html><meta charset=utf-8><style>\
    html,body{margin:0;font:14px/24px Arial}div{width:90px;margin-left:10px}\
    span{background:lime}</style>\
    <div dir=rtl style='text-align:left'>שלום <span>עולם </span>טוב מאוד</div>";

fn open(html: &str, scale: u16) -> Harness<Page<()>> {
    let page = App::new((), html)
        .page(640, 600)
        .expect("valid text fixture");
    let mut harness = Harness::wrap(page);
    harness.pump();
    {
        let mut doc = harness.base_mut();
        let scheme = doc.get_viewport().color_scheme;
        doc.set_viewport(Viewport::new(
            640 * u32::from(scale),
            600 * u32::from(scale),
            f32::from(scale),
            scheme,
        ));
    }
    harness.pump();
    harness
}

fn line_glyphs(doc: &BaseDocument, scale: u16) -> Vec<Vec<(u32, f64)>> {
    let div = doc
        .query_selector("div")
        .expect("valid selector")
        .expect("fixture paragraph");
    let node = doc.get_node(div).expect("paragraph node");
    let left = node.absolute_position(0.0, 0.0).x * f32::from(scale);
    let data = node
        .element_data()
        .expect("paragraph element")
        .inline_layout_data
        .as_ref()
        .expect("paragraph has inline layout");
    let mut lines = Vec::new();
    for line in data.layout.lines() {
        let mut origins = Vec::new();
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                origins.extend(
                    run.positioned_glyphs()
                        .filter(|glyph| glyph.advance > 0.0 && glyph.x >= 0.0)
                        .map(|glyph| (glyph.id, f64::from(glyph.x + left))),
                );
            }
        }
        lines.push(origins);
    }
    lines
}

fn check_positions(scale: u16, span_edges: [f64; 2], expected: [&[f64]; 2]) {
    let harness = open(HTML, scale);
    let doc = harness.base();
    let span = doc
        .query_selector("span")
        .expect("valid selector")
        .expect("fixture span");
    let rects: Vec<_> = doc
        .inline_fragment_rects(span)
        .expect("span has fragments")
        .collect();
    assert_eq!(rects.len(), 1);
    assert_eq!([rects[0].x, rects[0].x + rects[0].width], span_edges);

    let lines = line_glyphs(&doc, scale);
    drop(doc);
    let origins: Vec<Vec<_>> = lines
        .into_iter()
        .map(|line| line.into_iter().map(|(_, origin)| origin).collect())
        .collect();
    assert_eq!(origins, expected);
}

#[test]
fn left_aligned_hebrew_at_1x() {
    check_positions(
        1,
        [29.3125, 58.9375],
        [
            &[
                10.0,
                17.587_890_625,
                21.040_039_062_5,
                29.3125,
                33.202_148_437_5,
                41.583_007_812_5,
                48.063_476_562_5,
                51.515_625,
                58.9375,
                62.827_148_437_5,
                71.208_007_812_5,
                74.660_156_25,
                81.140_625,
            ],
            &[10.0, 17.116_210_937_5, 20.568_359_375, 28.450_195_312_5],
        ],
    );
}

#[test]
fn left_aligned_hebrew_at_2x() {
    check_positions(
        2,
        [29.304_687_5, 58.921_875],
        [
            &[
                20.0,
                35.175_781_25,
                42.080_078_125,
                58.609_375,
                66.388_671_875,
                83.150_390_625,
                96.111_328_125,
                103.015_625,
                117.84375,
                125.623_046_875,
                142.384_765_625,
                149.289_062_5,
                162.25,
            ],
            &[20.0, 34.232_421_875, 41.136_718_75, 56.900_390_625],
        ],
    );
}

fn check_single_line(direction: &str, text: &str, glyphs: &[(u32, [f64; 2])]) {
    let html = format!(
        "<!doctype html><meta charset=utf-8><style>\
        html,body{{margin:0;font:14px/24px Arial}}div{{margin-left:10px;width:200px;text-align:left}}\
        </style><div dir={direction}>{text}</div>"
    );
    for (column, scale) in [1, 2].into_iter().enumerate() {
        let harness = open(&html, scale);
        let actual = line_glyphs(&harness.base(), scale);
        let expected: Vec<_> = glyphs
            .iter()
            .map(|&(id, origins)| (id, origins[column]))
            .collect();
        assert_eq!(actual, [expected], "{direction}, {text}, {scale}x");
    }
}

#[test]
fn hebrew_with_digits() {
    for direction in ["rtl", "ltr"] {
        check_single_line(
            direction,
            "אב12גד",
            &[
                (675, [10.0, 20.0]),
                (674, [17.116_210_937_5, 34.232_421_875]),
                (20, [22.703_125, 45.40625]),
                (21, [30.489_257_812_5, 60.978_515_625]),
                (673, [38.28125, 76.5625]),
                (672, [45.869_140_625, 91.738_281_25]),
            ],
        );
    }
}

#[test]
fn rtl_hebrew_with_latin() {
    check_single_line(
        "rtl",
        "אבxyגד",
        &[
            (675, [10.0, 20.0]),
            (674, [17.116_210_937_5, 34.232_421_875]),
            (91, [22.703_125, 45.40625]),
            (92, [29.703_125, 59.40625]),
            (673, [36.703_125, 73.40625]),
            (672, [44.291_015_625, 88.582_031_25]),
        ],
    );
}

#[test]
fn ltr_hebrew_with_latin() {
    check_single_line(
        "ltr",
        "אבxyגד",
        &[
            (673, [10.0, 20.0]),
            (672, [17.587_890_625, 35.175_781_25]),
            (91, [25.484_375, 50.953_125]),
            (92, [32.484_375, 64.953_125]),
            (675, [39.484_375, 78.953_125]),
            (674, [46.600_585_937_5, 93.185_546_875]),
        ],
    );
}

#[test]
fn ltr_latin_with_digits() {
    check_single_line(
        "ltr",
        "ab12cd",
        &[
            (68, [10.0, 20.0]),
            (69, [17.786_132_812_5, 35.572_265_625]),
            (20, [25.572_265_625, 51.144_531_25]),
            (21, [33.358_398_437_5, 66.716_796_875]),
            (70, [41.144_531_25, 82.289_062_5]),
            (71, [48.144_531_25, 96.289_062_5]),
        ],
    );
}
