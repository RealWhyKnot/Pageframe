use super::*;

const CASES: &[(&str, [(u32, u32); 12])] = &[
    (
        r"clip-path:circle()",
        [
            (0x0000_1800, 0x00ff_81ff),
            (0x0000_7e00, 0x00ff_00ff),
            (0x0000_ff00, 0x00fe_007f),
            (0x0001_ff80, 0x00fc_003f),
            (0x0001_ff80, 0x00fc_003f),
            (0x0003_ffc0, 0x00fc_003f),
            (0x0003_ffc0, 0x00fc_003f),
            (0x0001_ff80, 0x00fc_003f),
            (0x0001_ff80, 0x00fc_003f),
            (0x0001_ff80, 0x00fe_007f),
            (0x0000_7e00, 0x00ff_00ff),
            (0x0000_1800, 0x00ff_81ff),
        ],
    ),
    (
        r"clip-path:circle(50%)",
        [
            (0x0007_ffe0, 0x00f0_000f),
            (0x000f_fff0, 0x00e0_0007),
            (0x000f_fff0, 0x00e0_0007),
            (0x001f_fff8, 0x00e0_0007),
            (0x001f_fff8, 0x00c0_0003),
            (0x001f_fff8, 0x00c0_0003),
            (0x001f_fff8, 0x00c0_0003),
            (0x001f_fff8, 0x00c0_0003),
            (0x001f_fff8, 0x00e0_0007),
            (0x000f_fff0, 0x00e0_0007),
            (0x000f_fff0, 0x00e0_0007),
            (0x0007_ffe0, 0x00f0_000f),
        ],
    ),
    (
        r"clip-path:circle(20px)",
        [
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_1800, 0x00ff_81ff),
            (0x0000_7e00, 0x00ff_81ff),
            (0x0000_7e00, 0x00ff_00ff),
            (0x0000_ff00, 0x00ff_00ff),
            (0x0000_ff00, 0x00ff_00ff),
            (0x0000_7e00, 0x00ff_00ff),
            (0x0000_7e00, 0x00ff_81ff),
            (0x0000_1800, 0x00ff_c3ff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
        ],
    ),
    (
        r"clip-path:circle(closest-side at 20% 70%)",
        [
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0038, 0x00ff_ff83),
            (0x0000_00fc, 0x00ff_ff01),
            (0x0000_00fc, 0x00ff_fe01),
            (0x0000_00fc, 0x00ff_fe01),
            (0x0000_00fc, 0x00ff_fe01),
            (0x0000_007c, 0x00ff_ff03),
            (0x0000_0030, 0x00ff_ff87),
        ],
    ),
    (
        r"clip-path:circle(farthest-side at 20% 70%)",
        [
            (0x003f_ffff, 0x0080_0000),
            (0x003f_ffff, 0x0080_0000),
            (0x007f_ffff, 0x0080_0000),
            (0x007f_ffff, 0x0000_0000),
            (0x007f_ffff, 0x0000_0000),
            (0x007f_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x007f_ffff, 0x0000_0000),
        ],
    ),
    (
        r"clip-path:circle(20px at left top)",
        [
            (0x0000_000f, 0x00ff_fff0),
            (0x0000_0007, 0x00ff_fff0),
            (0x0000_0007, 0x00ff_fff8),
            (0x0000_0001, 0x00ff_fffc),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
        ],
    ),
    (
        r"clip-path:circle(25% at right bottom)",
        [
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x003f_ffff),
            (0x00e0_0000, 0x000f_ffff),
            (0x00f0_0000, 0x000f_ffff),
            (0x00f0_0000, 0x0007_ffff),
            (0x00f0_0000, 0x0007_ffff),
        ],
    ),
    (
        r"clip-path:circle(20px at 30px 20px)",
        [
            (0x0000_0060, 0x00ff_fe07),
            (0x0000_01f8, 0x00ff_fe07),
            (0x0000_01f8, 0x00ff_fc03),
            (0x0000_03fc, 0x00ff_fc03),
            (0x0000_03fc, 0x00ff_fc03),
            (0x0000_01f8, 0x00ff_fc03),
            (0x0000_01f8, 0x00ff_fe07),
            (0x0000_0060, 0x00ff_ff0f),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
        ],
    ),
    (
        r"clip-path:circle(closest-side at -10px 20px)",
        [
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
        ],
    ),
    (
        r"clip-path:circle(farthest-side at 120% 50%)",
        [
            (0x00ff_fffe, 0x0000_0000),
            (0x00ff_fffe, 0x0000_0000),
            (0x00ff_fffe, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_fffe, 0x0000_0000),
            (0x00ff_fffe, 0x0000_0000),
            (0x00ff_fffe, 0x0000_0000),
        ],
    ),
    (
        r"clip-path:circle(0)",
        [
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
            (0x0000_0000, 0x00ff_ffff),
        ],
    ),
    (
        r"clip-path:none",
        [
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
            (0x00ff_ffff, 0x0000_0000),
        ],
    ),
];

#[test]
fn circles_match_chrome() {
    check_cases(CASES, true);
    let html = r#"<html><head><style>html,body{margin:0;background:white}</style></head><body><div id="under" style="position:absolute;inset:0"></div><div id="front" style="position:absolute;left:30px;top:10px;width:120px;height:60px;clip-path:circle(closest-side at -10px 30px)"><div style="position:absolute;left:-40px;top:-40px;width:200px;height:140px;background:#08c"></div></div></body></html>"#;
    let app = App::new(Vec::new(), html)
        .on("#front", EventKind::Click, |seen, _, _| seen.push("front"))
        .on("#under", EventKind::Click, |seen, _, _| seen.push("under"));
    let mut harness = open(app);
    let buffer = render(&mut harness);
    assert_eq!(pixel(&buffer, 20, 40), [0, 136, 204, 255]);
    assert_eq!(pixel(&buffer, 5, 40), [255; 4]);
    harness.click_at(20.0, 40.0);
    assert_eq!(harness.doc.state().last(), Some(&"front"));
    harness.click_at(5.0, 40.0);
    assert_eq!(harness.doc.state().last(), Some(&"under"));
}
