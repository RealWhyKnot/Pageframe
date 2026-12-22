// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The analyzer API.

use core::ops::Range;

use parlance::{BaseDirection, Language, LineBreak, WordBreak};

use crate::{bidi::BidiResolver, break_overrides::LineBreakOverrideFn};

use crate::analysis::{Analysis, analyze_text};

/// Reusable scratch for [`Analyzer::analyze`].
#[derive(Default)]
pub struct Analyzer {
    pub(crate) bidi: BidiResolver,
    pub(crate) paragraph_levels: alloc::vec::Vec<parlance::BidiLevel>,
}

impl core::fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Analyzer").finish_non_exhaustive()
    }
}

impl Analyzer {
    /// Creates a new analyzer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Analyze `text`, overwriting `analysis`.
    ///
    /// This reuses the allocations of `analysis`.
    pub fn analyze(&mut self, text: &str, options: &AnalysisOptions<'_>, analysis: &mut Analysis) {
        analysis.clear();
        analyze_text(self, text, options, analysis);
    }
}

/// CSS `hyphens`, without automatic hyphenation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hyphens {
    /// Lines can break at soft hyphens (U+00AD), which are then drawn as a hyphen.
    #[default]
    Manual,
    /// Soft hyphens are ignored.
    None,
}

/// Configuration of line break opportunities for a range of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LineBreakConfig {
    /// CSS `word-break`.
    pub word_break: WordBreak,
    /// CSS `line-break`.
    pub line_break: LineBreak,
    /// The content language.
    ///
    /// Chinese and Japanese content uses tailored line breaking rules, which for example allow
    /// breaks before small kana and some punctuation under [`LineBreak::Normal`] and
    /// [`LineBreak::Loose`].
    pub language: Option<Language>,
    /// CSS `hyphens`.
    pub hyphens: Hyphens,
}

/// Options controlling [`Analyzer::analyze`].
#[derive(Clone, Copy, Default)]
pub struct AnalysisOptions<'a> {
    /// The paragraph's base direction.
    ///
    /// Defaults to [`BaseDirection::Auto`], which infers the direction from the text.
    pub base_direction: BaseDirection,

    /// Line breaking configuration for ranges of the source text.
    ///
    /// Ranges must be sorted and non-overlapping, and must start and end on character boundaries of
    /// the text. Empty ranges are ignored. Gaps use [`LineBreakConfig::default`].
    pub line_break: &'a [(Range<usize>, LineBreakConfig)],

    /// Ranges of the source text in which a soft wrap opportunity follows every space, tab, and
    /// ideographic space.
    ///
    /// This implements the additional soft wrap opportunities of
    /// [CSS's white-space-collapse: break-spaces][css-break-spaces].
    ///
    /// Outside these ranges, [UAX #14 § 6][uax-14-algorithm] is followed, which defines where soft
    /// wrap opportunities exist. For example, rules LB7 and LB18 give a sequence of spaces an
    /// opportunity only at its end. The ranges specified here add an opportunity after every space,
    /// tab, and ideographic space, except directly before a mandatory break. This overrides the
    /// "non-tailorable" UAX #14 Rule LB7, and so deviates from Unicode's line breaking algorithm.
    ///
    /// Ranges must be sorted and non-overlapping, and must start and end on character boundaries
    /// of the text. Empty ranges are ignored. Gaps apply the default rules.
    ///
    /// [css-break-spaces]: https://www.w3.org/TR/css-text-4/#valdef-white-space-collapse-break-spaces
    /// [uax-14-algorithm]: https://unicode.org/reports/tr14/#Algorithm
    pub break_spaces: &'a [Range<usize>],

    /// Sorted byte offsets of objects, such as inline boxes, that take part in bidi resolution as
    /// an object replacement character placed before the character at that offset.
    ///
    /// Their resolved levels are in [`Analysis::object_bidi_levels`](crate::Analysis).
    pub objects: &'a [usize],

    /// Characters that stand for the start or end edge of an inline box, and whether each one is a
    /// start edge.
    ///
    /// They take no part in finding soft wrap opportunities. An opportunity between the characters
    /// around them falls after the end edges and before the start edges.
    ///
    /// Must be sorted and non-overlapping, and start and end on character boundaries of the text.
    pub inline_marks: &'a [(Range<usize>, bool)],

    /// The callback which will be called as a first provider of line breaking decisions.
    ///
    /// See [`LineBreakOverrideFn`] for more details.
    pub line_break_override: Option<&'a LineBreakOverrideFn>,
}

