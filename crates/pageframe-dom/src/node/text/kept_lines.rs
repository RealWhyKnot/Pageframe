use parley::IndentOptions;
use parley::layout::Alignment;

use super::TextLayout;

pub(crate) struct LineBreakRequest {
    pub(crate) max_advance: f32,
    pub(crate) first_line: [f32; 3],
    pub(crate) alignment: Alignment,
    pub(crate) last_line_alignment: Option<Alignment>,
    pub(crate) balances: bool,
    pub(crate) in_quirks_mode: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct LineBreakInputs {
    max_advance: u32,
    first_line: [u32; 3],
    indent: u32,
    indent_options: IndentOptions,
    alignment: Alignment,
    last_line_alignment: Option<Alignment>,
    balances: bool,
    in_quirks_mode: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct BrokenLines {
    #[cfg(feature = "floats")]
    pub(crate) line_bottoms: [f64; 2],
    #[cfg(feature = "floats")]
    pub(crate) line_count: usize,
}

#[derive(Clone)]
pub(super) struct KeptLines {
    inputs: LineBreakInputs,
    lines: BrokenLines,
}

impl TextLayout {
    pub(crate) fn line_break_inputs(&self, request: &LineBreakRequest) -> Option<LineBreakInputs> {
        if self.has_clone_spans || self.layout.inline_boxes().len() > 0 {
            return None;
        }
        let (indent, indent_options) = self.layout.text_indent();
        Some(LineBreakInputs {
            max_advance: request.max_advance.to_bits(),
            first_line: request.first_line.map(f32::to_bits),
            indent: indent.to_bits(),
            indent_options,
            alignment: request.alignment,
            last_line_alignment: request.last_line_alignment,
            balances: request.balances,
            in_quirks_mode: request.in_quirks_mode,
        })
    }

    pub(crate) fn kept_lines(&self, inputs: &LineBreakInputs) -> Option<BrokenLines> {
        self.kept_lines
            .as_deref()
            .filter(|kept| kept.inputs == *inputs)
            .map(|kept| kept.lines)
    }

    pub(crate) fn keep_lines(&mut self, inputs: LineBreakInputs, lines: BrokenLines) {
        let kept = KeptLines { inputs, lines };
        match self.kept_lines.as_deref_mut() {
            Some(slot) => *slot = kept,
            None => self.kept_lines = Some(Box::new(kept)),
        }
    }

    pub(crate) fn forget_lines(&mut self) {
        self.kept_lines = None;
    }
}
