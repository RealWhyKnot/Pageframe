use parley::AlignmentOptions;
use parley::layout::Alignment;

use crate::node::{BrokenLines, LineBreakInputs, TextLayout};

#[derive(Clone, Copy, Default)]
pub(super) struct LineAlignment {
    pub(super) alignment: Alignment,
    pub(super) last_line: Option<Alignment>,
}

pub(super) fn kept_or_broken_lines(
    inline_layout: &mut TextLayout,
    inputs: Option<LineBreakInputs>,
    line_alignment: LineAlignment,
    break_lines: impl FnOnce(&mut TextLayout) -> BrokenLines,
) -> BrokenLines {
    if let Some(lines) = inputs
        .as_ref()
        .and_then(|inputs| inline_layout.kept_lines(inputs))
    {
        return lines;
    }
    inline_layout.forget_lines();
    let lines = break_lines(inline_layout);
    inline_layout.layout.align(
        line_alignment.alignment,
        AlignmentOptions {
            align_when_overflowing: false,
            last_line_alignment: line_alignment.last_line,
        },
    );
    if let Some(inputs) = inputs {
        inline_layout.keep_lines(inputs, lines);
    }
    lines
}

#[cfg(not(feature = "floats"))]
pub(super) fn kept_or_broken_plain_lines(
    inline_layout: &mut TextLayout,
    max_advance: f32,
    line_alignment: LineAlignment,
    in_quirks_mode: bool,
) {
    let inputs = inline_layout.line_break_inputs(&crate::node::LineBreakRequest {
        max_advance,
        first_line: [max_advance, 0.0, 0.0],
        alignment: line_alignment.alignment,
        last_line_alignment: line_alignment.last_line,
        balances: false,
        in_quirks_mode,
    });
    kept_or_broken_lines(inline_layout, inputs, line_alignment, |inline_layout| {
        inline_layout.layout.break_all_lines(Some(max_advance));
        BrokenLines::default()
    });
}