impl core::fmt::Debug for AnalysisOptions<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AnalysisOptions")
            .field("base_direction", &self.base_direction)
            .field("line_break", &self.line_break)
            .field("break_spaces", &self.break_spaces)
            .field("objects", &self.objects)
            .field("inline_marks", &self.inline_marks)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use parlance::BidiLevel;

    use super::{AnalysisOptions, Analyzer};
    use crate::{Analysis, BaseDirection};

    fn analyze(text: &str, base_direction: BaseDirection) -> Analysis {
        let mut analyzer = Analyzer::new();
        let mut analysis = Analysis::new();
        analyzer.analyze(
            text,
            &AnalysisOptions {
                base_direction,
                ..AnalysisOptions::default()
            },
            &mut analysis,
        );
        analysis
    }

    #[test]
    fn explicit_rtl_resolves_numeric_and_neutral_text() {
        let text = "123 / 456";
        let auto = analyze(text, BaseDirection::Auto);
        let rtl = analyze(text, BaseDirection::Rtl);

        assert_eq!(auto.paragraph_level(), BidiLevel::new(0));
        assert!(auto.paragraph_level().is_ltr());
        assert!(auto.bidi_levels().is_empty());

        assert_eq!(rtl.paragraph_level(), BidiLevel::new(1));
        assert!(rtl.paragraph_level().is_rtl());
        assert_eq!(rtl.bidi_levels().len(), text.chars().count());
        for (ch, level) in text.chars().zip(rtl.bidi_levels()) {
            if ch.is_ascii_digit() {
                assert!(level.is_ltr());
            }
        }
        assert!(rtl.bidi_levels().iter().any(|level| level.is_rtl()));
    }

    #[test]
    fn explicit_ltr_takes_precedence_over_first_strong_direction() {
        let text = "مرحبا hello";
        let auto = analyze(text, BaseDirection::Auto);
        let ltr = analyze(text, BaseDirection::Ltr);

        assert!(auto.paragraph_level().is_rtl());
        assert!(ltr.paragraph_level().is_ltr());
        assert_ne!(auto.bidi_levels(), ltr.bidi_levels());
    }

    #[test]
    fn explicit_rtl_preserves_ltr_run_direction() {
        let analysis = analyze("hello", BaseDirection::Rtl);

        assert!(analysis.paragraph_level().is_rtl());
        assert!(analysis.bidi_levels().iter().all(|level| level.is_ltr()));
    }

    fn object_levels(text: &str, base_direction: BaseDirection, objects: &[usize]) -> Analysis {
        let mut analysis = Analysis::new();
        Analyzer::new().analyze(
            text,
            &AnalysisOptions {
                base_direction,
                objects,
                ..AnalysisOptions::default()
            },
            &mut analysis,
        );
        analysis
    }

    #[test]
    fn objects_resolve_like_object_replacement_characters() {
        let level = |text: &str, base_direction, objects: &[usize]| {
            let analysis = object_levels(text, base_direction, objects);
            assert_eq!(analysis.bidi_levels().len(), text.chars().count());
            analysis
                .object_bidi_levels()
                .iter()
                .map(|level| level.to_u8())
                .collect::<alloc::vec::Vec<_>>()
        };

        assert_eq!(level(" abcd", BaseDirection::Rtl, &[0]), [1]);
        assert_eq!(level("abcd ", BaseDirection::Rtl, &[5]), [1]);
        assert_eq!(level("ab cd", BaseDirection::Rtl, &[2, 3]), [2, 2]);
        assert_eq!(
            level("\u{5d0} \u{5d1}", BaseDirection::Ltr, &[2, 3]),
            [1, 1]
        );
        assert_eq!(level("ab \u{5d0}", BaseDirection::Ltr, &[3, 99]), [0, 0]);
        let plain = object_levels("abc", BaseDirection::Ltr, &[1]);
        assert!(plain.object_bidi_levels().is_empty());
    }

    #[test]
    fn objects_leave_character_levels_unchanged() {
        let text = "abc \u{5d0}\u{5d1} 12";
        let plain = object_levels(text, BaseDirection::Rtl, &[]);
        let with_objects = object_levels(text, BaseDirection::Rtl, &[0, 4, 4, text.len()]);

        assert_eq!(plain.bidi_levels(), with_objects.bidi_levels());
        assert_eq!(with_objects.object_bidi_levels().len(), 4);
    }

    fn paragraphs(analysis: &Analysis) -> alloc::vec::Vec<(usize, u8)> {
        analysis
            .paragraph_levels()
            .iter()
            .map(|(start, level)| (*start, level.to_u8()))
            .collect()
    }

    #[test]
    fn auto_direction_resolves_each_paragraph_from_its_own_text() {
        let analysis = analyze("\u{5d0}b\nc\u{5d1}\n123", BaseDirection::Auto);
        let levels: alloc::vec::Vec<u8> = analysis
            .bidi_levels()
            .iter()
            .map(|level| level.to_u8())
            .collect();

        assert_eq!(paragraphs(&analysis), [(0, 1), (4, 0), (8, 0)]);
        assert_eq!(levels, [1, 2, 1, 0, 1, 0, 0, 0, 0]);
        assert!(analysis.paragraph_level().is_rtl());
    }

    #[test]
    fn auto_paragraphs_start_from_the_previous_paragraph_level() {
        let levels = |text: &str| -> alloc::vec::Vec<u8> {
            analyze(text, BaseDirection::Auto)
                .bidi_levels()
                .iter()
                .map(|level| level.to_u8())
                .collect()
        };

        assert_eq!(levels("\u{5d0}\n1 - 2"), [1, 1, 2, 1, 1, 1, 2]);
        assert_eq!(levels("\u{5d0} a\n1 - 2"), [1, 1, 2, 1, 2, 1, 1, 1, 2]);
        assert_eq!(levels("a\n1 - 2 \u{5d0}"), [0, 0, 2, 2, 2, 2, 2, 1, 1]);
        assert_eq!(levels("\u{5d0}\n\n1 - 2"), [1, 1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_trailing_separator_starts_an_empty_ltr_paragraph() {
        let paragraph_starts = |text: &str| paragraphs(&analyze(text, BaseDirection::Auto));

        assert_eq!(paragraph_starts("\u{5d0}\n"), [(0, 1), (3, 0)]);
        assert_eq!(paragraph_starts("\u{5d0}\n\n"), [(0, 1), (3, 0), (4, 0)]);
    }

    #[test]
    fn explicit_direction_keeps_one_paragraph_level() {
        let analysis = analyze("a\n\u{5d0}", BaseDirection::Rtl);

        assert_eq!(paragraphs(&analysis), [(0, 1)]);
    }

    #[test]
    fn auto_direction_without_separators_keeps_one_paragraph_level() {
        assert_eq!(paragraphs(&analyze("a \u{5d0}", BaseDirection::Auto)), [(0, 0)]);
        assert_eq!(paragraphs(&analyze("\u{5d0} a", BaseDirection::Auto)), [(0, 1)]);
        assert_eq!(paragraphs(&analyze("", BaseDirection::Auto)), [(0, 0)]);
    }

    #[test]
    fn explicit_direction_applies_to_empty_text() {
        let analysis = analyze("", BaseDirection::Rtl);

        assert!(analysis.paragraph_level().is_rtl());
        assert!(analysis.bidi_levels().is_empty());
    }
}
